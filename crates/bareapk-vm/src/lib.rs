//! Runtime for Android DEX bytecode: heap, class linker, interpreter and threads.
//!
//! [`Vm::start`] makes a runtime from the platform files of an image and a [`Registry`] of native methods. The guard that
//! it returns is the [`Env`] of the main thread, and everything that touches Java objects goes through an `Env`. How to
//! write native methods is in `docs/natives.md`.

// In a browser the range is smaller, see `mem/web`.
#[cfg(not(any(target_pointer_width = "64", target_os = "wasi")))]
compile_error!("the runtime reserves 4 GB of addresses and needs a 64-bit processor");

mod api;
mod array;
mod beginners;
mod class;
pub mod compiled;
mod debug;
mod env;
mod exception;
mod fresh;
mod hash;
mod hostmem;
mod hprof;
pub mod image;
mod interp;
mod jni;
mod kind;
mod known;
mod mem;
mod monitor;
pub mod natives;
mod object;
mod peers;
mod registry;
mod service;
mod sleep;
mod strings;
mod thread;
mod vm;

pub use api::{Args, FieldId, MethodId, Outcome};
pub use array::Elements;
pub use class::synth::{ClassSpec, Dispatch, Invocation};
pub use class::{Class, Field, Method};
pub use env::{Env, RefVec};
pub use exception::Thrown;
pub use image::ready::Ready;
pub use interp::call::NativeLinker;
pub use jni::Locals;
pub use kind::{Kind, This};
pub use mem::collect::GcStats;
pub use mem::handles::{Global, Weak};
pub use mem::range::prepare as prepare_memory;
pub use object::{JavaType, Ref, Value};
pub use peers::{Owned, Peer};
pub use registry::{Arg, ClassNatives, IntoNative, NativeCode, Natives, Needs, Registry, Ret, Show};
pub use service::{Service, ServiceFn};
pub use strings::Text;
pub use thread::{Attached, Frozen, is_running, outside};
pub use vm::{Options, StartError, StartImages, Vm, plain_os};
