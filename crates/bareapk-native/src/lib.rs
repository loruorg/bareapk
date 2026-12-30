//! Loads and runs the native libraries of Android apps: ELF, guest processors, Linux system calls and JNI.

pub mod a64;
pub mod elf;
mod jni;
mod process;
mod signal;
mod syscall;
mod thread;
pub mod user;

pub use jni::Jni;
pub use process::{HostFunction, NativeError, Process, Start, gate};
pub use thread::{Exit, Thread};
