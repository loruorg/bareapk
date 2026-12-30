//! Messages for the developers of an app, and the names that they give to objects.

use std::collections::{HashMap, VecDeque};

use super::{Context, ShaderOrProgram, fail};
use crate::api::{Args, Gl};
use crate::gl;

/// Characters of a message and of a name, with the zero at the end.
pub const MESSAGE: usize = 1024;
pub const LABEL: usize = 256;
/// Messages that wait for `glGetDebugMessageLog`, and groups inside each other.
pub const LOG: usize = 64;
pub const GROUPS: usize = 64;

const API: u32 = 0x8246;
const THIRD_PARTY: u32 = 0x8249;
const APPLICATION: u32 = 0x824a;
const SOURCES: std::ops::RangeInclusive<u32> = API..=0x824b;
const ERROR: u32 = 0x824c;
const PUSH_GROUP: u32 = 0x8269;
const POP_GROUP: u32 = 0x826a;
const HIGH: u32 = 0x9146;
const LOW: u32 = 0x9148;
const NOTIFICATION: u32 = 0x826b;

/// The kinds of objects that have no word in version 3.1.
const BUFFER: u32 = 0x82e0;
const SHADER: u32 = 0x82e1;
const PROGRAM: u32 = 0x82e2;
const QUERY: u32 = 0x82e3;
const PROGRAM_PIPELINE: u32 = 0x82e4;
const SAMPLER: u32 = 0x82e6;

fn is_type(v: u32) -> bool {
    matches!(v, ERROR..=0x8251 | 0x8268..=POP_GROUP)
}

fn is_severity(v: u32) -> bool {
    matches!(v, HIGH..=LOW | NOTIFICATION)
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Message {
    pub source: u32,
    pub kind: u32,
    pub id: u32,
    pub severity: u32,
    pub text: String,
}

/// A call of `glDebugMessageControl`. The last one that fits a message decides.
struct Rule {
    source: u32,
    kind: u32,
    severity: u32,
    /// All of them when it is empty.
    ids: Vec<u32>,
    on: bool,
}

impl Rule {
    fn fits(&self, m: &Message) -> bool {
        let same = |rule: u32, own: u32| rule == gl::DONT_CARE || rule == own;
        same(self.source, m.source)
            && same(self.kind, m.kind)
            && same(self.severity, m.severity)
            && (self.ids.is_empty() || self.ids.contains(&m.id))
    }
}

#[derive(Default)]
pub struct Messages {
    /// The function of the app and the word that it wants back.
    pub callback: (u64, u64),
    log: VecDeque<Message>,
    /// Messages for the function, which the caller of OpenGL calls.
    waiting: Vec<Message>,
    /// The start of each group that is open, and how many rules there were then.
    groups: Vec<(Message, usize)>,
    rules: Vec<Rule>,
}

impl Messages {
    fn add(&mut self, m: Message) {
        // Unimportant ones are off until the app wants them.
        let rule = self.rules.iter().rev().find(|r| r.fits(&m));
        if !rule.map_or(m.severity != LOW, |r| r.on) {
            return;
        }
        if self.callback.0 != 0 {
            if self.waiting.len() < LOG {
                self.waiting.push(m);
            }
        } else if self.log.len() < LOG {
            self.log.push_back(m);
        }
    }
}

/// Names of objects, by the kind and the number of the object. Pointers have no kind.
pub type Labels = HashMap<(u32, u64), String>;

/// A text of the app, whose length can be given.
fn text(a: &Args<'_>, at: usize, length: i32, most: usize) -> Gl<String> {
    let text = match usize::try_from(length) {
        Ok(length) if length < most => String::from_utf8_lossy(a.bytes(at, length)?).into_owned(),
        Ok(_) => return fail(gl::INVALID_VALUE),
        Err(_) => a.text(at)?,
    };
    if text.len() < most { Ok(text) } else { fail(gl::INVALID_VALUE) }
}

impl Context {
    /// Whether there are messages until the app says it with `glEnable`.
    pub fn write_messages(&mut self, on: bool) {
        self.state.debug = on;
    }

    /// Messages for the function of the app, with the address and the word that belong to it.
    pub fn take_messages(&mut self) -> Option<((u64, u64), Vec<Message>)> {
        let own = &mut self.messages;
        (!own.waiting.is_empty()).then(|| (own.callback, std::mem::take(&mut own.waiting)))
    }

    /// Writes a message about a call that went wrong.
    pub(crate) fn explain(&mut self, function: &str, error: u32) {
        if !self.state.debug {
            return;
        }
        let what = match error {
            gl::INVALID_ENUM => "GL_INVALID_ENUM",
            gl::INVALID_VALUE => "GL_INVALID_VALUE",
            gl::INVALID_OPERATION => "GL_INVALID_OPERATION",
            gl::INVALID_FRAMEBUFFER_OPERATION => "GL_INVALID_FRAMEBUFFER_OPERATION",
            gl::OUT_OF_MEMORY => "GL_OUT_OF_MEMORY",
            gl::STACK_OVERFLOW => "GL_STACK_OVERFLOW",
            _ => "GL_STACK_UNDERFLOW",
        };
        let text = format!("{function}: {what}");
        self.messages.add(Message { source: API, kind: ERROR, id: error, severity: HIGH, text });
    }

    pub(crate) fn log_len(&self) -> usize {
        self.messages.log.len()
    }

    /// The length of the next message with its zero.
    pub(crate) fn next_message_len(&self) -> usize {
        self.messages.log.front().map_or(0, |m| m.text.len() + 1)
    }

    pub(crate) fn group_depth(&self) -> usize {
        self.messages.groups.len() + 1
    }

    pub(crate) fn control_messages(&mut self, a: &Args<'_>) -> Gl<()> {
        let (source, kind, severity) = (a.u(0), a.u(1), a.u(2));
        let count = super::positive(a.i(3))? as usize;
        let any = |v: u32, known: bool| v == gl::DONT_CARE || known;
        if !any(source, SOURCES.contains(&source))
            || !any(kind, is_type(kind))
            || !any(severity, is_severity(severity))
        {
            return fail(gl::INVALID_ENUM);
        }
        // Numbers of messages have a meaning only for one source and one type.
        if count > 0 && (source == gl::DONT_CARE || kind == gl::DONT_CARE || severity != gl::DONT_CARE) {
            return fail(gl::INVALID_OPERATION);
        }
        let ids = a.list::<u32>(4, count)?.into_owned();
        self.messages.rules.push(Rule { source, kind, severity, ids, on: a.b(5) });
        Ok(())
    }

    pub(crate) fn insert_message(&mut self, a: &Args<'_>) -> Gl<()> {
        let (source, kind, id, severity) = (a.u(0), a.u(1), a.u(2), a.u(3));
        if !matches!(source, APPLICATION | THIRD_PARTY) || !is_type(kind) || !is_severity(severity) {
            return fail(gl::INVALID_ENUM);
        }
        let text = text(a, 5, a.i(4), MESSAGE)?;
        if self.state.debug {
            self.messages.add(Message { source, kind, id, severity, text });
        }
        Ok(())
    }

    pub(crate) fn push_group(&mut self, a: &Args<'_>) -> Gl<()> {
        let (source, id) = (a.u(0), a.u(1));
        if !matches!(source, APPLICATION | THIRD_PARTY) {
            return fail(gl::INVALID_ENUM);
        }
        let text = text(a, 3, a.i(2), MESSAGE)?;
        if self.group_depth() >= GROUPS {
            return fail(gl::STACK_OVERFLOW);
        }
        let start = Message { source, kind: PUSH_GROUP, id, severity: NOTIFICATION, text };
        if self.state.debug {
            self.messages.add(start.clone());
        }
        let rules = self.messages.rules.len();
        self.messages.groups.push((start, rules));
        Ok(())
    }

    pub(crate) fn pop_group(&mut self) -> Gl<()> {
        let Some((start, rules)) = self.messages.groups.pop() else { return fail(gl::STACK_UNDERFLOW) };
        self.messages.rules.truncate(rules);
        if self.state.debug {
            self.messages.add(Message { kind: POP_GROUP, ..start });
        }
        Ok(())
    }

    /// `glGetDebugMessageLog`. The lists are for sources, types, numbers, severities, lengths and texts.
    pub(crate) fn read_messages(&mut self, a: &Args<'_>) -> Gl<u64> {
        let wants_text = !a.is_null(7);
        let room = if wants_text { super::positive(a.i(1))? as usize } else { usize::MAX };
        let (mut used, mut count) = (0, 0);
        while count < a.u(0) as usize {
            let Some(len) = self.messages.log.front().map(|m| m.text.len() + 1) else { break };
            if len > room - used {
                break;
            }
            let Some(m) = self.messages.log.pop_front() else { break };
            for (at, value) in [(2, m.source), (3, m.kind), (4, m.id), (5, m.severity), (6, len as u32)] {
                if !a.is_null(at) {
                    a.put_bytes(at, count * 4, &value.to_ne_bytes())?;
                }
            }
            if wants_text {
                a.put_bytes(7, used, &[m.text.as_bytes(), &[0]].concat())?;
            }
            used += len;
            count += 1;
        }
        Ok(count as u64)
    }

    /// The place of the name of an object. The object must exist.
    fn label_place(&self, kind: u32, name: u32) -> Gl<(u32, u64)> {
        let s = &self.shared;
        let program = |wanted: bool| {
            let found = s.programs.lock().get(name);
            found.is_some_and(|p| matches!(&*p, ShaderOrProgram::Program(_)) == wanted)
        };
        let there = match kind {
            BUFFER => s.buffers.lock().is_made(name),
            SHADER => program(false),
            PROGRAM => program(true),
            gl::VERTEX_ARRAY => self.vertices.names.is_made(name),
            QUERY => self.queries.names.is_made(name),
            PROGRAM_PIPELINE => self.programs.pipelines.is_made(name),
            gl::TRANSFORM_FEEDBACK => self.feedback.names.is_made(name),
            SAMPLER => s.samplers.lock().is_taken(name),
            gl::TEXTURE => s.textures.lock().is_made(name),
            gl::RENDERBUFFER => s.renderbuffers.lock().is_made(name),
            gl::FRAMEBUFFER => self.framebuffers.names.is_made(name),
            _ => return fail(gl::INVALID_ENUM),
        };
        if there { Ok((kind, name.into())) } else { fail(gl::INVALID_VALUE) }
    }

    fn sync_place(&self, sync: u64) -> Gl<(u32, u64)> {
        let there = u32::try_from(sync).is_ok_and(|name| self.shared.syncs.lock().is_made(name));
        if there { Ok((0, sync)) } else { fail(gl::INVALID_VALUE) }
    }

    fn set_label(&self, place: (u32, u64), a: &Args<'_>, length: i32, at: usize) -> Gl<()> {
        let label = if a.is_null(at) { None } else { Some(text(a, at, length, LABEL)?) };
        let mut labels = self.shared.labels.lock();
        match label {
            Some(label) => labels.insert(place, label),
            None => labels.remove(&place),
        };
        Ok(())
    }

    pub(crate) fn label_object(&self, a: &Args<'_>) -> Gl<()> {
        self.set_label(self.label_place(a.u(0), a.u(1))?, a, a.i(2), 3)
    }

    pub(crate) fn label_sync(&self, a: &Args<'_>) -> Gl<()> {
        self.set_label(self.sync_place(a.address(0))?, a, a.i(1), 2)
    }

    /// Writes a name. Without a place for the text, only its whole length.
    fn put_label(&self, place: (u32, u64), a: &Args<'_>, [room, length, at]: [usize; 3]) -> Gl<()> {
        let label = self.shared.labels.lock().get(&place).cloned().unwrap_or_default();
        super::positive(a.i(room))?;
        if a.is_null(at) {
            a.put_if(length, label.len() as i32)
        } else {
            a.put_text(at, a.i(room), length, &label)
        }
    }

    pub(crate) fn object_label(&self, a: &Args<'_>) -> Gl<()> {
        self.put_label(self.label_place(a.u(0), a.u(1))?, a, [2, 3, 4])
    }

    pub(crate) fn sync_label(&self, a: &Args<'_>) -> Gl<()> {
        self.put_label(self.sync_place(a.address(0))?, a, [1, 2, 3])
    }
}
