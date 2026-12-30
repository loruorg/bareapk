//! `jobject` and its relatives, as guest code sees them.
//!
//! Objects never move, so a local or a global reference is the place of the object, with the kind in the lowest bits. The
//! collector does not look into the memory and the registers of the guest. What keeps the objects alive are lists: one for
//! each thread, and one for global references. A weak reference is a number in a table, because its object can go away.

use std::collections::HashMap;

use bareapk_vm::{Env, Global, Ref, Weak};
use parking_lot::Mutex;

const KIND: u64 = 7;
const LOCAL: u64 = 1;
const GLOBAL: u64 = 2;
const WEAK: u64 = 3;

#[derive(Default)]
pub struct Table {
    /// By the place of the object, with the number of references.
    globals: Mutex<HashMap<u32, (Global, usize)>>,
    weaks: Mutex<Weaks>,
}

#[derive(Default)]
struct Weaks {
    all: Vec<Option<Weak>>,
    free: Vec<usize>,
}

/// Makes a reference for the current call.
pub fn local(env: &Env, r: Ref) -> u64 {
    if r.is_null() {
        return 0;
    }
    env.locals().push(r);
    r.offset() as u64 | LOCAL
}

impl Table {
    /// The object of a reference. `None` when it is not a valid one.
    pub fn get(&self, env: &Env, handle: u64) -> Option<Ref> {
        if handle == 0 {
            return Some(Ref::NULL);
        }
        match handle & KIND {
            LOCAL | GLOBAL => {
                let r = Ref::from_offset(u32::try_from(handle & !KIND).ok()?);
                env.is_object(r).then_some(r)
            }
            WEAK => {
                let weaks = self.weaks.lock();
                let w = weaks.all.get(usize::try_from(handle >> 3).ok()?)?.as_ref()?;
                Some(w.get(env).unwrap_or_default())
            }
            _ => None,
        }
    }

    pub fn add_global(&self, env: &Env, r: Ref) -> u64 {
        if r.is_null() {
            return 0;
        }
        self.globals.lock().entry(r.offset()).or_insert_with(|| (env.global(r), 0)).1 += 1;
        r.offset() as u64 | GLOBAL
    }

    /// False when there is no such reference.
    pub fn drop_global(&self, handle: u64) -> bool {
        let mut all = self.globals.lock();
        let key = (handle & !KIND) as u32;
        let Some(entry) = all.get_mut(&key).filter(|_| handle & KIND == GLOBAL) else { return false };
        entry.1 -= 1;
        if entry.1 == 0 {
            all.remove(&key);
        }
        true
    }

    pub fn add_weak(&self, env: &Env, r: Ref) -> u64 {
        if r.is_null() {
            return 0;
        }
        let mut weaks = self.weaks.lock();
        let w = Some(env.weak(r));
        let i = match weaks.free.pop() {
            Some(i) => {
                weaks.all[i] = w;
                i
            }
            None => {
                weaks.all.push(w);
                weaks.all.len() - 1
            }
        };
        (i as u64) << 3 | WEAK
    }

    pub fn drop_weak(&self, handle: u64) -> bool {
        let mut weaks = self.weaks.lock();
        let i = (handle >> 3) as usize;
        let known = handle & KIND == WEAK && weaks.all.get_mut(i).is_some_and(|w| w.take().is_some());
        if known {
            weaks.free.push(i);
        }
        known
    }

    /// `GetObjectRefType`: 0 for something else.
    pub fn kind(&self, env: &Env, handle: u64) -> u64 {
        let r = self.get(env, handle).filter(|r| !r.is_null());
        match handle & KIND {
            LOCAL if r.is_some_and(|r| env.locals().contains(r)) => LOCAL,
            GLOBAL if self.globals.lock().contains_key(&((handle & !KIND) as u32)) => GLOBAL,
            // A weak reference stays one when its object is gone.
            WEAK if self.weaks.lock().all.get((handle >> 3) as usize).is_some_and(Option::is_some) => WEAK,
            _ => 0,
        }
    }
}

/// The object of a reference that is not weak, without a look at whether it is valid.
pub fn is_local(handle: u64) -> bool {
    handle & KIND == LOCAL
}

/// The place that a local or global reference names.
pub fn place(handle: u64) -> Ref {
    Ref::from_offset((handle & !KIND) as u32)
}
