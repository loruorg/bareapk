use bytes::Bytes;

use crate::{Error, Result};

/// Gives the contents of a file without a copy where the system can map files.
#[cfg(not(target_arch = "wasm32"))]
pub fn map_file(path: impl AsRef<std::path::Path>) -> Result<Bytes> {
    let path = path.as_ref();
    let fail = |source| Error::Io { path: path.display().to_string(), source };
    let file = std::fs::File::open(path).map_err(fail)?;
    if file.metadata().map_err(fail)?.len() == 0 {
        return Ok(Bytes::new());
    }
    // SAFETY: the map is read-only. As for every program that maps files, another process that cuts the file while it
    // is mapped makes reads fail; packages are written once and then only replaced as a whole.
    let map = unsafe { memmap2::Mmap::map(&file) }.map_err(fail)?;
    Ok(Bytes::from_owner(map))
}

/// Gives the contents of a file.
#[cfg(target_arch = "wasm32")]
pub fn map_file(path: impl AsRef<std::path::Path>) -> Result<Bytes> {
    let path = path.as_ref();
    let fail = |source| Error::Io { path: path.display().to_string(), source };
    std::fs::read(path).map(Bytes::from).map_err(fail)
}
