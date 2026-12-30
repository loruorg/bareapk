use bytes::Bytes;

use crate::{Error, Result};

/// Gives the contents of a file, without a copy where the system can map files.
pub fn map_file(path: impl AsRef<std::path::Path>) -> Result<Bytes> {
    let path = path.as_ref();
    let file = bareapk_mem::MappedFile::open(path);
    file.map(Bytes::from_owner).map_err(|source| Error::Io { path: path.display().to_string(), source })
}
