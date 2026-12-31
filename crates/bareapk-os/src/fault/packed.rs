//! Faults of memory that is packed. It comes back, and the instruction runs again.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use bareapk_mem::Touch;

use super::{Action, Context, Fault, Kind};

static MISTAKES: AtomicUsize = AtomicUsize::new(0);
/// The instruction of the last one.
static LAST: AtomicUsize = AtomicUsize::new(0);

/// Gives tables their pages, and brings pages back for code that uses them without a word to their owner.
fn on_fault(_: &mut Context<'_>, fault: &Fault) -> Action {
    if !matches!(fault.kind, Kind::Denied | Kind::Unmapped) {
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

/// Has to come before [`bareapk_mem::Cold`] packs anything, and before the first use of a table from
/// [`bareapk_mem::commit_late`].
pub fn watch_packed_memory() {
    super::set_first_handler(on_fault);
}

/// How often code of this process has used memory that was closed, and the address of the last instruction that did.
pub fn uses_of_closed_memory() -> (usize, usize) {
    (MISTAKES.load(Relaxed), LAST.load(Relaxed))
}
