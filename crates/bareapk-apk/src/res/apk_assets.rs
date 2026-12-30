//! One source of resources: an APK, a folder or a bare table.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;

use super::table::{Table, Usage};
use crate::zip::{Archive, Entry, Method};
use crate::{Error, Result};

const TABLE: &str = "resources.arsc";

#[derive(Debug)]
enum Files {
    Archive(Archive),
    Folder(PathBuf),
    None,
}

/// The files and the resource table of an APK. Several asset managers can share one.
#[derive(Debug)]
pub struct ApkAssets {
    files: Files,
    /// The path that the app sees.
    path: Option<String>,
    pub(crate) table: Table,
    usage: Usage,
}

/// A file of an APK.
#[derive(Clone, Debug)]
pub struct Asset {
    pub data: Bytes,
    /// Position in the APK, for a file that is stored without compression.
    pub mapped_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    File,
    Folder,
}

impl ApkAssets {
    pub fn from_archive(archive: Archive, path: Option<String>, usage: Usage) -> Result<Self> {
        let table = archive.find(TABLE).map(|entry| archive.read(&entry)).transpose()?;
        Self::new(Files::Archive(archive), path, table, usage)
    }

    /// Opens an APK on the host. `path` is what the app sees.
    pub fn open(file: impl AsRef<Path>, path: Option<String>, usage: Usage) -> Result<Self> {
        Self::from_archive(Archive::open(file)?, path, usage)
    }

    /// Uses a folder of the host as if it were an APK.
    pub fn from_folder(folder: &Path, path: Option<String>, usage: Usage) -> Result<Self> {
        let table = folder.join(TABLE);
        let table = if table.exists() { Some(crate::map_file(table)?) } else { None };
        Self::new(Files::Folder(folder.to_owned()), path, table, usage)
    }

    /// Only a table, as `ResourcesProvider.loadFromTable` takes it.
    pub fn from_table(table: Bytes, usage: Usage) -> Result<Self> {
        Self::new(Files::None, None, Some(table), usage)
    }

    pub fn empty(usage: Usage) -> Self {
        Self { files: Files::None, path: None, table: Table::default(), usage }
    }

    fn new(files: Files, path: Option<String>, table: Option<Bytes>, usage: Usage) -> Result<Self> {
        let table = match table {
            Some(data) if data.is_empty() => return Err(Error::malformed("resource table", "it is empty")),
            Some(data) => Table::new(&data, usage)?,
            None => Table::default(),
        };
        Ok(Self { files, path, table, usage })
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn usage(&self) -> Usage {
        self.usage
    }

    pub fn table(&self) -> &Table {
        &self.table
    }

    pub fn archive(&self) -> Option<&Archive> {
        match &self.files {
            Files::Archive(archive) => Some(archive),
            _ => None,
        }
    }

    /// Opens a file by its full name, such as `assets/a.txt` or `res/layout/main.xml`.
    pub fn open_file(&self, name: &str) -> Result<Asset> {
        match &self.files {
            Files::Archive(archive) => {
                let entry = archive.find(name).ok_or_else(|| Error::not_found("asset", name))?;
                Ok(Asset { data: archive.read(&entry)?, mapped_at: stored_at(archive, &entry)? })
            }
            Files::Folder(folder) => {
                let safe = name.split('/').all(|p| !matches!(p, "" | "." | "..") && !p.contains(['\\', ':']));
                let path = folder.join(name);
                if !safe || !path.is_file() {
                    return Err(Error::not_found("asset", name));
                }
                Ok(Asset { data: crate::map_file(path)?, mapped_at: Some(0) })
            }
            Files::None => Err(Error::not_found("asset", name)),
        }
    }

    /// Files and folders right below a folder. Gives nothing for one that does not exist.
    pub fn list(&self, folder: &str) -> BTreeMap<String, AssetKind> {
        let folder = folder.trim_end_matches('/');
        let mut out = BTreeMap::new();
        match &self.files {
            Files::Archive(archive) => {
                let prefix = if folder.is_empty() { String::new() } else { format!("{folder}/") };
                for entry in archive.entries() {
                    let Some(rest) = archive.name_bytes(&entry).strip_prefix(prefix.as_bytes()) else {
                        continue;
                    };
                    let name = rest.split(|b| *b == b'/').next().unwrap_or_default();
                    if name.is_empty() {
                        continue;
                    }
                    let kind = if name.len() == rest.len() { AssetKind::File } else { AssetKind::Folder };
                    out.entry(String::from_utf8_lossy(name).into_owned()).or_insert(kind);
                }
            }
            Files::Folder(root) if !folder.split('/').any(|p| p == "..") => {
                for entry in std::fs::read_dir(root.join(folder)).into_iter().flatten().flatten() {
                    let kind = if entry.path().is_dir() { AssetKind::Folder } else { AssetKind::File };
                    out.insert(entry.file_name().to_string_lossy().into_owned(), kind);
                }
            }
            _ => {}
        }
        out
    }
}

fn stored_at(archive: &Archive, entry: &Entry) -> Result<Option<u64>> {
    (entry.method == Method::Stored).then(|| archive.content_at(entry)).transpose()
}

pub(super) type Shared = Arc<ApkAssets>;
