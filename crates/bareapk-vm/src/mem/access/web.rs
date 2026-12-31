//! WebAssembly has one order for atomic accesses, the strongest one, and there a store takes about five times as long as a plain
//! one. Its plain accesses to an aligned place do not tear either, so they are enough for `Relaxed`. They are volatile here,
//! because the compiler may not take them apart or leave them out.

use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use super::InHeap;

macro_rules! bits {
    ($($t:ty, $atomic:ty;)*) => {$(
        impl InHeap for $t {
            #[inline(always)]
            unsafe fn load(p: *const u8, order: Ordering) -> Self {
                // SAFETY: passed on to the caller.
                unsafe {
                    match order {
                        Ordering::Relaxed => p.cast::<$t>().read_volatile(),
                        _ => <$atomic>::from_ptr(p.cast_mut().cast()).load(order),
                    }
                }
            }
            #[inline(always)]
            unsafe fn store(p: *mut u8, bits: Self, order: Ordering) {
                // SAFETY: as above.
                unsafe {
                    match order {
                        Ordering::Relaxed => p.cast::<$t>().write_volatile(bits),
                        _ => <$atomic>::from_ptr(p.cast()).store(bits, order),
                    }
                }
            }
        }
    )*};
}

bits! { u8, AtomicU8; u16, AtomicU16; u32, AtomicU32; u64, AtomicU64; }
