//! Loads and runs the native libraries of Android apps: ELF, guest processors, Linux system calls and JNI.

// The tests in this crate and those beside it share their random instructions.
#[cfg(test)]
extern crate self as bareapk_native;

mod a32;
pub mod a64;
mod abi;
pub mod cpu;
mod deputy;
pub mod elf;
pub mod engine;
mod fork;
mod front;
mod functions;
mod hostlib;
mod jni;
mod keeper;
mod loan;
mod objects;
mod process;
pub mod program;
mod signal;
mod stop;
mod syscall;
mod thread;
mod x86;

pub use abi::{Abi, Argument, Reader};
pub use bareapk_os::user;
pub use hostlib::HostLibrary;
pub use jni::{Java, Jni, Setup};
pub use loan::Loan;
pub use objects::Objects;
pub use process::{HostFunction, NativeError, Process, Start, gate, missing_features};
pub use thread::{Exit, Thread};
