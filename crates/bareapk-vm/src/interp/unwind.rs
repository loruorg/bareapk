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
        return only_gives_back(method, pc);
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

/// The handler at the end of a `synchronized` block. It only gives the monitor back, which a thread that ends does too: others can wait
/// for the monitor when the runtime goes on. All other code of the app has ended.
fn only_gives_back(method: &'static Method, pc: u32) -> Option<(u32, u32)> {
    const MOVE_EXCEPTION: u16 = 0x0d;
    const MONITOR_EXIT: u16 = 0x1e;
    const THROW: u16 = 0x27;
    let code = method.code()?;
    let (n, address) = (0..).zip(code.catches_at(pc).ok()??).find_map(|(n, one)| {
        let one = one.ok().filter(|one| one.ty.is_none())?;
        Some((n, one.address))
    })?;
    let &[first, second, third] = code.insns.get(address as usize..)?.first_chunk()?;
    let fits = [first & 0xff, second & 0xff, third & 0xff] == [MOVE_EXCEPTION, MONITOR_EXIT, THROW];
    // The block goes on to the end of the handler. One that fails there does not run again.
    (fits && first >> 8 == third >> 8 && !(address..address + 3).contains(&pc)).then_some((n, address))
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
