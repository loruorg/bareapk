//! One source of resources: an APK, a folder or a bare table.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::SystemTime;

use bytes::Bytes;

use super::table::{Table, Usage};
use crate::zip::{Archive, Entry, Method};
use crate::{Error, Result};

const TABLE: &str = "resources.arsc";

/// An APK and its table.
#[derive(Debug)]
struct Opened {
    archive: Archive,
    table: Arc<Table>,
    /// A folder with files that a small platform has beside its APK, so that a slow connection brings each one only when
    /// somebody opens it.
    beside: Option<PathBuf>,
}

/// A file as it was when it was opened.
#[derive(Debug, PartialEq)]
struct Stamp {
    file: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    usage: Usage,
}

#[derive(Debug)]
enum Files {
    Archive(Arc<Opened>),
    Folder(PathBuf),
    None,
}

/// The files and the resource table of an APK. Several asset managers can share one.
#[derive(Debug)]
pub struct ApkAssets {
    files: Files,
    /// The path that the app sees.
    path: Option<String>,
    pub(crate) table: Arc<Table>,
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

fn read_table(table: Option<Bytes>, usage: Usage) -> Result<Table> {
    match table {
        Some(data) if data.is_empty() => Err(Error::malformed("resource table", "it is empty")),
        Some(data) => Table::new(&data, usage),
        None => Ok(Table::default()),
    }
}

impl Opened {
    fn new(archive: Archive, usage: Usage) -> Result<Self> {
        let table = archive.find(TABLE).map(|entry| archive.map(&entry)).transpose()?;
        Ok(Self { table: Arc::new(read_table(table, usage)?), archive, beside: None })
    }
}

impl ApkAssets {
    pub fn from_archive(archive: Archive, path: Option<String>, usage: Usage) -> Result<Self> {
        Ok(Self::of(Arc::new(Opened::new(archive, usage)?), path, usage))
    }

    /// Opens an APK on the host. `path` is what the app sees. All that are open at the same time share the table, because a
    /// process opens the resources of the platform several times.
    pub fn open(file: impl AsRef<Path>, path: Option<String>, usage: Usage) -> Result<Self> {
        static OPEN: Mutex<Vec<(Stamp, Weak<Opened>)>> = Mutex::new(Vec::new());
        let file = file.as_ref();
        let facts = std::fs::metadata(file).ok();
        let stamp = Stamp {
            file: file.to_owned(),
            len: facts.as_ref().map_or(0, std::fs::Metadata::len),
            modified: facts.and_then(|f| f.modified().ok()),
            usage,
        };
        let find = |open: &Vec<(Stamp, Weak<Opened>)>| {
            open.iter().find(|(of, _)| *of == stamp).and_then(|(_, opened)| opened.upgrade())
        };
        if let Some(known) = find(&OPEN.lock().unwrap_or_else(PoisonError::into_inner)) {
            return Ok(Self::of(known, path, usage));
        }
        // The lock is free meanwhile. When two threads open a file at the same time, there are two tables for once.
        let mut opened = Opened::new(Archive::open(file)?, usage)?;
        if usage.system {
            let mut beside = file.as_os_str().to_owned();
            beside.push(".parts");
            opened.beside = Some(PathBuf::from(beside)).filter(|folder| folder.is_dir());
        }
        let opened = Arc::new(opened);
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|(_, opened)| opened.strong_count() > 0);
        open.push((stamp, Arc::downgrade(&opened)));
        Ok(Self::of(opened, path, usage))
    }

    fn of(opened: Arc<Opened>, path: Option<String>, usage: Usage) -> Self {
        let table = opened.table.clone();
        Self { files: Files::Archive(opened), path, table, usage }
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
        Self { files: Files::None, path: None, table: Arc::default(), usage }
    }

    fn new(files: Files, path: Option<String>, table: Option<Bytes>, usage: Usage) -> Result<Self> {
        Ok(Self { files, path, table: Arc::new(read_table(table, usage)?), usage })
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
            Files::Archive(opened) => Some(&opened.archive),
            _ => None,
        }
    }

    /// Opens a file by its full name, such as `assets/a.txt` or `res/layout/main.xml`.
    pub fn open_file(&self, name: &str) -> Result<Asset> {
        match &self.files {
            Files::Archive(opened) => {
                let archive = &opened.archive;
                match (archive.find(name), &opened.beside) {
                    (Some(entry), _) => {
                        Ok(Asset { data: archive.read(&entry)?, mapped_at: stored_at(archive, &entry)? })
                    }
                    // It has no place in the APK.
                    (None, Some(folder)) => Ok(Asset { mapped_at: None, ..open_in(folder, name)? }),
                    (None, None) => Err(Error::not_found("asset", name)),
                }
            }
            Files::Folder(folder) => open_in(folder, name),
            Files::None => Err(Error::not_found("asset", name)),
        }
    }

    /// Files and folders right below a folder. Gives nothing for one that does not exist.
    pub fn list(&self, folder: &str) -> BTreeMap<String, AssetKind> {
        let folder = folder.trim_end_matches('/');
        let mut out = BTreeMap::new();
        match &self.files {
            Files::Archive(opened) => {
                let archive = &opened.archive;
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

/// Opens a file of a folder. No name leads out of it.
fn open_in(folder: &Path, name: &str) -> Result<Asset> {
    let safe = name.split('/').all(|p| !matches!(p, "" | "." | "..") && !p.contains(['\\', ':']));
    let path = folder.join(name);
    if !safe || !path.is_file() {
        return Err(Error::not_found("asset", name));
    }
    Ok(Asset { data: crate::map_file(path)?, mapped_at: Some(0) })
}

fn stored_at(archive: &Archive, entry: &Entry) -> Result<Option<u64>> {
    (entry.method == Method::Stored).then(|| archive.content_at(entry)).transpose()
}

pub(super) type Shared = Arc<ApkAssets>;
