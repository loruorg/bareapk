//! For tests: a look at all objects after each collection. Each one that code can reach must have a mark.

use std::collections::HashSet;
use std::sync::atomic::Ordering::*;

use super::heap::{Bits, BlockState};
use super::mark::Marker;
use super::space::BITS_LEN;
use crate::class::flag;
use crate::interp::call::pretty;
use crate::object::{ARRAY_LENGTH, array_data};
use crate::{Env, Vm};

/// Where a thread is. It stays the same while the world stands still.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Place {
    thread: u32,
    /// The youngest record, and the free memory.
    record: usize,
    free: [u32; 2],
}

impl Place {
    pub fn of(env: &Env) -> Place {
        let free = [env.bump.cur.get(), env.bump.end.get()];
        Place { thread: env.tid(), record: env.frame.get() as usize, free }
    }
}

impl Vm {
    /// Lets each collection end with the look. It panics if an object is lost.
    pub fn check_collections(&self) {
        self.checks_collections.store(true, Relaxed);
    }

    pub(super) fn check_marks(&self, env: &Env, others: &[&Env], places: &[Place]) {
        for (t, before) in others.iter().zip(places) {
            let (now, state) = (Place::of(t), t.state.load(Relaxed));
            assert!(
                now == *before,
                "a thread went on during a collection, state {state}: {before:x?}, {now:x?}"
            );
        }
        if let Some(o) = self.heap().early_mark() {
            panic!("a new object at {o:#x} would count as old");
        }
        if self.lost_objects(env, others, false).is_empty() {
            return;
        }
        // A thread that runs code of the host goes on during a collection. What it has written to its stack since then can look
        // like the place of a dead object. So can the variables of a thread, which some systems keep there too: the random keys
        // of a hash map that the collector makes are new words on its own stack.
        if let Some(o) = self.lost_objects(env, others, true).first() {
            let name = self.class_at(*o).name();
            let (root, holders) = (self.root_of(env, others, *o), holders(env, *o));
            panic!("a collection has lost a {name} at {o:#x}: {holders}, found from {root}");
        }
    }

    /// Objects without a mark that something refers to, with the stacks of the host or without.
    fn lost_objects(&self, env: &Env, others: &[&Env], skips_hosts: bool) -> Vec<u32> {
        // Pages that nobody touches cost nothing.
        let mut table = vec![0u64; BITS_LEN as usize / 8];
        let marks = Bits::at(table.as_mut_ptr());
        let mut m = Marker::for_check(self, &marks, skips_hosts);
        m.scan_image();
        self.mark_roots(&mut m, self.ahead_classes.load(Relaxed), env, others);
        m.drain();
        let mut lost = Vec::new();
        self.heap().each_object(|o| {
            let is_marked = self.heap().is_old(o) || self.heap().state(o) == BlockState::Immortal;
            if !is_marked && marks.get(o) {
                lost.push(o);
            }
        });
        lost
    }
}

/// What a look starts at.
type Root<'a> = (String, Box<dyn Fn(&mut Marker<'_>) + 'a>);

impl Vm {
    /// Where a look has to start to find an object.
    fn root_of(&self, env: &Env, others: &[&Env], object: u32) -> String {
        let mut roots: Vec<Root<'_>> = vec![
            ("the start image".into(), Box::new(|m| m.scan_image())),
            (
                "the classes".into(),
                Box::new(|m| self.classes().iter().for_each(|c| m.mark(c.object().offset()))),
            ),
            ("the dead references".into(), Box::new(|m| m.mark(self.pending.load(Relaxed)))),
        ];
        for t in std::iter::once(&env).chain(others) {
            let place =
                t.frames().next().map_or("no method".into(), |(m, pc)| format!("{} at {pc}", pretty(m)));
            let about = format!("thread {}, state {}, in {place}", t.tid(), t.state.load(Relaxed));
            roots.push((format!("the records of {about}"), Box::new(|m| m.scan_records(t))));
            roots.push((format!("the stack of {about}"), Box::new(|m| m.scan_host_stack(t))));
        }
        let leads = |root: &Root<'_>| {
            let mut table = vec![0u64; BITS_LEN as usize / 8];
            let marks = Bits::at(table.as_mut_ptr());
            let mut m = Marker::for_check(self, &marks, false);
            root.1(&mut m);
            m.drain();
            marks.get(object)
        };
        let found: Vec<_> = roots.iter().filter(|r| leads(r)).map(|r| r.0.as_str()).collect();
        if found.is_empty() { "a handle, or nothing any more".into() } else { found.join(" and ") }
    }
}

/// Which objects lead to one, for a message about it.
pub(crate) fn holders(env: &Env, object: u32) -> String {
    /// So far from the object there is nearly always a static field.
    const STEPS: usize = 12;
    let vm = env.vm();
    let (mut path, mut at) = (Vec::new(), object);
    let mut seen = HashSet::from([object]);
    for _ in 0..STEPS {
        let mut found = None;
        vm.heap().each_object(|o| {
            if found.is_none() && !seen.contains(&o) && refers_to(env, o, at) {
                found = Some(o);
            }
        });
        let Some(o) = found else { break };
        let class = vm.class_at(o);
        if class.flags & flag::CLASS != 0 {
            path.push(format!("the class {}", vm.class_of_mirror(o).name()));
            break;
        }
        let is_marked = vm.heap().is_old(o) || vm.heap().state(o) == BlockState::Immortal;
        path.push(format!("{}{} at {o:#x}", if is_marked { "" } else { "unmarked " }, class.name()));
        seen.insert(o);
        at = o;
    }
    if path.is_empty() { "no object leads to it".into() } else { format!("comes from {}", path.join(", ")) }
}

/// True if an object has a reference to another one.
fn refers_to(env: &Env, from: u32, to: u32) -> bool {
    references(env.vm(), from).any(|o| o == to)
}

/// All references of an object, also those that are null.
pub(crate) fn references(vm: &Vm, from: u32) -> impl Iterator<Item = u32> {
    let class = vm.class_at(from);
    let mut parts = class.ref_fields().to_vec();
    if class.flags & flag::CLASS != 0 {
        parts.push(vm.class_of_mirror(from).static_refs);
    } else if class.is_array() && class.letter == b'L' {
        parts = vec![(array_data(2), vm.word(from + ARRAY_LENGTH))];
    }
    parts.into_iter().flat_map(move |(start, count)| (0..count).map(move |i| vm.word(from + start + i * 4)))
}
