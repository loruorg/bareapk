//! Guest code on a processor that knows its instructions.
//!
//! The code cannot run in place: `svc` would call the host's kernel, the thread register belongs to the host, macOS and
//! Windows keep `x18` for themselves, and macOS runs only code from memory that it has given for that purpose. So blocks are
//! copied, and only the instructions that touch one of these things change. The memory of the guest stays as it is.
//!
//! The registers of the guest are those of the host, with these exceptions. The stack pointer of the host stays on the
//! host's stack, at a frame with what the code needs, and `x28` has the guest's. `x16` and `x17` are free for one
//! instruction. `x16`, `x17`, `x18` and `x28` of the guest live in the frame.

mod asm;
mod emit;
mod fields;
pub(crate) mod run;
