//! Reads Android DEX files, versions 035 to 041, in place and without trust in their contents.
//!
//! [`Dex`] is a view of bytes that somebody else owns. Opening one checks the header and the bounds of the index
//! tables and nothing else, so it costs the same for each size of file. All other parts are read when they are asked
//! for, and each one can answer with an [`Error`].
//!
//! ```no_run
//! let data = std::fs::read("classes.dex")?;
//! let dex = bareapk_dex::Dex::parse(&data)?;
//! for class in dex.class_defs() {
//!     println!("{}", dex.type_name(class.class)?);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]

mod annotation;
mod class;
mod code;
mod debug;
mod disasm;
mod error;
mod file;
mod insn;
mod liveness;
pub mod mutf8;
mod opcode;
pub mod parts;
mod reader;
mod value;
mod verify;

pub use annotation::{Annotation, AnnotationDirectory, AnnotationSet, Visibility};
pub use class::{ClassData, ClassDef, FieldDef, MethodDef, access};
pub use code::{Catch, Code, Try};
pub use debug::{DebugInfo, LocalVariable, Position};
pub use disasm::disassemble;
pub use error::{Error, Result};
pub use file::{Dex, FieldId, MethodHandleItem, MethodId, NO_INDEX, ProtoId, TypeList};
pub use insn::{Insn, Payload};
pub use liveness::Live;
pub use mutf8::DexStr;
pub use opcode::{Format, IndexKind, Opcode};
pub use reader::Reader;
pub use value::{EncodedAnnotation, EncodedArray, Value};
