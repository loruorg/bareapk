//! `java.util.regex`: patterns with the rules of ICU.

mod parse;
mod program;
mod run;
mod set;

use std::sync::{Arc, Mutex, OnceLock};

use super::icu::{Icu, icu};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};
use program::Program;
use run::{Bounds, Machine, TooDeep};
use set::{NamedSets, Set};

/// What all patterns of a runtime use.
struct Shared {
    icu: &'static Icu,
    sets: NamedSets,
    words: OnceLock<Arc<Set>>,
}

impl Shared {
    fn of(env: &Env) -> Result<Arc<Shared>, Thrown> {
        let icu = icu(env)?;
        let new = || Shared { icu, sets: NamedSets::default(), words: OnceLock::new() };
        Ok(env.vm().extension_or(new))
    }

    /// The characters of `\w`, for word edges. Few patterns have those.
    fn words(&self) -> &Set {
        self.words.get_or_init(|| self.sets.get(self.icu, "w").unwrap_or_default())
    }
}

struct Pattern {
    shared: Arc<Shared>,
    text: Vec<u16>,
    flags: u32,
    program: OnceLock<Program>,
}

impl Pattern {
    fn compile(&self) -> Result<Program, parse::Error> {
        let parsed = parse::parse(self.shared.icu, &self.shared.sets, &self.text, self.flags)?;
        Ok(program::compile(parsed, &self.shared.icu.props))
    }

    /// A pattern without a program is one of the start image, whose maker has compiled the same text.
    fn program(&self) -> &Program {
        self.program.get_or_init(|| self.compile().unwrap_or_default())
    }
}

struct Matcher {
    pattern: Arc<Pattern>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    text: Vec<u16>,
    start: usize,
    end: usize,
    transparent: bool,
    no_anchors: bool,
    /// The last match, if there was one since the last reset.
    last: Option<(usize, usize)>,
    /// Where the next search starts.
    next: usize,
    hit_end: bool,
    require_end: bool,
}

/// How to look for a match.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Find(usize),
    FindNext,
    At,
    Whole,
}

impl Matcher {
    fn run(&self, mode: Mode, mut store: impl FnMut(&[i32])) -> Result<bool, TooDeep> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let s = &mut *guard;
        let bounds =
            Bounds { start: s.start, end: s.end, anchoring: !s.no_anchors, transparent: s.transparent };
        let (program, shared) = (self.pattern.program(), &*self.pattern.shared);
        let mut m = Machine::new(program, shared, &s.text, bounds);
        m.last_end = s.last.map_or(s.start, |l| l.1);
        let found = match mode {
            Mode::At => m.match_at(s.start, false)?,
            Mode::Whole => m.match_at(s.start, true)?,
            Mode::Find(from) => {
                m.last_end = from;
                m.find(from)?
            }
            Mode::FindNext if s.next > s.end => false,
            Mode::FindNext => m.find(s.next)?,
        };
        if found {
            let (start, end) = (m.registers[0] as usize, m.registers[1] as usize);
            // After an empty match, the search goes on behind the next character.
            let mut next = end;
            if start == end {
                let pair = s.text.get(end).is_some_and(|u| u & 0xfc00 == 0xd800)
                    && s.text.get(end + 1).is_some_and(|u| u & 0xfc00 == 0xdc00);
                next += if pair { 2 } else { 1 };
            }
            store(&m.registers[..(program.groups + 1) * 2]);
            (s.hit_end, s.require_end) = (m.hit_end, m.require_end);
            (s.last, s.next) = (Some((start, end)), next);
        } else {
            s.hit_end = true;
            s.require_end = false;
            if mode == Mode::FindNext {
                s.next = s.end + 1;
            }
        }
        Ok(found)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Runs a search and stores the places of all groups in `offsets`.
fn search(env: &Env, m: &Matcher, mode: Mode, offsets: Ref) -> Result<bool, Thrown> {
    let out = env.elements::<i32>(offsets)?;
    let store = |registers: &[i32]| {
        for (i, pair) in registers.as_chunks::<2>().0.iter().enumerate().take(out.len() / 2) {
            // A group can have started without an end, and then it did not match.
            let pair = if pair[1] < 0 { [-1, -1] } else { *pair };
            out.write(i * 2, &pair);
        }
    };
    m.run(mode, store)
        .map_err(|TooDeep| env.throw("java/lang/StackOverflowError", "Stack overflow in regular expression"))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("com/android/icu/util/regex/PatternNative")
        .method("compileImpl", "(Ljava/lang/String;I)J", compile)
        .method("getNativeFinalizer", "()J", |env: &Env| Peer::<Arc<Pattern>>::finalizer(env))
        .method(
            "getMatchedGroupIndexImpl",
            "(JLjava/lang/String;)I",
            |_: &Env, p: Peer<Arc<Pattern>>, name: String| {
                p.program().names.get(&name).map_or(-1, |i| *i as i32)
            },
        )
        .method("openMatcherImpl", "(J)J", |env: &Env, pattern: Peer<Arc<Pattern>>| {
            Peer::new(env, Matcher { pattern: Arc::clone(&pattern), state: Mutex::default() })
        });
    reg.class("com/android/icu/util/regex/MatcherNative")
        .method("getNativeFinalizer", "()J", |env: &Env| Peer::<Matcher>::finalizer(env))
        .method("groupCountImpl", "(J)I", |_: &Env, m: Peer<Matcher>| m.pattern.program().groups as i32)
        .method(
            "setInputImpl",
            "(JLjava/lang/String;II)V",
            |env: &Env, m: Peer<Matcher>, text: Ref, start: i32, end: i32| {
                let text: Vec<u16> = env.text(text).units().collect();
                if start < 0 || start > end || end as usize > text.len() {
                    return Err(env
                        .throw("java/lang/IndexOutOfBoundsException", &format!("start={start}, end={end}")));
                }
                let mut s = m.lock();
                let old = std::mem::take(&mut *s);
                let (start, end) = (start as usize, end as usize);
                *s = State {
                    text,
                    start,
                    end,
                    next: start,
                    transparent: old.transparent,
                    no_anchors: old.no_anchors,
                    ..State::default()
                };
                Ok(())
            },
        )
        .method("findImpl", "(JI[I)Z", |env: &Env, m: Peer<Matcher>, from: i32, offsets: Ref| {
            let end = m.lock().end;
            if from < 0 || from as usize > end {
                return Err(env.throw("java/lang/IndexOutOfBoundsException", &format!("start={from}")));
            }
            search(env, &m, Mode::Find(from as usize), offsets)
        })
        .method("findNextImpl", "(J[I)Z", |env: &Env, m: Peer<Matcher>, offsets: Ref| {
            search(env, &m, Mode::FindNext, offsets)
        })
        .method("lookingAtImpl", "(J[I)Z", |env: &Env, m: Peer<Matcher>, offsets: Ref| {
            search(env, &m, Mode::At, offsets)
        })
        .method("matchesImpl", "(J[I)Z", |env: &Env, m: Peer<Matcher>, offsets: Ref| {
            search(env, &m, Mode::Whole, offsets)
        })
        .method("hitEndImpl", "(J)Z", |_: &Env, m: Peer<Matcher>| m.lock().hit_end)
        .method("requireEndImpl", "(J)Z", |_: &Env, m: Peer<Matcher>| m.lock().require_end)
        .method("useAnchoringBoundsImpl", "(JZ)V", |_: &Env, m: Peer<Matcher>, on: bool| {
            m.lock().no_anchors = !on
        })
        .method("useTransparentBoundsImpl", "(JZ)V", |_: &Env, m: Peer<Matcher>, on: bool| {
            m.lock().transparent = on
        });
}

fn compile(env: &Env, pattern: Ref, flags: i32) -> Result<Peer<Arc<Pattern>>, Thrown> {
    if pattern.is_null() {
        return Err(env.throw_null("pattern == null"));
    }
    let text = env.text(pattern).units().collect();
    let new = Pattern { shared: Shared::of(env)?, text, flags: flags as u32, program: OnceLock::new() };
    if env.vm().repeats_calls() {
        return Ok(Peer::new(env, Arc::new(new)));
    }
    match new.compile() {
        Ok(program) => {
            let ready = Pattern { text: Vec::new(), program: program.into(), ..new };
            Ok(Peer::new(env, Arc::new(ready)))
        }
        Err(e) => {
            let args = (env.new_string(e.text)?, pattern, e.at as i32);
            let class = "java/util/regex/PatternSyntaxException";
            let e = env.new_object(class, "(Ljava/lang/String;Ljava/lang/String;I)V", args)?;
            Err(env.throw_object(e))
        }
    }
}
