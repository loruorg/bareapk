//! Unpacked files. A compressed part of an app is unpacked once and mapped from then on, so that it does not take memory of
//! the process, and the next start does not have to unpack it.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::MappedFile;

/// Smaller parts stay in memory, because each file takes a page at least.
const WORTH: usize = 32 << 10;
/// The end of the name of a file that is not on the disk yet.
const PARTIAL: &str = ".partial";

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
    // Another session or thread can do the same at this moment. The second one of a process keeps the bytes in memory.
    let prefix = format!("{plain}-{sum:08x}-");
    let partial = folder.join(format!("{prefix}{}{PARTIAL}", crate::process_id()));
    let write = || {
        std::fs::create_dir_all(folder)?;
        // A session that ended early has left its file. One that still runs loses only the name, and we give that.
        for old in std::fs::read_dir(folder)?.flatten() {
            let name = old.file_name();
            if name.to_str().is_some_and(|n| n.starts_with(&prefix) && n.ends_with(PARTIAL)) {
                let _ = std::fs::remove_file(old.path());
            }
        }
        let mut file = File::create_new(&partial)?;
        file.write_all(&bytes)?;
        Ok::<_, std::io::Error>((MappedFile::open(&partial)?, file))
    };
    match write() {
        Ok((map, file)) if map.len() == bytes.len() => {
            finish(file, partial, path);
            Ok(Unpacked::File(map))
        }
        // A disk without room is no reason to stop, because the bytes are here.
        _ => {
            let _ = std::fs::remove_file(&partial);
            Ok(Unpacked::Memory(bytes))
        }
    }
}

/// Gives a file its name when its contents are on the disk, so that a computer that loses its power never leaves a file with
/// the right name and wrong contents. Pages that wait for the disk also count as memory of the process.
fn finish(file: File, partial: PathBuf, path: PathBuf) {
    let work = move || {
        if file.sync_data().and_then(|()| std::fs::rename(&partial, &path)).is_err() {
            // The next start unpacks it again.
            let _ = std::fs::remove_file(&partial);
        }
    };
    // Without the thread the file never gets its name, which costs only time.
    #[cfg(not(target_family = "wasm"))]
    let _ = crate::spawn("store", 256 << 10, work);
    #[cfg(target_family = "wasm")]
    work();
}

// The files of a program in a browser are made by `bareapk-os`.
#[cfg(all(test, not(target_os = "wasi")))]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_file_is_unpacked_once() {
        let folder = std::env::temp_dir().join(format!("bareapk-store-{}", std::process::id()));
        let bytes: Vec<u8> = (0..100_000u32).map(|i| i as u8).collect();
        let make = || Ok::<_, ()>(bytes.clone());
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a-b-dex-00000007-1.partial"), b"old").unwrap();
        let first = in_folder(Some(&folder), "a/b.dex", 7, bytes.len(), make).unwrap();
        assert!(matches!(first, Unpacked::File(_)) && first.as_ref() == bytes);
        let start = Instant::now();
        while !folder.join(format!("a-b-dex-00000007-{}", bytes.len())).exists() {
            // It gets its name when it is safe on the disk, and a busy one takes long.
            assert!(start.elapsed() < Duration::from_secs(120), "the file has no name");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "the old one is gone");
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
