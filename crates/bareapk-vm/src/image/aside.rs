//! Static initializers that ask for things of a session on their way, but whose result is the same in all sessions. Fonts are
//! an example: the platform looks at the language of the user to load some of them earlier, and that changes no field.
//!
//! While such an initializer runs, the maker of an image allows everything. The classes that it starts on the way have seen
//! the session of the maker. So afterwards they are as if they had never started, and no object of them may stay. Classes
//! that can start without a session are not among them, because the maker tries that first, in one more round.

use std::collections::{BTreeSet, HashSet};
use std::sync::Mutex;
use std::sync::atomic::Ordering::*;

use super::make::Maker;
use crate::class::{Class, Kind, Method, Status};
use crate::mem::collect::Extent;
use crate::mem::sys;
use crate::{Env, Vm};

/// What the maker knows about such initializers.
#[derive(Default)]
pub(super) struct Aside {
    now: Mutex<Option<Now>>,
    /// Classes to start in front of all others, by descriptor, because an earlier round has found them on the way.
    pub first: BTreeSet<Vec<u8>>,
    /// The classes that must have no object, with the one that has started them.
    forgotten: Mutex<Vec<(&'static Class, &'static Class)>>,
}

/// The one that runs.
struct Now {
    class: &'static Class,
    started: Vec<&'static Class>,
    /// Natives without a mark that code has called.
    natives: Vec<&'static Method>,
}

impl Aside {
    /// For a round that starts these classes before all others.
    pub fn with_first(first: BTreeSet<Vec<u8>>) -> Aside {
        Aside { first, ..Aside::default() }
    }

    fn change<R>(&self, f: impl FnOnce(&mut Now) -> R) -> Option<R> {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(f)
    }

    pub fn begin(&self, class: &'static Class) {
        let new = Now { class, started: Vec::new(), natives: Vec::new() };
        self.now.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(new);
    }

    pub fn is_on(&self) -> bool {
        self.change(|_| ()).is_some()
    }

    /// Notes a class that starts. False if everything is as usual.
    pub fn note_start(&self, class: &'static Class) -> bool {
        self.change(|now| now.started.push(class)).is_some()
    }

    /// The same for a native method.
    pub fn note_native(&self, method: &'static Method) -> bool {
        self.change(|now| now.natives.push(method)).is_some()
    }

    /// True if the class has started on the way, so that its end does not matter to the others.
    pub fn is_on_the_way(&self, class: &Class) -> bool {
        self.change(|now| !std::ptr::eq(now.class, class)).unwrap_or(false)
    }

    /// The classes for the next round. It adds those that were started on the way in this one.
    pub fn first_of_next(&self) -> BTreeSet<Vec<u8>> {
        let forgotten = self.forgotten.lock().unwrap_or_else(|e| e.into_inner());
        self.first.iter().cloned().chain(forgotten.iter().map(|(c, _)| c.desc().to_vec())).collect()
    }

    /// Which of the initializers have left an object of a class that they started on the way, with the name of that class.
    pub fn leftovers(&self, env: &Env) -> Vec<(&'static Class, String)> {
        let forgotten = self.forgotten.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if forgotten.is_empty() {
            return Vec::new();
        }
        let vm = env.vm();
        sys::clear_dead_stack();
        vm.collect(env, Extent::WithSoft, None);
        let mut seen = HashSet::new();
        vm.heap().each_object(|o| _ = seen.insert(vm.class_at(o).id));
        let left = forgotten.into_iter().filter(|(c, _)| seen.contains(&c.id));
        left.map(|(c, by)| (by, format!("leaves an object of {}", c.name()))).collect()
    }
}

impl Maker {
    /// Ends it when the class was one of these.
    pub(crate) fn end_aside(&self, vm: &Vm, class: &'static Class) {
        let mut now = self.aside.now.lock().unwrap_or_else(|e| e.into_inner());
        let Some(done) = now.take_if(|now| std::ptr::eq(now.class, class)) else { return };
        drop(now);
        // Who calls them next is stopped as usual.
        done.natives.iter().for_each(|m| m.kind.store(Kind::Slow as u8, Release));
        forget_starts(vm, &done.started);
        let mut forgotten = self.aside.forgotten.lock().unwrap_or_else(|e| e.into_inner());
        forgotten.extend(done.started.iter().map(|c| (*c, class)));
    }
}

/// Lets classes be as if they had never started.
pub(super) fn forget_starts(vm: &Vm, classes: &[&'static Class]) {
    for class in classes {
        let object = class.object().offset();
        for at in (vm.static_base()..class.mirror_size).step_by(4) {
            vm.set_word(object + at, 0);
        }
        class.quick_size.store(0, Relaxed);
        class.status.store(Status::Linked as u8, Release);
    }
    let ids: HashSet<u32> = classes.iter().map(|c| c.id).collect();
    let files = (1..).map_while(|n| vm.dex_file(n));
    files.for_each(|f| f.tables().forget_statics(|class| ids.contains(&class.id)));
}
