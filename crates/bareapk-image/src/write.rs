//! Writes the folder. It appears under its name only when it is complete.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::package::Abi;
use crate::{Error, Result};

/// `image.json`: what the folder holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    /// [`FORMAT`](crate::FORMAT) of the program that wrote it.
    pub version: u32,
    /// [`RULES`](crate::RULES) of the program that wrote it. Zero in a folder from before there were numbers.
    #[serde(default)]
    pub rules: u32,
    pub api: u32,
    /// The version that users see, for example `14`.
    pub release: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub security_patch: String,
    pub abis: Vec<Abi>,
    #[serde(default)]
    pub packages: Vec<Source>,
    /// The files and folders beside `image.json`. A folder without one of them is a part of a copy.
    #[serde(default)]
    pub parts: BTreeSet<String>,
}

/// A package that a folder was made from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub revision: String,
    pub abi: Abi,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
}

/// An entry of `framework/boot.json`. The order in that file is the order of the boot class path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootDex {
    pub file: String,
    /// The path on a device, which programs see in stack traces and class loaders.
    pub jar: String,
}

/// An entry of `framework/libraries.json`: a library that apps name in `uses-library`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    pub name: String,
    pub jar: String,
    /// Empty when the classes are in the boot class path.
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
}

/// An entry of `files.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    pub size: u64,
    pub sha256: String,
}

/// A folder in the making. Dropping it removes what was written.
pub(crate) struct Writer {
    place: PathBuf,
    target: PathBuf,
    pub stamps: BTreeMap<String, Stamp>,
    finished: bool,
}

impl Writer {
    pub fn new(target: &Path) -> Result<Self> {
        let name = target
            .file_name()
            .ok_or_else(|| Error::missing(target.display().to_string()))?
            .to_string_lossy()
            .into_owned();
        let place = target.with_file_name(format!(".{name}.partial-{}", std::process::id()));
        if place.exists() {
            fs::remove_dir_all(&place).map_err(Error::io("remove", &place))?;
        }
        fs::create_dir_all(&place).map_err(Error::io("create", &place))?;
        Ok(Self { place, target: target.to_owned(), stamps: BTreeMap::new(), finished: false })
    }

    pub fn has(&self, name: &str) -> bool {
        self.stamps.contains_key(name)
    }

    pub fn write(&mut self, name: &str, data: &[u8]) -> Result<()> {
        // Names come from the package. One with `..` or `\` could leave the folder.
        let safe =
            name.split('/').all(|part| !part.is_empty() && !matches!(part, "." | "..") && is_portable(part));
        if !safe {
            return Err(Error::malformed("package", format!("the file name {name:?} is not allowed")));
        }
        let path = self.place.join(name);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(Error::io("create", dir))?;
        }
        fs::write(&path, data).map_err(Error::io("write", &path))?;
        self.stamps
            .insert(name.to_owned(), Stamp { size: data.len() as u64, sha256: hex(&Sha256::digest(data)) });
        Ok(())
    }

    /// Gives a second name to a file that was written.
    pub fn alias(&mut self, name: &str, of: &str) -> Result<()> {
        let Some(stamp) = self.stamps.get(of).cloned() else { return Err(Error::missing(of)) };
        let (from, to) = (self.place.join(of), self.place.join(name));
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir).map_err(Error::io("create", dir))?;
        }
        // Some file systems have no hard links.
        if fs::hard_link(&from, &to).is_err() {
            fs::copy(&from, &to).map_err(Error::io("write", &to))?;
        }
        self.stamps.insert(name.to_owned(), stamp);
        Ok(())
    }

    pub fn write_json(&mut self, name: &str, value: &impl Serialize) -> Result<()> {
        self.write(name, &json(value)?)
    }

    /// Writes the description and gives the folder its name. With `replace`, a folder that is there goes away after the
    /// new one is complete.
    pub fn finish(mut self, info: &mut Info, replace: bool) -> Result<(usize, u64)> {
        info.parts = parts(&self.stamps);
        self.write_json("image.json", info)?;
        let list = json(&self.stamps)?;
        fs::write(self.place.join("files.json"), list).map_err(Error::io("write", &self.place))?;
        let old = self.place.with_extension("old");
        if self.target.exists() {
            if !replace {
                let error = std::io::Error::new(std::io::ErrorKind::AlreadyExists, "the folder exists");
                return Err(Error::io("create", &self.target)(error));
            }
            fs::rename(&self.target, &old).map_err(Error::io("replace", &self.target))?;
        }
        if let Err(error) = fs::rename(&self.place, &self.target) {
            if old.exists() {
                fs::rename(&old, &self.target).map_err(Error::io("restore", &self.target))?;
            }
            return Err(Error::io("create", &self.target)(error));
        }
        self.finished = true;
        if old.exists() {
            fs::remove_dir_all(&old).map_err(Error::io("remove", &old))?;
        }
        Ok((self.stamps.len(), self.stamps.values().map(|s| s.size).sum()))
    }

    /// Moves one folder of this writer into a finished image and updates its descriptions.
    pub fn merge(mut self, folder: &str, info: &mut Info, mut stamps: BTreeMap<String, Stamp>) -> Result<()> {
        let to = self.target.join(folder);
        if to.exists() {
            fs::remove_dir_all(&to).map_err(Error::io("remove", &to))?;
        }
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir).map_err(Error::io("create", dir))?;
        }
        fs::rename(self.place.join(folder), &to).map_err(Error::io("create", &to))?;
        stamps.retain(|name, _| !name.starts_with(&format!("{folder}/")));
        stamps.append(&mut self.stamps);
        info.parts = parts(&stamps);
        let info = json(info)?;
        stamps.insert(
            "image.json".into(),
            Stamp { size: info.len() as u64, sha256: hex(&Sha256::digest(&info)) },
        );
        replace_file(&self.target.join("files.json"), &json(&stamps)?)?;
        // Last, because a reader takes the list of processors from this file.
        replace_file(&self.target.join("image.json"), &info)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if !self.finished && self.place.exists() {
            // Nothing can be done about a failure here, and the next build removes the rest.
            let _ = fs::remove_dir_all(&self.place);
        }
    }
}

/// The first name in the path of each file, without the descriptions of the folder itself.
fn parts(stamps: &BTreeMap<String, Stamp>) -> BTreeSet<String> {
    let first = stamps.keys().filter_map(|name| name.split('/').next()).filter(|name| *name != "image.json");
    first.map(str::to_owned).collect()
}

fn replace_file(path: &Path, data: &[u8]) -> Result<()> {
    let new = path.with_extension("new");
    fs::write(&new, data).map_err(Error::io("write", &new))?;
    fs::rename(&new, path).map_err(Error::io("replace", path))
}

fn json(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(value).map_err(|e| Error::malformed("description", e.to_string()))
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let data = fs::read(path).map_err(Error::io("read", path))?;
    serde_json::from_slice(&data)
        .map_err(|e| Error::malformed("description", format!("{}: {e}", path.display())))
}

/// Whether every host can store a file with this name.
fn is_portable(name: &str) -> bool {
    !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Info {
    /// Reads the description of a folder.
    pub fn read(folder: &Path) -> Result<Self> {
        let info: Self = read_json(&folder.join("image.json"))?;
        if info.version > crate::FORMAT {
            return Err(Error::unsupported(
                "image folder",
                format!(
                    "{} has format {}. This program reads {}",
                    folder.display(),
                    info.version,
                    crate::FORMAT
                ),
            ));
        }
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_knows_its_parts() {
        let stamp = || Stamp { size: 0, sha256: String::new() };
        let names =
            ["framework/boot.json", "framework/core.dex", "framework-res.apk", "etc/a/b.xml", "image.json"];
        let stamps = names.into_iter().map(|name| (name.to_owned(), stamp())).collect();
        assert_eq!(parts(&stamps).into_iter().collect::<Vec<_>>(), ["etc", "framework", "framework-res.apk"]);
    }

    #[test]
    fn an_old_folder_has_the_rules_zero() {
        let info: Info =
            serde_json::from_str(r#"{"version":1,"api":34,"release":"14","abis":["arm64-v8a"]}"#).unwrap();
        assert_eq!((info.rules, info.parts.len()), (0, 0));
    }
}
