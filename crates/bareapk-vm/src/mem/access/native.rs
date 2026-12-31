//! Atomic accesses. With `Relaxed` they are the usual instructions of the processor.

use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use super::InHeap;

macro_rules! bits {
    ($($t:ty, $atomic:ty;)*) => {$(
        impl InHeap for $t {
            #[inline(always)]
            unsafe fn load(p: *const u8, order: Ordering) -> Self {
                // SAFETY: passed on to the caller.
                unsafe { <$atomic>::from_ptr(p.cast_mut().cast()) }.load(order)
            }
            #[inline(always)]
            unsafe fn store(p: *mut u8, bits: Self, order: Ordering) {
                // SAFETY: as above.
                unsafe { <$atomic>::from_ptr(p.cast()) }.store(bits, order);
            }
        }
    )*};
}

bits! { u8, AtomicU8; u16, AtomicU16; u32, AtomicU32; u64, AtomicU64; }
