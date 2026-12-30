//! From an exception to the code that handles it.

use super::frame::{ENTRY, Frame, WATCHED};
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
    env.note_exception(exception);
    loop {
        // SAFETY: `frame` is the youngest activation of this thread.
        let f = unsafe { &*frame };
        let (method, pc) = (f.method(), f.pc_offset());
        if let Some((_, at)) = handler(env, method, pc, class, exception) {
            env.exception.set(Ref::NULL);
            env.forget_exception();
            let pc = method.insns().wrapping_add(at as usize);
            return Some((frame, pc, exception));
        }
        let (prev, flags) = (f.prev, f.flags.get());
        let last = flags & ENTRY != 0;
        env.pop(frame);
        if flags & WATCHED != 0 {
            env.note_end(f);
        }
        if last {
            return None;
        }
        frame = prev;
    }
}

/// The handler of an instruction for an exception: its number in the list, and its address.
pub(crate) fn handler(
    env: &Env,
    method: &'static Method,
    pc: u32,
    class: &'static Class,
    exception: Ref,
) -> Option<(u32, u32)> {
    if env.is_end(exception) {
        return None;
    }
    let from = method.class_static();
    let file = from.file()?;
    for (n, c) in (0..).zip(method.code()?.catches_at(pc).ok()??) {
        let c = c.ok()?;
        let Some(ty) = c.ty else { return Some((n, c.address)) };
        let known = file.known_type(ty).or_else(|| {
            // Looking for the class can run code and throw. A class that does not exist catches nothing.
            env.exception.set(Ref::NULL);
            let found = env.resolve_type(from, ty).ok();
            env.exception.set(exception);
            found
        });
        if known.is_some_and(|k| class.is_subclass_of(k)) {
            return Some((n, c.address));
        }
    }
    None
}

/// The address of the handler for exceptions of a class, as far as the names of the classes tell it. It runs no code.
pub(crate) fn handler_without_code(method: &'static Method, pc: u32, class: &'static Class) -> Option<u32> {
    let dex = method.class_static().dex()?;
    let is_named =
        |wanted: &[u8]| std::iter::successors(Some(class), |c| c.parent()).any(|c| c.desc() == wanted);
    let mut all = method.code()?.catches_at(pc).ok()??;
    let fits = |ty| dex.type_name(ty).is_ok_and(|name| is_named(name.as_bytes()));
    all.find_map(|c| c.ok().filter(|c| c.ty.is_none_or(fits))).map(|c| c.address)
}
