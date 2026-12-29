//! Reader for Android APK files: ZIP, binary XML, resources.arsc, manifest, signatures and split archives.

mod crc;
mod error;
mod file;
mod le;
pub mod manifest;
pub mod res;
pub mod zip;

pub use bytes::Bytes;
pub use crc::{crc32, crc32_more};
pub use error::{Error, Result};
pub use file::map_file;
