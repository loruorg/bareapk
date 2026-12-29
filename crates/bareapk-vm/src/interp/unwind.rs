//! From an exception to the code that handles it.

use std::sync::atomic::Ordering::Relaxed;

use super::frame::{ENTRY, Frame, LOCKED};
use crate::Env;
use crate::class::{Class, Method};
use crate::object::Ref;

/// Ends activations until one handles the pending exception. Returns its frame and handler, and the exception, which is
/// not pending any more. Returns None after the end of the activation that Rust code called.
#[cold]
#[inline(never)]
pub(crate) fn unwind(env: &Env, mut frame: *mut Frame) -> Option<(*mut Frame, *const u16, Ref)> {
    let exception = env.exception();
    let class = env.class_of_static(exception);
    loop {
        // SAFETY: `frame` is the youngest activation of this thread.
        let f = unsafe { &*frame };
        if let Some(at) = handler(env, f.method(), f.pc_offset(), class, exception) {
            env.exception.set(Ref::NULL);
            let pc = f.method().insns.load(Relaxed).cast_const().wrapping_add(at as usize);
            return Some((frame, pc, exception));
        }
        if f.flags.get() & LOCKED != 0 && env.monitor_exit(f.lock.get()).is_err() {
            // Code that left the monitor too often gets the exception about that instead.
        }
        let (prev, last) = (f.prev, f.flags.get() & ENTRY != 0);
        env.pop(frame);
        if last {
            return None;
        }
        frame = prev;
    }
}

fn handler(
    env: &Env,
    method: &'static Method,
    pc: u32,
    class: &'static Class,
    exception: Ref,
) -> Option<u32> {
    let from = method.class_static();
    let file = from.dex?;
    for c in method.code()?.catches_at(pc).ok()?? {
        let c = c.ok()?;
        let Some(ty) = c.ty else { return Some(c.address) };
        let known = file.known_type(ty).or_else(|| {
            // Looking for the class can run code and throw. A class that does not exist catches nothing.
            env.exception.set(Ref::NULL);
            let found = env.resolve_type(from, ty).ok();
            env.exception.set(exception);
            found
        });
        if known.is_some_and(|k| class.is_subclass_of(k)) {
            return Some(c.address);
        }
    }
    None
}
