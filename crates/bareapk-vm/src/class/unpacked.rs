//! DEX files that an app has in compressed form. The first start unpacks them into a folder of the profile, and each start
//! maps them, so that their pages belong to the page cache and not to the session.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use bareapk_os::patiently;
use sha2::{Digest, Sha256};

/// What tells one DEX file from another: the archive with its length and date, and the entry with its checksum.
pub(crate) struct Name<'a> {
    pub archive: &'a File,
    pub entry: &'a str,
    pub checksum: u32,
    pub size: u64,
}

impl Name<'_> {
    fn path(&self, folder: &Path) -> io::Result<PathBuf> {
        let facts = self.archive.metadata()?;
        let changed = facts.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let mut hash = Sha256::new();
        hash.update(facts.len().to_le_bytes());
        hash.update(changed.as_nanos().to_le_bytes());
        hash.update(self.checksum.to_le_bytes());
        hash.update(self.size.to_le_bytes());
        hash.update(self.entry.as_bytes());
        let digest: [u8; 32] = hash.finalize().into();
        let name: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
        Ok(folder.join(name).with_extension("dex"))
    }
}

/// Another file with this name says that the DEX file is completely on the disk. A computer that stops too early leaves
/// files without it.
fn mark(path: &Path) -> PathBuf {
    path.with_extension("complete")
}

/// The unpacked file with its path. `fill` writes the contents if they are not there yet.
pub(crate) fn open(
    folder: &Path,
    name: &Name<'_>,
    fill: impl FnOnce(&mut [u8]) -> io::Result<()>,
) -> io::Result<(File, PathBuf)> {
    let (file, path, _) = open_and_finish(folder, name, fill)?;
    Ok((file, path))
}

/// The same with the thread that sees the new file to the disk, if there is one.
fn open_and_finish(
    folder: &Path,
    name: &Name<'_>,
    fill: impl FnOnce(&mut [u8]) -> io::Result<()>,
) -> io::Result<(File, PathBuf, Option<JoinHandle<()>>)> {
    let path = name.path(folder)?;
    let is_there = || path.metadata().is_ok_and(|m| m.len() == name.size);
    let is_complete = || mark(&path).exists() && is_there();
    if is_complete()
        && let Ok(file) = patiently(|| File::open(&path))
    {
        return Ok((file, path, None));
    }
    std::fs::create_dir_all(folder)?;
    let own = path.with_extension(format!("{}.new", bareapk_mem::process_id()));
    write(&own, name.size, fill).inspect_err(|_| _ = std::fs::remove_file(&own))?;
    // Another session can have made and mapped the same file, which some systems then do not replace.
    let named =
        patiently(|| std::fs::rename(&own, &path).or_else(|e| if is_complete() { Ok(()) } else { Err(e) }));
    if named.is_err() || own.exists() {
        let _ = std::fs::remove_file(&own);
        if !is_there() {
            named?;
        }
        return Ok((patiently(|| File::open(&path))?, path, None));
    }
    let file = patiently(|| File::open(&path))?;
    let place = path.clone();
    // To wait for the disk would make the start of the app longer.
    let finish = move || {
        patiently(|| File::options().write(true).open(&path))?.sync_all()?;
        patiently(|| File::create(mark(&path)))
    };
    let work = move || {
        if let Err(e) = finish() {
            eprintln!("the next start unpacks the code of the app again: {e}");
        }
    };
    let thread = std::thread::Builder::new().name("unpacked dex".into()).spawn(work);
    Ok((file, place, thread.ok()))
}

fn write(path: &Path, size: u64, fill: impl FnOnce(&mut [u8]) -> io::Result<()>) -> io::Result<()> {
    let file = File::options().read(true).write(true).create(true).truncate(true).open(path)?;
    file.set_len(size)?;
    // SAFETY: the file has a name of its own, so nobody else changes it.
    let mut memory = unsafe { memmap2::MmapMut::map_mut(&file)? };
    fill(&mut memory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_once() {
        let folder = std::env::temp_dir().join(format!("bareapk-unpacked-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let archive = folder.join("app.apk");
        std::fs::write(&archive, [7; 100]).unwrap();
        let archive = File::open(&archive).unwrap();
        let dex = folder.join("dex");
        let threads = std::cell::RefCell::new(Vec::new());
        let wait = || threads.take().into_iter().for_each(|t: JoinHandle<()>| t.join().unwrap());
        let get = |checksum, value: Option<u8>| {
            let name = Name { archive: &archive, entry: "classes.dex", checksum, size: 5000 };
            let fill = |to: &mut [u8]| match value {
                Some(v) => {
                    to.fill(v);
                    Ok(())
                }
                None => Err(io::Error::other("it is there already")),
            };
            let (file, _, thread) = open_and_finish(&dex, &name, fill)?;
            threads.borrow_mut().extend(thread);
            // SAFETY: the test does not change the file.
            Ok::<_, io::Error>(unsafe { memmap2::Mmap::map(&file)? }.to_vec())
        };
        assert_eq!(get(1, Some(1)).unwrap(), vec![1; 5000]);
        // The mark comes from another thread.
        wait();
        assert_eq!(get(1, None).unwrap(), vec![1; 5000]);
        assert_eq!(get(2, Some(2)).unwrap(), vec![2; 5000], "another file has another name");
        assert!(get(3, None).is_err());
        wait();
        // Without the mark nobody knows if the contents are complete.
        for e in std::fs::read_dir(&dex).unwrap().map(|e| e.unwrap().path()) {
            if e.extension().unwrap() == "complete" {
                std::fs::remove_file(e).unwrap();
            }
        }
        assert_eq!(get(1, Some(9)).unwrap(), vec![9; 5000]);
        // No folder with an open file goes away on Windows.
        wait();
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
