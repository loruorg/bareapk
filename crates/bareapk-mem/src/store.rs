//! Unpacked files. A compressed part of an app is unpacked once and mapped from then on, so that it does not take memory of
//! the process, and the next start does not have to unpack it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::MappedFile;

/// Smaller parts stay in memory, because each file takes a page at least.
const WORTH: usize = 32 << 10;

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Says where unpacked files go. The first call counts. Without one, everything stays in memory.
pub fn keep_unpacked_files_in(folder: PathBuf) {
    let _ = FOLDER.set(folder);
}

/// Bytes that are in a file or in memory.
#[derive(Debug)]
pub enum Unpacked {
    File(MappedFile),
    Memory(Vec<u8>),
}

impl AsRef<[u8]> for Unpacked {
    fn as_ref(&self) -> &[u8] {
        match self {
            Unpacked::File(file) => file,
            Unpacked::Memory(bytes) => bytes,
        }
    }
}

/// The unpacked form of something. `sum` and `len` are those of the unpacked bytes, and `unpack` makes them.
pub fn unpacked<E>(
    name: &str,
    sum: u32,
    len: usize,
    unpack: impl FnOnce() -> Result<Vec<u8>, E>,
) -> Result<Unpacked, E> {
    in_folder(FOLDER.get().filter(|_| len >= WORTH).map(PathBuf::as_path), name, sum, len, unpack)
}

fn in_folder<E>(
    folder: Option<&Path>,
    name: &str,
    sum: u32,
    len: usize,
    unpack: impl FnOnce() -> Result<Vec<u8>, E>,
) -> Result<Unpacked, E> {
    let Some(folder) = folder else { return unpack().map(Unpacked::Memory) };
    let plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let path = folder.join(format!("{plain}-{sum:08x}-{len}"));
    if let Some(file) = MappedFile::open(&path).ok().filter(|f| f.len() == len) {
        return Ok(Unpacked::File(file));
    }
    let bytes = unpack()?;
    // Another session can do the same at this moment. Only a complete file gets the name.
    let partial = folder.join(format!("{plain}-{sum:08x}-{}.partial", std::process::id()));
    let write = || {
        std::fs::create_dir_all(folder)?;
        std::fs::write(&partial, &bytes)?;
        std::fs::rename(&partial, &path)?;
        MappedFile::open(&path)
    };
    match write() {
        Ok(file) if file.len() == bytes.len() => Ok(Unpacked::File(file)),
        // A disk without room is no reason to stop, because the bytes are here.
        _ => {
            let _ = std::fs::remove_file(&partial);
            Ok(Unpacked::Memory(bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_unpacked_once() {
        let folder = std::env::temp_dir().join(format!("bareapk-store-{}", std::process::id()));
        let bytes: Vec<u8> = (0..100_000u32).map(|i| i as u8).collect();
        let make = || Ok::<_, ()>(bytes.clone());
        let first = in_folder(Some(&folder), "a/b.dex", 7, bytes.len(), make).unwrap();
        assert!(matches!(first, Unpacked::File(_)) && first.as_ref() == bytes);
        let again = in_folder(Some(&folder), "a/b.dex", 7, bytes.len(), || Err(()));
        assert!(again.unwrap().as_ref() == bytes, "the second time comes from the file");
        assert!(in_folder(Some(&folder), "a/b.dex", 8, bytes.len(), || Err(())).is_err());
        // Windows does not delete files that are mapped.
        drop(first);
        std::fs::remove_dir_all(&folder).unwrap();
        // A file is in the place of the folder.
        std::fs::write(&folder, b"x").unwrap();
        let memory = in_folder(Some(&folder), "a", 1, bytes.len(), make).unwrap();
        assert!(matches!(memory, Unpacked::Memory(_)) && memory.as_ref() == bytes);
        std::fs::remove_file(&folder).unwrap();
    }
}
