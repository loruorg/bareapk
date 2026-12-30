//! What a start image depends on.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::format::Key;
use crate::class::{Class, Field, Method};
use crate::registry::Registry;

/// The file for a key in a folder of start images. Each version of a program has its own, so they do not disturb each other.
pub(crate) fn file_in(folder: &Path, key: &Key) -> PathBuf {
    let name: String = key[..12].iter().map(|b| format!("{b:02x}")).collect();
    folder.join(name).with_extension("image")
}

/// The key for the platform in `image`, this program and its natives.
///
/// The files of the platform and the program are named by their lengths and dates, because a digest of them would take
/// longer than a start.
pub(crate) fn of(image: &Path, registry: &Registry) -> std::io::Result<Key> {
    let mut hash = Sha256::new();
    let mut add = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    add(env!("CARGO_PKG_VERSION").as_bytes());
    add(std::env::consts::ARCH.as_bytes());
    add(std::env::consts::OS.as_bytes());
    for size in [size_of::<Class>(), size_of::<Method>(), size_of::<Field>()] {
        add(&(size as u64).to_le_bytes());
    }
    add(&registry.digest().to_le_bytes());
    let boot = image.join("framework/boot.json");
    add(&std::fs::read(&boot)?);
    // The second file names the processors, which are properties of the platform.
    for file in [boot, image.join("image.json"), std::env::current_exe()?] {
        let facts = std::fs::metadata(&file)?;
        add(&facts.len().to_le_bytes());
        let changed = facts.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        add(&changed.as_nanos().to_le_bytes());
    }
    Ok(hash.finalize().into())
}
