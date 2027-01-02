//! Faults of memory that is packed. It comes back, and the instruction runs again.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use bareapk_mem::Touch;

use super::{Action, Context, Fault, Kind};

static MISTAKES: AtomicUsize = AtomicUsize::new(0);
/// The instruction of the last one.
static LAST: AtomicUsize = AtomicUsize::new(0);

/// Gives tables their pages, and brings pages back for code that uses them without a word to their owner.
fn on_fault(context: &mut Context<'_>, fault: &Fault) -> Action {
    if !matches!(fault.kind, Kind::Denied | Kind::Unmapped) && !can_be_closed(context, fault.kind) {
        return Action::Pass;
    }
    match bareapk_mem::on_fault(fault.address) {
        None => return Action::Pass,
        Some(Touch::Closed) => {
            LAST.store(fault.pc, Relaxed);
            MISTAKES.fetch_add(1, Relaxed);
        }
        Some(Touch::Packed | Touch::Late | Touch::Done) => {}
    }
    Action::Resume
}

/// macOS on arm64 has the same signal and the same code for a closed page and for an address that is not aligned.
#[cfg(all(target_arch = "aarch64", target_vendor = "apple"))]
fn can_be_closed(context: &Context<'_>, kind: Kind) -> bool {
    kind == Kind::Bus && !context.is_misaligned()
}

#[cfg(not(all(target_arch = "aarch64", target_vendor = "apple")))]
fn can_be_closed(_: &Context<'_>, _: Kind) -> bool {
    false
}

/// Has to come before [`bareapk_mem::Cold`] packs anything, and before the first use of a table from
/// [`bareapk_mem::commit_late`].
pub fn watch_packed_memory() {
    super::set_first_handler(on_fault);
}

/// How often code of this process has used memory that was closed, and the address of the last instruction that did.
pub fn uses_of_closed_memory() -> (usize, usize) {
    (MISTAKES.load(Relaxed), LAST.load(Relaxed))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use bareapk_mem::{Cold, Contents, page_size};

    /// The system tells of a closed page in its own way, and the handler of this process must know it.
    #[test]
    fn packed_memory_comes_back_when_somebody_touches_it() {
        const LEN: usize = 4 << 20;
        if !Cold::WORKS {
            return;
        }
        watch_packed_memory();
        super::super::install();
        // SAFETY: the memory is new, and only this test knows it.
        unsafe {
            let (access, flags) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON);
            let start = libc::mmap(std::ptr::null_mut(), LEN, access, flags, -1, 0).cast::<u8>();
            assert_ne!(start.cast(), libc::MAP_FAILED);
            let words = std::slice::from_raw_parts_mut(start.cast::<u32>(), LEN / 4);
            words.iter_mut().enumerate().for_each(|(i, word)| *word = i as u32 / 100);
            let cold = Cold::new().unwrap();
            let contents = Contents { parts: vec![(start as usize, LEN)], mapped: &[], dead: &[] };
            assert!(cold.close(contents).is_some());
            cold.open();
            let wrong = (0..LEN / 4).step_by(page_size() / 4 + 1);
            let wrong = wrong.filter(|i| start.cast::<u32>().add(*i).read_volatile() != *i as u32 / 100);
            assert_eq!(wrong.count(), 0);
            start.add(LEN / 2).write_volatile(7);
            assert_eq!(start.add(LEN / 2).read_volatile(), 7);
            assert_eq!(cold.packed(), []);
        }
    }
}
