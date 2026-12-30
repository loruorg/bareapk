//! Guest processors for 32-bit Arm programs: A32 and T32 code with VFPv4 and NEON.
//!
//! There is no second set of engines. Each instruction becomes some instructions of arm64 that do the same, see [`expand`],
//! and those run like the code of arm64 guests.

mod arithmetic;
mod arm;
pub mod expand;
pub mod interp;
mod lanes;
pub mod op;
pub(crate) mod rare;
pub mod region;
mod thumb;
mod vector;
mod words;
