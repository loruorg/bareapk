//! The folders of a running Android device, put together from partitions and modules.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;

use crate::fs::{FileSystem, Kind, Node, read_all};
use crate::{Error, Result};

const MOST_LINKS: usize = 40;

type Names = Arc<HashMap<String, u64>>;

/// File systems mounted at absolute paths. Links are followed from one to another.
#[derive(Default)]
pub struct Tree {
    mounts: BTreeMap<String, Arc<dyn FileSystem>>,
    folders: Mutex<HashMap<(String, u64), Names>>,
}

/// A file of a tree.
#[derive(Clone, Debug)]
pub struct Found {
    /// The path after all links.
    pub path: String,
    mount: String,
    node: Node,
}

impl Found {
    pub fn kind(&self) -> Kind {
        self.node.kind
    }

    pub fn len(&self) -> u64 {
        self.node.len
    }

    pub fn is_empty(&self) -> bool {
        self.node.len == 0
    }
}

impl Tree {
    /// Mounts a file system. The first one is `/`.
    pub fn mount(&mut self, path: &str, files: Arc<dyn FileSystem>) {
        self.mounts.insert(path.to_owned(), files);
    }

    pub fn unmount(&mut self, path: &str) {
        self.mounts.remove(path);
        self.folders.lock().unwrap_or_else(PoisonError::into_inner).retain(|(mount, _), _| mount != path);
    }

    fn files(&self, mount: &str) -> Result<&Arc<dyn FileSystem>> {
        self.mounts.get(mount).ok_or_else(|| Error::missing(mount))
    }

    fn names(&self, mount: &str, dir: &Node) -> Result<Names> {
        let key = (mount.to_owned(), dir.id);
        if let Some(names) = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
            return Ok(names.clone());
        }
        let names: Names = Arc::new(self.files(mount)?.list(dir)?.into_iter().collect());
        self.folders.lock().unwrap_or_else(PoisonError::into_inner).insert(key, names.clone());
        Ok(names)
    }

    /// Finds a file and follows links.
    pub fn find(&self, path: &str) -> Result<Found> {
        self.walk(path, true)
    }

    /// Finds a file. When the last part of the path is a link, gives the link itself.
    pub fn find_link(&self, path: &str) -> Result<Found> {
        self.walk(path, false)
    }

    fn walk(&self, path: &str, follow_last: bool) -> Result<Found> {
        let missing = || Error::missing(path);
        let mut left: Vec<String> = split(path);
        // Folders that were entered, each with its node, or without one if only mounts lie below it.
        let mut way: Vec<(String, Option<Found>)> = vec![(String::new(), self.mounted("/")?)];
        let mut links = 0;
        while let Some(part) = left.pop() {
            match part.as_str() {
                "." => continue,
                ".." => {
                    if way.len() > 1 {
                        way.pop();
                    }
                    continue;
                }
                _ => {}
            }
            let (parent_path, parent) = way.last().ok_or_else(missing)?;
            let here = format!("{parent_path}/{part}");
            if let Some(found) = self.mounted(&here)? {
                way.push((here, Some(found)));
                continue;
            }
            let id = match parent {
                Some(dir) if dir.node.kind == Kind::Dir => {
                    self.names(&dir.mount, &dir.node)?.get(&part).map(|id| (dir.mount.clone(), *id))
                }
                _ => None,
            };
            let Some((mount, id)) = id else {
                let below = format!("{here}/");
                if self.mounts.keys().any(|m| m.starts_with(&below)) {
                    way.push((here, None));
                    continue;
                }
                return Err(missing());
            };
            let node = self.files(&mount)?.node(id)?;
            if node.kind == Kind::Symlink && (follow_last || !left.is_empty()) {
                links += 1;
                if links > MOST_LINKS {
                    return Err(Error::malformed("folder tree", format!("{path} has too many links")));
                }
                let target = read_all(&*self.files(&mount)?.open(&node)?)?;
                let target = String::from_utf8_lossy(&target).into_owned();
                if target.starts_with('/') {
                    way.truncate(1);
                }
                left.extend(split(&target));
                continue;
            }
            way.push((here.clone(), Some(Found { path: here, mount, node })));
        }
        way.pop().and_then(|(_, found)| found).ok_or_else(missing)
    }

    fn mounted(&self, path: &str) -> Result<Option<Found>> {
        self.mounts
            .get(path)
            .map(|files| Ok(Found { path: path.to_owned(), mount: path.to_owned(), node: files.root()? }))
            .transpose()
    }

    /// Names in a folder, sorted, with the kind that each one has before links are followed.
    pub fn list(&self, path: &str) -> Result<Vec<(String, Kind)>> {
        let dir = self.find(path)?;
        let files = self.files(&dir.mount)?;
        let mut out = self
            .names(&dir.mount, &dir.node)?
            .iter()
            .map(|(name, id)| Ok((name.clone(), files.node(*id)?.kind)))
            .collect::<Result<Vec<_>>>()?;
        out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    pub fn read(&self, path: &str) -> Result<Bytes> {
        self.read_found(&self.find(path)?)
    }

    pub fn read_found(&self, found: &Found) -> Result<Bytes> {
        if found.node.kind != Kind::File {
            return Err(Error::missing(&found.path));
        }
        read_all(&*self.files(&found.mount)?.open(&found.node)?).map(Bytes::from)
    }

    /// The target of a link, as written in it.
    pub fn read_link(&self, found: &Found) -> Result<String> {
        let target = read_all(&*self.files(&found.mount)?.open(&found.node)?)?;
        Ok(String::from_utf8_lossy(&target).into_owned())
    }

    /// Where a file lies in its partition.
    pub fn position(&self, found: &Found) -> Result<u64> {
        self.files(&found.mount)?.position(&found.node)
    }

    pub fn exists(&self, path: &str) -> Result<bool> {
        match self.find(path) {
            Ok(_) => Ok(true),
            Err(error) if error.is_missing() => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// The parts of a path, last one first.
fn split(path: &str) -> Vec<String> {
    path.split('/').rev().filter(|p| !p.is_empty()).map(str::to_owned).collect()
}
