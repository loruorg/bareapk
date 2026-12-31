//! Memory of the guest that nobody uses for long. It is packed, and comes back piece by piece when somebody touches it. The
//! guest does not notice, and its threads go on meanwhile.

use std::sync::atomic::{AtomicUsize, Ordering::*, fence};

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

/// The kernel may be in the middle of a call. Then another try comes a moment later.
const TRIES: usize = 20;

impl Memory {
    /// Packs the private memory of the guest, which takes some milliseconds for each MB. Returns the bytes before and after, or
    /// None when there was nothing to win.
    pub fn pack(&self) -> Option<(usize, usize)> {
        let state = self.state.lock();
        let page = state.host.page_size();
        let is_meant = |a: &&Area| {
            let access = a.prot & (PROT_READ | PROT_WRITE | PROT_EXEC);
            !a.shared && !a.file && !a.foreign && access == PROT_READ | PROT_WRITE
        };
        let mut parts: Vec<(usize, usize)> = vec![];
        for area in state.table.areas.values().filter(is_meant) {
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
        for _ in 0..TRIES {
            let contents = Contents { parts: parts.clone(), mapped: &[], dead: &[] };
            // SAFETY: the parts are private and belong to the guest, and no mapping changes while this thread has the lock.
            // Calls of the host with memory of the guest have a `Use`.
            let sizes = unsafe { cold.pack(contents, || USES.load(SeqCst) == 0) };
            if sizes.is_some() || USES.load(SeqCst) == 0 {
                cold.squeeze();
                return sizes;
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        None
    }

    /// Frees the packed bytes of memory that is back. For a guest that works again.
    pub fn forget_packed(&self) {
        if let Some(Some(cold)) = self.cold.get() {
            cold.forget();
        }
    }

    /// Has to come before the host changes a mapping of the guest, under the lock of the table.
    pub(super) fn let_go(&self, start: usize, end: usize) {
        if let Some(Some(cold)) = self.cold.get() {
            cold.let_go(start, end - start);
        }
    }
}
