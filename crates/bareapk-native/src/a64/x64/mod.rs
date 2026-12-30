//! The translator to x86-64.
//!
//! It needs a processor of 2013 or later (AVX2, BMI2, FMA, F16C). On others the interpreter does the work.

mod asm;
mod consts;
mod emit;
mod emit_fp;
mod emit_int;
mod emit_mem;
mod emit_shape;
mod emit_vec;
mod emit_vec_fp;
pub(crate) mod run;

pub use consts::Consts;
pub use emit::{Kind, Place};
