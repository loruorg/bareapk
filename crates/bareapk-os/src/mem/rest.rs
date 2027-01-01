//! Memory of the guest that nobody uses for long. It is packed, and comes back piece by piece when somebody touches it. The
//! guest does not notice, and its threads go on meanwhile.

use std::sync::atomic::{AtomicUsize, Ordering::*, fence};
use std::time::Duration;

use bareapk_mem::{Cold, Contents};

use super::{Area, Memory};
use crate::abi::{GUEST_PAGE, PROT_EXEC, PROT_READ, PROT_WRITE};
use crate::fault;

/// How many calls of the host work with memory that somebody has given to them.
static USES: AtomicUsize = AtomicUsize::new(0);

/// The host reads or writes some memory while this exists. It gets no fault that brings a packed page back, only an error.
/// Such calls must not wait for long, because nothing is packed meanwhile.
pub(crate) struct Use(());

impl Use {
    pub fn of(bytes: &[u8]) -> Use {
        USES.fetch_add(1, SeqCst);
        // Either the packer sees this, or this thread sees that the packer works, and waits for it.
        fence(SeqCst);
        bareapk_mem::bring_back(bytes.as_ptr() as usize, bytes.len());
        Use(())
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        USES.fetch_sub(1, Release);
    }
}

/// The host can be in the middle of a call. Then another try comes a moment later.
const TRIES: usize = 20;
const PAUSE: Duration = Duration::from_micros(200);
/// An area of this size is a reservation, and to look for its pages would take long.
const HUGE: usize = 1 << 30;

impl Memory {
    /// Packs the private memory of the guest. Returns the bytes before and after, or
    /// None when there was nothing to win.
    pub fn pack(&self) -> Option<(usize, usize)> {
        if !bareapk_mem::COMES_ALONE {
            return None;
        }
        let mut state = self.state.lock();
        if state.members.len() > 1 {
            // They work, and most of what they have is in images.
            return None;
        }
        let page = state.host.page_size();
        let is_meant = |a: &&Area| {
            let access = a.prot & (PROT_READ | PROT_WRITE | PROT_EXEC);
            let is_own = !a.shared && !a.file && !a.foreign;
            is_own && access == PROT_READ | PROT_WRITE && a.end - a.start < HUGE
        };
        let mut parts: Vec<(usize, usize)> = vec![];
        for area in state.member(self.me).table.areas.values().filter(is_meant) {
            match parts.last_mut() {
                // A piece can lie in two areas that differ in their names only.
                Some((start, len)) if *start + *len == area.start => *len += area.end - area.start,
                _ => parts.push((area.start, area.end - area.start)),
            }
        }
        if page > GUEST_PAGE {
            // The rest of a page of the host can belong to a neighbour.
            for (start, len) in &mut parts {
                let (from, to) = (start.next_multiple_of(page), (*start + *len) / page * page);
                (*start, *len) = (from, to.saturating_sub(from));
            }
            parts.retain(|part| part.1 > 0);
        }
        if parts.is_empty() {
            return None;
        }
        let cold = self.cold.get_or_init(|| {
            fault::watch_packed_memory();
            Cold::new()
        });
        let cold = cold.as_ref()?;
        let contents = Contents { parts, mapped: &[], dead: &[] };
        let mut sizes = (0, 0);
        for place in bareapk_mem::changed_places(&contents.parts) {
            // SAFETY: the parts are private and belong to the guest, and no mapping changes while this thread has the lock.
            // Calls of the host with memory of the guest have a `Use`.
            let pack = || unsafe { cold.pack(&contents, place, || USES.load(SeqCst) == 0) };
            let wait = |_: &usize| std::thread::sleep(PAUSE);
            if let Some((before, after)) = pack().or_else(|| (1..TRIES).inspect(wait).find_map(|_| pack())) {
                sizes = (sizes.0 + before, sizes.1 + after);
            }
        }
        cold.squeeze();
        (sizes.0 > 0).then_some(sizes)
    }

    /// Frees the packed bytes of memory that is back. For a guest that works again.
    pub fn forget_packed(&self) {
        if let Some(Some(cold)) = self.cold.get() {
            cold.forget();
        }
    }

    /// Has to come before the host drops contents of the guest, under the lock of the table.
    pub(super) fn bring_back(&self, start: usize, end: usize) {
        if let Some(Some(cold)) = self.cold.get() {
            cold.bring_back(start, end - start);
        }
    }

    /// Has to come before the host changes a mapping of the guest, under the lock of the table.
    pub(super) fn let_go(&self, start: usize, end: usize) {
        if let Some(Some(cold)) = self.cold.get() {
            cold.let_go(start, end - start);
        }
    }
}
