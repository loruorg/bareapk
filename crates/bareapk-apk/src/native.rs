//! Libraries of machine code in an APK.

use crate::Result;
use crate::zip::{Archive, Entry};

/// A `.so` file in `lib/<abi>/`.
#[derive(Clone, Copy, Debug)]
pub struct NativeLibrary<'a> {
    pub name: &'a str,
    pub entry: &'a Entry,
}

/// The parts of `lib/<abi>/<name>`, if the platform would install the file.
fn parts(name: &[u8]) -> Option<(&str, &str)> {
    let name = std::str::from_utf8(name).ok()?;
    let (abi, file) = name.strip_prefix("lib/")?.split_once('/')?;
    let allowed = |c: char| c.is_ascii_alphanumeric() || "!#$%&'()+,-.;=@[]^_`{}~ ".contains(c);
    let good = file.starts_with("lib") && file.ends_with(".so") && file.chars().all(allowed);
    good.then_some((abi, file))
}

/// The libraries for one processor type, in the order of the APK.
pub fn libraries<'a>(archive: &'a Archive, abi: &str) -> Vec<NativeLibrary<'a>> {
    let one = |entry| {
        let (of, name) = parts(archive.name_bytes(entry))?;
        (of == abi).then_some(NativeLibrary { name, entry })
    };
    archive.entries().iter().filter_map(one).collect()
}

/// The processor types for which an APK has libraries.
pub fn abis(archive: &Archive) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (abi, _) in archive.entries().iter().filter_map(|e| parts(archive.name_bytes(e))) {
        if !out.iter().any(|known| known == abi) {
            out.push(abi.to_owned());
        }
    }
    out
}

/// The processor type that an app runs with on a device, best of the device first. One is chosen for all APKs of an app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AbiChoice {
    /// There is no machine code, so everything fits.
    Any,
    Use(String),
    /// None of the types that the app has fits.
    Nothing(Vec<String>),
}

pub fn choose_abi<'a>(archives: impl IntoIterator<Item = &'a Archive>, device: &[&str]) -> AbiChoice {
    let mut has: Vec<String> = Vec::new();
    for abi in archives.into_iter().flat_map(abis) {
        if !has.contains(&abi) {
            has.push(abi);
        }
    }
    if has.is_empty() {
        return AbiChoice::Any;
    }
    match device.iter().find(|abi| has.iter().any(|h| h == *abi)) {
        Some(abi) => AbiChoice::Use((*abi).to_owned()),
        None => AbiChoice::Nothing(has),
    }
}

impl NativeLibrary<'_> {
    /// Whether the library can run from the APK without a copy: stored, and on a page of `page` bytes.
    pub fn is_mappable(&self, archive: &Archive, page: u64) -> Result<bool> {
        archive.is_mappable(self.entry, page)
    }
}
