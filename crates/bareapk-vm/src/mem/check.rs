//! For tests: a look at all objects after each collection. Each one that code can reach must have a mark.

use std::collections::HashSet;
use std::sync::atomic::Ordering::*;

use super::heap::{Bits, BlockState};
use super::mark::Marker;
use super::space::BITS_LEN;
use crate::class::flag;
use crate::object::{ARRAY_LENGTH, array_data};
use crate::{Env, Vm};

impl Vm {
    /// Lets each collection end with the look. It panics if an object is lost.
    pub fn check_collections(&self) {
        self.checks_collections.store(true, Relaxed);
    }

    pub(super) fn check_marks(&self, env: &Env, others: &[&Env]) {
        if let Some(o) = self.heap().early_mark() {
            panic!("a new object at {o:#x} would count as old");
        }
        if self.lost_objects(env, others, false).is_empty() {
            return;
        }
        // A thread that runs code of the host goes on during a collection. What it has written to its stack since then can look
        // like the place of a dead object.
        if let Some(o) = self.lost_objects(env, others, true).first() {
            let name = self.class_at(*o).name();
            panic!("a collection has lost a {name} at {o:#x}: {}", holders(env, *o));
        }
    }

    /// Objects without a mark that something refers to, with the stacks of threads that run code of the host or without.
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
        path.push(class.name());
        seen.insert(o);
        at = o;
    }
    if path.is_empty() { "no object leads to it".into() } else { format!("comes from {}", path.join(", ")) }
}

/// True if an object has a reference to another one.
fn refers_to(env: &Env, from: u32, to: u32) -> bool {
    let (vm, class) = (env.vm(), env.vm().class_at(from));
    let mut parts = class.ref_fields().to_vec();
    if class.flags & flag::CLASS != 0 {
        parts.push(vm.class_of_mirror(from).static_refs);
    } else if class.is_array() && class.letter == b'L' {
        parts = vec![(array_data(2), vm.word(from + ARRAY_LENGTH))];
    }
    parts.iter().any(|(start, count)| (0..*count).any(|i| vm.word(from + start + i * 4) == to))
}
