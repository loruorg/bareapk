//! What the debugger wants to hear, and how a thread tells it.

use std::sync::atomic::Ordering::*;

use super::halt::lock;
use super::step::Wanted;
use super::wire::Out;
use super::{Session, ids};
use crate::Env;
use crate::class::{Class, Method, dotted};
use crate::object::Ref;

/// `EventKind` of the protocol.
pub(super) mod kind {
    pub const STEP: u8 = 1;
    pub const BREAK: u8 = 2;
    pub const EXCEPTION: u8 = 4;
    pub const THREAD_START: u8 = 6;
    pub const THREAD_END: u8 = 7;
    pub const CLASS_PREPARE: u8 = 8;
    /// Classes stay as long as the runtime, so nobody hears of one. But `jdb` asks for it, and ends without the answer.
    pub const CLASS_UNLOAD: u8 = 9;
    pub const VM_START: u8 = 90;
    pub const VM_END: u8 = 99;
}

/// `SuspendPolicy` of the protocol.
pub(super) mod policy {
    pub const NONE: u8 = 0;
    /// The one between them stops only the thread that tells the event.
    pub const ALL: u8 = 2;
}

/// Which exceptions a request is about.
#[derive(Clone, Copy, Debug)]
pub(super) struct Exceptions {
    /// None stands for all.
    pub class: Option<&'static Class>,
    pub caught: bool,
    pub uncaught: bool,
}

/// A request for events, with all conditions.
#[derive(Clone, Default, Debug)]
pub(super) struct Request {
    pub id: u32,
    pub kind: u8,
    pub policy: u8,
    /// Events until the one that counts. The request is over after it.
    pub count: Option<u32>,
    pub thread: Option<u32>,
    pub class: Option<&'static Class>,
    pub like: Vec<String>,
    pub unlike: Vec<String>,
    pub place: Option<(&'static Method, u32)>,
    pub exceptions: Option<Exceptions>,
    pub step: Option<Wanted>,
    /// The number of the object that must be `this`.
    pub instance: Option<u64>,
}

impl Request {
    /// True if code of a class counts.
    pub fn allows_class(&self, class: &'static Class) -> bool {
        if self.class.is_some_and(|c| !class.is_subclass_of(c)) {
            return false;
        }
        if self.like.is_empty() && self.unlike.is_empty() {
            return true;
        }
        let name = dotted(class.desc());
        self.like.iter().all(|p| is_like(&name, p)) && !self.unlike.iter().any(|p| is_like(&name, p))
    }

    fn allows(&self, about: &About) -> bool {
        self.kind == about.kind
            && self.thread.is_none_or(|t| t == about.thread)
            && about.class.is_none_or(|c| self.allows_class(c))
    }
}

/// A pattern has a star at one end or none.
fn is_like(name: &str, pattern: &str) -> bool {
    match (pattern.strip_prefix('*'), pattern.strip_suffix('*')) {
        (Some(end), _) => name.ends_with(end),
        (_, Some(start)) => name.starts_with(start),
        _ => name == pattern,
    }
}

/// What has happened, for the conditions.
struct About {
    kind: u8,
    thread: u32,
    class: Option<&'static Class>,
}

/// One event for one request.
pub(super) struct Event {
    kind: u8,
    request: u32,
    policy: u8,
    data: Out,
}

pub(super) fn write_place(out: &mut Out, place: Option<(&'static Method, u32)>) {
    match place {
        Some((method, pc)) => {
            let class = method.class_static();
            out.u8(ids::type_tag(class)).u64(ids::type_id(class)).u64(method.id.into()).u64(pc.into())
        }
        None => out.u8(1).u64(0).u64(0).u64(0),
    };
}

impl Session {
    /// The requests that an event is for, with their policy. Those that have counted down go away.
    fn wanted_by(&self, about: &About, fits: impl Fn(&Request) -> bool) -> Vec<(u32, u8)> {
        let mut all = lock(&self.requests);
        let mut found = Vec::new();
        all.retain_mut(|r| {
            if !r.allows(about) || !fits(r) {
                return true;
            }
            match &mut r.count {
                Some(n) if *n > 1 => *n -= 1,
                Some(_) => {
                    found.push((r.id, r.policy));
                    return false;
                }
                None => found.push((r.id, r.policy)),
            }
            true
        });
        found
    }

    fn thread_id(&self, env: &Env) -> u64 {
        self.ids().of(env, env.peer.get())
    }

    /// The thread is at an instruction that somebody asked about.
    pub(super) fn at_place(&self, env: &Env, method: &'static Method, pc: u32) {
        let about = |kind| About { kind, thread: env.tid(), class: Some(method.class_static()) };
        let is_here = |r: &Request| {
            r.place.is_some_and(|(m, at)| std::ptr::eq(m, method) && at == pc)
                && r.instance.is_none_or(|id| self.ids().of(env, env.this_object()) == id)
        };
        let step = env.step_done_at(method, pc);
        let mut found: Vec<(u8, u32, u8)> = self
            .wanted_by(&about(kind::BREAK), is_here)
            .into_iter()
            .map(|(id, p)| (kind::BREAK, id, p))
            .collect();
        if let Some(step) = step {
            let steps = self.wanted_by(&about(kind::STEP), |r| r.id == step);
            found.extend(steps.into_iter().map(|(id, p)| (kind::STEP, id, p)));
        }
        if found.is_empty() {
            return;
        }
        let thread = self.thread_id(env);
        let event = |(kind, request, policy)| {
            let mut data = Out::default();
            data.u64(thread);
            write_place(&mut data, Some((method, pc)));
            Event { kind, request, policy, data }
        };
        self.post(env, found.into_iter().map(event).collect());
    }

    /// Code of this thread throws an exception, which `caught` handles, if anybody does.
    pub(super) fn at_exception(&self, env: &Env, exception: Ref, caught: Option<(&'static Method, u32)>) {
        let class = env.class_of_static(exception);
        let place = env.frames().next();
        let about =
            About { kind: kind::EXCEPTION, thread: env.tid(), class: place.map(|p| p.0.class_static()) };
        let found = self.wanted_by(&about, |r| {
            r.exceptions.is_none_or(|e| {
                e.class.is_none_or(|c| class.is_subclass_of(c))
                    && if caught.is_some() { e.caught } else { e.uncaught }
            })
        });
        if found.is_empty() {
            return;
        }
        let mut data = Out::default();
        data.u64(self.thread_id(env));
        write_place(&mut data, place);
        ids::write_value(env, &mut self.ids(), &mut data, crate::Value::Ref(exception));
        write_place(&mut data, caught);
        self.post_same(env, kind::EXCEPTION, found, &data);
    }

    pub(super) fn at_class(&self, env: &Env, class: &'static Class) {
        let about = About { kind: kind::CLASS_PREPARE, thread: env.tid(), class: Some(class) };
        let found = self.wanted_by(&about, |_| true);
        if found.is_empty() {
            return;
        }
        let mut data = Out::default();
        data.u64(self.thread_id(env)).u8(ids::type_tag(class)).u64(ids::type_id(class));
        data.text(&ids::signature(class)).u32(ids::status(class));
        self.post_same(env, kind::CLASS_PREPARE, found, &data);
    }

    /// This thread starts or ends.
    pub(super) fn at_thread(&self, env: &Env, starts: bool) {
        let kind = if starts { kind::THREAD_START } else { kind::THREAD_END };
        let found = self.wanted_by(&About { kind, thread: env.tid(), class: None }, |_| true);
        if !found.is_empty() {
            let mut data = Out::default();
            data.u64(self.thread_id(env));
            self.post_same(env, kind, found, &data);
        }
    }

    fn post_same(&self, env: &Env, kind: u8, found: Vec<(u32, u8)>, data: &Out) {
        let event = |(request, policy)| Event { kind, request, policy, data: data.clone() };
        self.post(env, found.into_iter().map(event).collect());
    }

    /// Tells the debugger, and stands still if it wants that.
    fn post(&self, env: &Env, events: Vec<Event>) {
        let (debug, held) = (&env.vm().debug, &env.shared.held);
        // Stops for the debugger itself would never end.
        if debug.is_own(env.tid()) {
            return;
        }
        // Events come one after the other. While another one holds this thread, its own has to wait.
        let turn = loop {
            env.halt();
            let turn = env.blocking(|| lock(&debug.turn));
            if held.count.load(SeqCst) == 0 {
                break turn;
            }
        };
        let policy = events.iter().map(|e| e.policy).max().unwrap_or(policy::NONE);
        if policy == policy::ALL {
            env.hold_others();
        }
        if policy != policy::NONE {
            env.hold();
            held.is_at_event.store(true, SeqCst);
        }
        self.send(env, policy, &events);
        drop(turn);
        if policy != policy::NONE {
            env.halt();
        }
    }

    fn send(&self, env: &Env, policy: u8, events: &[Event]) {
        let mut out = Out::default();
        out.u8(policy).list(events, |out, e| {
            out.u8(e.kind).u32(e.request);
            out.0.extend(&e.data.0);
        });
        self.send_command(env, 64, 100, &out);
    }

    /// The runtime tells on its own that it is there, or that it ends.
    pub(super) fn tell_life(&self, env: &Env, starts: bool, thread: Ref) {
        let (kind, mut data) = (if starts { kind::VM_START } else { kind::VM_END }, Out::default());
        if starts {
            data.u64(self.ids().of(env, thread));
        }
        self.send(env, policy::NONE, &[Event { kind, request: 0, policy: policy::NONE, data }]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_have_a_star_at_one_end() {
        assert!(is_like("java.lang.String", "java.*") && is_like("java.lang.String", "*.String"));
        assert!(is_like("Main", "Main") && !is_like("Main$1", "Main") && is_like("Main$1", "Main*"));
    }
}
