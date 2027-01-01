//! Empty blocks for threads that find the lock of the heap taken. On a busy computer whoever has the lock can stand still for a
//! tenth of a second, and a thread with sound must not wait for that.

use std::sync::MutexGuard;
use std::sync::atomic::{AtomicU32, Ordering::*};

use super::{BLOCK, BlockState, Blocks, Bump, Heap, Until};

/// Zero stands for none. The blocks are in the state [`BlockState::Free`] and in no list.
#[derive(Default)]
pub(super) struct Reserve([AtomicU32; 8]);

impl Reserve {
    fn take(&self) -> Option<u32> {
        self.0.iter().map(|place| place.swap(0, AcqRel)).find(|block| *block != 0)
    }

    /// Takes as many of these blocks as it has room for.
    pub fn fill(&self, free: &mut Vec<u32>) {
        for place in self.0.iter().filter(|place| place.load(Relaxed) == 0) {
            let Some(block) = free.pop() else { return };
            // Only somebody with the lock puts one in.
            place.store(block, Release);
        }
    }

    pub fn empty(&self) -> impl Iterator<Item = u32> {
        std::iter::from_fn(|| self.take())
    }
}

impl Heap {
    /// The lock, or a block from the reserve when another thread has it. A thread gets one block in this way and then waits,
    /// or one that makes much garbage would take all of them.
    pub(super) fn lock_or_block(&self, bump: &Bump, until: Until) -> Result<MutexGuard<'_, Blocks>, u32> {
        if let Ok(b) = self.blocks.try_lock() {
            bump.is_ahead.set(false);
            return Ok(b);
        }
        if !bump.is_ahead.get()
            && self.may_grow(BLOCK as usize, until)
            && let Some(block) = self.reserve.take()
        {
            bump.is_ahead.set(true);
            return Err(self.use_empty(block, true));
        }
        Ok(self.lock())
    }

    /// Gives an empty block to the calling thread. `dirty` tells that it has old contents.
    pub(super) fn use_empty(&self, block: u32, dirty: bool) -> u32 {
        self.since.fetch_add(BLOCK as usize, Relaxed);
        self.activity.note();
        self.set_state(block, BlockState::Used);
        if dirty {
            // SAFETY: the block is empty and belongs to this thread now.
            unsafe { std::ptr::write_bytes(self.space.at(block), 0, BLOCK as usize) };
        }
        block
    }
}
