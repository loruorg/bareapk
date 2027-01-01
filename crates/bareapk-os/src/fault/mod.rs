//! Memory faults of the host, as a value instead of the end of the process.
//!
//! Guest code uses addresses that nobody checked. [`guard`] runs code that may touch them and returns the fault when one
//! happens. Code that was made at run time can add a [`Handler`], which sees the registers at the fault first.
//!
//! The handler of the host is installed once for the process, because the system has only one place for it. It looks only at
//! data of the thread that faulted. A fault outside of a guard goes to the handler that was there before.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::errno::{Errno, Result};

#[cfg(all(
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    ),
    any(target_os = "linux", target_os = "android", target_os = "macos", windows)
))]
mod jump;
#[cfg(not(all(
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    ),
    any(target_os = "linux", target_os = "android", target_os = "macos", windows)
)))]
#[path = "none.rs"]
mod jump;
mod packed;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
pub mod redirect;
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(target_os = "wasi", path = "web.rs")]
mod system;

pub use packed::{uses_of_closed_memory, watch_packed_memory};
pub use system::Context;

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub address: usize,
    /// The instruction of the host that touched the address.
    pub pc: usize,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Nothing is mapped at the address.
    Unmapped,
    /// The page does not allow the access.
    Denied,
    /// The file behind the page is shorter, or the address is not aligned.
    Bus,
    /// The host does not know the instruction.
    Illegal,
    /// Integer division, or a trap of a floating point unit.
    Arithmetic,
    /// A breakpoint.
    Trap,
    /// Code that runs directly has asked the kernel for something. Only on systems that can hand such a call back, see
    /// [`redirect`].
    SystemCall,
    /// [`interrupt`] was called for this thread. Without a handler that takes it, nothing happens.
    Interrupt,
}

/// What a handler has done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing. The next handler looks at it.
    Pass,
    /// The registers in the context are changed. The thread goes on with them.
    Resume,
    /// The guard around the code returns the fault.
    Unwind,
}

/// Runs on the stack of a signal handler. It must not allocate, lock or panic.
pub type Handler = fn(&mut Context<'_>, &Fault) -> Action;

const MOST: usize = 8;
static HANDLERS: [AtomicUsize; MOST] = [const { AtomicUsize::new(0) }; MOST];
/// The one that comes before the others, or 0.
static FIRST: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The innermost guard of this thread.
    static POINT: Cell<*mut jump::Point> = const { Cell::new(std::ptr::null_mut()) };
}

/// Adds a handler that sees every memory fault of the process, or does nothing when it is there already.
pub fn add_handler(handler: Handler) {
    install();
    let new = handler as *const () as usize;
    for slot in &HANDLERS {
        match slot.compare_exchange(0, new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return,
            Err(old) if old == new => return,
            Err(_) => {}
        }
    }
    panic!("more than {MOST} fault handlers");
}

/// Adds the handler that sees each fault before all others. It is for memory that comes back when somebody touches it: such a
/// fault is no mistake of the code, also not of guest code that called a function of the host. There is one in a process.
fn set_first_handler(handler: Handler) {
    install();
    let new = handler as *const () as usize;
    let old = FIRST.swap(new, Ordering::AcqRel);
    assert!(old == 0 || old == new, "two fault handlers want to be the first");
}

/// Installs the handler of the host. Threads that run guest code call it once more for the stack that signals run on.
pub fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(system::install);
    system::prepare_thread();
}

/// Called by the handler of the host. `true` when the thread goes on with the registers in `context`.
// A browser has no faults that a program sees.
#[cfg_attr(target_os = "wasi", allow(dead_code))]
fn dispatch(context: &mut Context<'_>, fault: &Fault) -> bool {
    let point = POINT.get();
    // The wish of another thread can come at any time, and what is guarded has no fault then.
    let mut unwind = !point.is_null() && fault.kind != Kind::Interrupt;
    let first = FIRST.load(Ordering::Acquire);
    let others = HANDLERS.iter().map(|slot| slot.load(Ordering::Acquire)).take_while(|h| *h != 0);
    for h in std::iter::once(first).filter(|h| *h != 0).chain(others) {
        // SAFETY: only the two functions above write the slots, with functions of this type.
        let h: Handler = unsafe { std::mem::transmute::<usize, Handler>(h) };
        match h(context, fault) {
            Action::Pass => {}
            Action::Resume => return true,
            Action::Unwind => {
                unwind = !point.is_null();
                break;
            }
        }
    }
    if unwind {
        // SAFETY: the innermost guard of this thread is still on its stack, because it clears `POINT` when it returns.
        unsafe {
            (*point).fault = Some(*fault);
            jump::resume_at(context, point);
        }
    }
    unwind
}

/// Runs `f`. When it faults, the rest of it is skipped and the fault is returned.
///
/// # Safety
/// `f` must own nothing that needs `Drop` while it touches the memory in question, and hold no lock.
pub unsafe fn guard(mut f: impl FnMut()) -> std::result::Result<(), Fault> {
    extern "C" fn call<F: FnMut()>(f: *mut u8) {
        // SAFETY: `guard` passes a pointer to its closure, which lives through the call.
        unsafe { (*f.cast::<F>())() }
    }
    fn typed<F: FnMut()>(_: &F) -> extern "C" fn(*mut u8) {
        call::<F>
    }
    let entry = typed(&f);
    let mut point = jump::Point::new();
    let before = POINT.replace(&mut point);
    // SAFETY: `entry` fits the closure. If it does not come back, the handler has put this frame back as it was.
    unsafe { jump::enter(entry, (&raw mut f).cast(), &mut point) };
    POINT.set(before);
    match point.fault {
        Some(f) => Err(f),
        None => Ok(()),
    }
}

/// Copies from memory that may not be there.
pub fn copy_from(address: usize, to: &mut [u8]) -> Result<()> {
    if to.is_empty() {
        return Ok(());
    }
    if address < 4096 {
        return Err(Errno::EFAULT);
    }
    let (at, len) = (to.as_mut_ptr(), to.len());
    // SAFETY: the closure owns nothing. The target is a valid slice, and a fault at the source ends the copy.
    unsafe { guard(|| std::ptr::copy_nonoverlapping(address as *const u8, at, len)) }
        .map_err(|_| Errno::EFAULT)
}

/// Copies to memory that may not be there.
pub fn copy_to(address: usize, from: &[u8]) -> Result<()> {
    if from.is_empty() {
        return Ok(());
    }
    if address < 4096 {
        return Err(Errno::EFAULT);
    }
    // SAFETY: the closure owns nothing. The source is a valid slice, and a fault at the target ends the copy.
    unsafe { guard(|| std::ptr::copy_nonoverlapping(from.as_ptr(), address as *mut u8, from.len())) }
        .map_err(|_| Errno::EFAULT)
}

/// Checks that a range can be read, or read and written, by touching each page of it.
pub fn probe(address: usize, len: usize, write: bool) -> Result<()> {
    if len == 0 {
        return Ok(());
    }
    let last = address.checked_add(len - 1).ok_or(Errno::EFAULT)?;
    if address < 4096 {
        return Err(Errno::EFAULT);
    }
    // SAFETY: the closure owns nothing. A write puts back what was there in one step, so no other thread can notice it.
    unsafe {
        guard(|| {
            let mut at = address;
            loop {
                if write {
                    // The compiler must not see that nothing changes, or it leaves the write out.
                    let byte = std::sync::atomic::AtomicU8::from_ptr(at as *mut u8);
                    let old = std::hint::black_box(byte.load(Ordering::Relaxed));
                    let _ = byte.compare_exchange(
                        old,
                        std::hint::black_box(old),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                } else {
                    std::hint::black_box((at as *const u8).read_volatile());
                }
                match (at & !4095).checked_add(4096) {
                    Some(next) if next <= last => at = next,
                    _ => break,
                }
            }
        })
    }
    .map_err(|_| Errno::EFAULT)
}

/// Copies a text that ends in zero, up to `most` bytes. `ENAMETOOLONG` when it is longer.
pub fn copy_text(address: usize, most: usize) -> Result<Vec<u8>> {
    let mut out = vec![];
    let mut at = address;
    loop {
        // Up to the end of the page, because the next one may not be there.
        let n = (4096 - at % 4096).min(256);
        let mut part = [0; 256];
        copy_from(at, &mut part[..n])?;
        if let Some(end) = part[..n].iter().position(|&b| b == 0) {
            out.extend_from_slice(&part[..end]);
            return if out.len() > most { Err(Errno::ENAMETOOLONG) } else { Ok(out) };
        }
        out.extend_from_slice(&part[..n]);
        if out.len() > most {
            return Err(Errno::ENAMETOOLONG);
        }
        at += n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    #[test]
    fn an_interrupt_is_no_fault() {
        use std::sync::atomic::{AtomicBool, AtomicI32};
        install();
        let (thread, is_over) = (AtomicI32::new(0), AtomicBool::new(false));
        std::thread::scope(|s| {
            let copies = s.spawn(|| {
                install();
                thread.store(redirect::thread(), Ordering::SeqCst);
                let (from, mut to) = ([7u8; 4096], [0u8; 4096]);
                let copy = |_| copy_from(from.as_ptr() as usize, &mut to);
                let result = (0..300_000).try_for_each(copy);
                is_over.store(true, Ordering::SeqCst);
                result
            });
            while !is_over.load(Ordering::SeqCst) {
                let thread = thread.load(Ordering::SeqCst);
                if thread != 0 {
                    redirect::interrupt(thread);
                }
            }
            assert_eq!(copies.join().unwrap(), Ok(()));
        });
    }

    #[test]
    fn bad_addresses_are_errors() {
        install();
        let mut b = [1u8; 16];
        assert_eq!(copy_from(0x7000, &mut b), Err(Errno::EFAULT));
        assert_eq!(copy_to(0x10_0000, &b), Err(Errno::EFAULT));
        let text = b"hello\0";
        assert_eq!(copy_text(text.as_ptr() as usize, 100).unwrap(), b"hello");
        assert_eq!(copy_text(text.as_ptr() as usize, 3), Err(Errno::ENAMETOOLONG));
        // Constants cannot be written.
        assert_eq!(probe(text.as_ptr() as usize, 1, false), Ok(()));
        static FIXED: [u8; 4] = [1, 2, 3, 4];
        assert_eq!(probe(FIXED.as_ptr() as usize, 4, true), Err(Errno::EFAULT));
        assert_eq!(probe(b.as_ptr() as usize, 16, true), Ok(()));
        assert_eq!(probe(usize::MAX - 2, 16, true), Err(Errno::EFAULT));
        for i in 0..1000 {
            // SAFETY: the closure owns nothing.
            let f = unsafe { guard(|| (0x5000 as *mut u32).write_volatile(i)) }.unwrap_err();
            assert_eq!((f.address, f.kind), (0x5000, Kind::Unmapped));
        }
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    fn an_interruption_is_no_fault_of_guarded_code() {
        use std::sync::atomic::{AtomicBool, AtomicI32};
        install();
        let (thread, is_over) = (AtomicI32::new(0), AtomicBool::new(false));
        std::thread::scope(|s| {
            let copies = s.spawn(|| {
                thread.store(redirect::thread(), Ordering::Release);
                let (from, mut to) = ([7u8; 4096], [0u8; 4096]);
                let mut lost = 0;
                while !is_over.load(Ordering::Acquire) {
                    lost += copy_from(from.as_ptr() as usize, &mut to).is_err() as u32;
                }
                lost
            });
            while thread.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            for _ in 0..20_000 {
                redirect::interrupt(thread.load(Ordering::Acquire));
            }
            is_over.store(true, Ordering::Release);
            assert_eq!(copies.join().unwrap(), 0);
        });
    }

    #[test]
    fn guards_nest_and_every_thread_has_its_own() {
        install();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    install();
                    let mut inner = 0;
                    for _ in 0..500 {
                        // SAFETY: the closures own nothing.
                        let outer = unsafe {
                            guard(|| {
                                inner += guard(|| (0x6000 as *mut u8).write_volatile(1)).is_err() as i32;
                                (0x8000 as *mut u8).write_volatile(1);
                            })
                        };
                        assert_eq!(outer.unwrap_err().address, 0x8000);
                    }
                    assert_eq!(inner, 500);
                });
            }
        });
    }
}
