//! One source, several instruction sets. Kernels are plain loops over fixed blocks. On x86-64 they are
//! compiled a second time with AVX2, and a check at run time chooses. The numbers are the same, because
//! nothing here allows the compiler to reorder float operations.

#[cfg(target_arch = "x86_64")]
use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(target_arch = "x86_64")]
static LEVEL: AtomicU8 = AtomicU8::new(0);

/// True when the wide versions may run.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub fn has_avx2() -> bool {
    match LEVEL.load(Ordering::Relaxed) {
        0 => detect(),
        level => level == 2,
    }
}

#[cfg(target_arch = "x86_64")]
#[cold]
fn detect() -> bool {
    let wide = std::arch::is_x86_feature_detected!("avx2");
    LEVEL.store(if wide { 2 } else { 1 }, Ordering::Relaxed);
    wide
}

/// Chooses the plain versions for the whole process. For tests that compare both.
#[doc(hidden)]
pub fn force_portable(on: bool) {
    #[cfg(target_arch = "x86_64")]
    LEVEL.store(if on { 1 } else { 0 }, Ordering::Relaxed);
    #[cfg(not(target_arch = "x86_64"))]
    let _ = on;
}

/// Declares functions whose bodies are compiled for each instruction set.
macro_rules! kernels {
    ($($(#[$meta:meta])* $vis:vis fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)? $body:block)*) => {$(
        $(#[$meta])*
        #[inline]
        #[allow(clippy::too_many_arguments)]
        $vis fn $name($($arg: $ty),*) $(-> $ret)? {
            #[inline(always)]
            #[allow(clippy::too_many_arguments)]
            fn plain($($arg: $ty),*) $(-> $ret)? $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                #[allow(clippy::too_many_arguments)]
                fn with_avx2($($arg: $ty),*) $(-> $ret)? {
                    plain($($arg),*)
                }
                if $crate::raster::simd::has_avx2() {
                    // SAFETY: the processor has AVX2.
                    return unsafe { with_avx2($($arg),*) };
                }
            }
            plain($($arg),*)
        }
    )*};
}
pub(crate) use kernels;
