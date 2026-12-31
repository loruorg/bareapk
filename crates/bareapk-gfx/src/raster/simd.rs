//! One source, several instruction sets. Kernels are plain loops over fixed blocks. On x86-64 they are
//! compiled a second time with AVX2, and a check at run time chooses. WebAssembly cannot choose, so there the whole program has
//! the wide instructions or none. The numbers are the same, because nothing here allows the compiler to reorder float
//! operations.

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_feature = "simd128"))]
use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_feature = "simd128"))]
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

/// True when code for NEON may run. All 64-bit Arm processors have it.
#[cfg(target_arch = "aarch64")]
pub fn has_neon() -> bool {
    LEVEL.load(Ordering::Relaxed) != 1
}

/// True when the wide versions for WebAssembly may run.
#[cfg(target_feature = "simd128")]
pub fn has_simd128() -> bool {
    LEVEL.load(Ordering::Relaxed) != 1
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
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_feature = "simd128"))]
    LEVEL.store(if on { 1 } else { 0 }, Ordering::Relaxed);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_feature = "simd128")))]
    let _ = on;
}

/// The larger number, and `b` when `a` is none. WebAssembly has no instruction for `f32::max`, but one for this comparison, which
/// other processors do more slowly than theirs for `f32::max`. Only `a` may be no number.
#[inline(always)]
pub fn larger(a: f32, b: f32) -> f32 {
    if cfg!(target_family = "wasm") { if a > b { a } else { b } } else { a.max(b) }
}

/// The smaller number, as [`larger`].
#[inline(always)]
pub fn smaller(a: f32, b: f32) -> f32 {
    if cfg!(target_family = "wasm") { if a < b { a } else { b } } else { a.min(b) }
}

/// A float as an integer, without the check of `as`, which keeps x86 processors from doing several at once. Values
/// that do not fit and values that are not numbers give the nearest limit or the lower one.
#[inline(always)]
pub fn to_int(v: f32) -> i32 {
    let v = smaller(larger(v, -2_000_000_000.0), 2_000_000_000.0);
    // SAFETY: the value is a number between the limits, because `larger` drops everything that is no number.
    unsafe { v.to_int_unchecked() }
}

/// The same for values that are known to lie between 0 and 1000.
#[inline(always)]
pub fn small_to_int(v: f32) -> i32 {
    let v = smaller(larger(v, 0.0), 1000.0);
    // SAFETY: the value is a small number, because `larger` drops everything that is no number.
    unsafe { v.to_int_unchecked() }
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
