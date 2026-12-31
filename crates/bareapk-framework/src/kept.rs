//! The small files of a profile. A service reads its own once and writes it after each change.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Serialize;
use serde::de::DeserializeOwned;

/// The bytes of a file. One that cannot be read has none.
///
/// The caller must not hold a lock that threads of the app wait for, see [`outside`](bareapk_vm::outside).
pub(crate) fn bytes(file: &Path) -> Vec<u8> {
    // The run of the app before this one can be in the same process, and its files on their way to the disk.
    if let Some(text) = bareapk_os::on_its_way(file) {
        return text.to_vec();
    }
    bareapk_vm::outside(|| std::fs::read(file).unwrap_or_default())
}

/// What a file has. One that is missing or damaged has the content of a new device. For locks, the same as for [`bytes`].
pub(crate) fn read<T: Default + DeserializeOwned>(file: &Path) -> T {
    serde_json::from_slice(&bytes(file)).unwrap_or_default()
}

/// Writes a file behind the caller, who can hold locks. A profile that cannot be written loses this only at its next start.
pub(crate) fn write(file: &Path, content: &impl Serialize) {
    if let Ok(text) = serde_json::to_vec(content) {
        bareapk_os::save(file, text);
    }
}

/// What a slot has. The first caller makes it from a file, and reads that before it takes the slot: a thread of the app that
/// waits for a slot holds a collection up.
pub(crate) fn slot<F: Default + DeserializeOwned, T>(
    slot: &OnceLock<T>,
    file: impl FnOnce() -> PathBuf,
    make: impl FnOnce(PathBuf, F) -> T,
) -> &T {
    if let Some(known) = slot.get() {
        return known;
    }
    let file = file();
    let content = read(&file);
    slot.get_or_init(|| make(file, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder for the test with this name.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("bareapk-kept-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_comes_back_after_a_change() {
        let folder = Folder::new("names");
        let file = folder.0.join("names.json");
        assert_eq!(read::<Vec<String>>(&file), Vec::<String>::new());
        for n in 0..9 {
            write(&file, &[format!("name {n}")]);
        }
        assert_eq!(read::<Vec<String>>(&file), ["name 8"]);
        bareapk_os::wait_for_saves(std::time::Duration::from_secs(20));
        assert_eq!(read::<Vec<String>>(&file), ["name 8"]);
        std::fs::write(&file, "[\"cut").unwrap();
        assert_eq!(read::<Vec<String>>(&file), Vec::<String>::new());
    }

    #[test]
    fn a_slot_reads_its_file_once() {
        let folder = Folder::new("number");
        let file = folder.0.join("number.json");
        write(&file, &7);
        let place = OnceLock::new();
        let made = |_, number: i32| number + 1;
        assert_eq!(*slot(&place, || file.clone(), made), 8);
        assert_eq!(*slot(&place, || panic!("it is known"), made), 8);
    }
}
