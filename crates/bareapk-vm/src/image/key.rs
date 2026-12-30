//! What a start image depends on.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::format::Key;
use crate::class::{Class, Field, Method};
use crate::natives::runtime::is_wide;
use crate::registry::Registry;
use crate::vm::Options;

/// The file for a key in a folder of start images. Each version of a program has its own, so they do not disturb each other.
pub(crate) fn image_in(folder: &Path, key: &Key) -> PathBuf {
    let name: String = key[..12].iter().map(|b| format!("{b:02x}")).collect();
    folder.join(name).with_extension("image")
}

/// The file with the machine code that belongs to it.
pub(crate) fn code_in(folder: &Path, key: &Key) -> PathBuf {
    image_in(folder, key).with_extension("code")
}

/// The key for sessions with these options, in this program and with its natives.
///
/// The platform has a list of its files with their digests. The program is named by its length and date, because a digest of
/// it would take longer than a start.
pub(crate) fn of(options: &Options, registry: &Registry, target: &str) -> std::io::Result<Key> {
    let mut hash = Sha256::new();
    let mut add = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    add(env!("CARGO_PKG_VERSION").as_bytes());
    add(std::env::consts::ARCH.as_bytes());
    add(std::env::consts::OS.as_bytes());
    add(target.as_bytes());
    for size in [size_of::<Class>(), size_of::<Method>(), size_of::<Field>()] {
        add(&(size as u64).to_le_bytes());
    }
    add(&registry.digest().to_le_bytes());
    // What all apps on one computer have in common. Natives for it have a mark, so it is in the image.
    let (os, image) = (&options.os, &options.image);
    let user = os.identity();
    for number in [user.uid as u64, user.gid as u64, os.cpu_count() as u64] {
        add(&number.to_le_bytes());
    }
    add(&os.getcwd());
    // Sessions with arm64 and x86-64 code share an image. Natives that name the type have no mark.
    add(if is_wide(os) { b"64" } else { b"32" });
    for (name, value) in os.environment() {
        add(name.as_bytes());
        add(value.as_bytes());
    }
    // The second names the processors, which are properties of the platform.
    for (name, needed) in [("framework/boot.json", true), ("image.json", false), ("files.json", false)] {
        match std::fs::read(image.join(name)) {
            Ok(text) => add(&text),
            Err(e) if needed => return Err(e),
            Err(_) => add(b""),
        }
    }
    let program = std::fs::metadata(std::env::current_exe()?)?;
    add(&program.len().to_le_bytes());
    let changed = program.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    add(&changed.as_nanos().to_le_bytes());
    Ok(hash.finalize().into())
}
