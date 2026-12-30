//! Loads and runs the native libraries of Android apps: ELF, guest processors, Linux system calls and JNI.

pub mod a64;
pub mod cpu;
pub mod elf;
mod hostlib;
mod jni;
mod objects;
mod process;
mod signal;
mod syscall;
mod thread;
pub mod user;

pub use hostlib::HostLibrary;
pub use jni::{Java, Jni, Setup};
pub use objects::Objects;
pub use process::{HostFunction, NativeError, Process, Start, gate};
pub use thread::{Exit, Thread};
