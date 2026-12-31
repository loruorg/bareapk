//! Folders, files and links by their names.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{Error, Result, page};
use crate::abi::GUEST_PAGE;

/// So many links can follow each other.
const MOST_LINKS: usize = 32;
const LONGEST_NAME: usize = 255;
/// A file that grows gets this part of its size as room, so that a long row of writes copies little and wastes little.
const ROOM: usize = 4;

pub type Entries = BTreeMap<Vec<u8>, Arc<Node>>;

/// Nanoseconds since 1970.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Times {
    pub read: u64,
    pub changed: u64,
}

pub enum What {
    Folder(Mutex<Entries>),
    File(RwLock<Bytes>),
    /// Where it leads.
    Link(Vec<u8>),
}

pub struct Node {
    pub number: u64,
    pub what: What,
    times: Mutex<Times>,
}

pub enum Bytes {
    Own(Vec<u8>),
    /// Mapped by somebody, so it stays at its place.
    Fixed(Fixed),
    /// A file of the page, by its name there.
    Page {
        name: String,
        size: u64,
    },
}

/// Bytes at a place that never changes. They begin and end at a page of the guest.
pub struct Fixed {
    at: *mut u8,
    /// What lies between the size and the end of this is zero.
    room: usize,
    size: usize,
}

// SAFETY: the pointer belongs to this value alone. Whoever has the file mapped writes to its bytes as to any shared memory.
unsafe impl Send for Fixed {}
// SAFETY: as above. A change of the size needs the value for itself.
unsafe impl Sync for Fixed {}

impl Fixed {
    fn layout(room: usize) -> Result<Layout> {
        Layout::from_size_align(room, GUEST_PAGE).map_err(|_| Error::NoSpace)
    }

    fn new(bytes: &[u8]) -> Result<Fixed> {
        let room = bytes.len().max(1).next_multiple_of(GUEST_PAGE);
        // SAFETY: the size is not zero.
        let at = unsafe { alloc_zeroed(Self::layout(room)?) };
        if at.is_null() {
            return Err(Error::NoSpace);
        }
        // SAFETY: the new memory has room for all bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len()) };
        Ok(Fixed { at, room, size: bytes.len() })
    }
}

impl Drop for Fixed {
    fn drop(&mut self) {
        if let Ok(layout) = Self::layout(self.room) {
            // SAFETY: `new` made it with the same layout.
            unsafe { dealloc(self.at, layout) };
        }
    }
}

impl Bytes {
    fn len(&self) -> u64 {
        match self {
            Bytes::Own(bytes) => bytes.len() as u64,
            Bytes::Fixed(bytes) => bytes.size as u64,
            Bytes::Page { size, .. } => *size,
        }
    }

    /// New bytes are zero.
    fn resize(&mut self, size: usize) -> Result<()> {
        match self {
            Bytes::Own(bytes) => resize(bytes, size),
            Bytes::Fixed(bytes) if size <= bytes.room => {
                // SAFETY: the old size and the new one are not larger than the room.
                unsafe { bytes.at.add(size).write_bytes(0, bytes.size.saturating_sub(size)) };
                bytes.size = size;
                Ok(())
            }
            // It cannot grow at its place.
            Bytes::Fixed(_) => Err(Error::NoSpace),
            Bytes::Page { .. } => Err(Error::Io),
        }
    }

    /// The range must lie in the size.
    fn put(&mut self, from: &[u8], at: usize) {
        match self {
            Bytes::Own(bytes) => bytes[at..][..from.len()].copy_from_slice(from),
            Bytes::Fixed(bytes) => {
                assert!(at + from.len() <= bytes.size);
                // SAFETY: the range lies in the size, and the caller gives bytes of its own.
                unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), bytes.at.add(at), from.len()) };
            }
            Bytes::Page { .. } => {}
        }
    }
}

/// Every lock here is held for a few steps that cannot panic, so its data is whole.
pub fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_nanos() as u64
}

impl Node {
    fn new(what: What) -> Arc<Node> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let time = now();
        let times = Mutex::new(Times { read: time, changed: time });
        Arc::new(Node { number: LAST.fetch_add(1, Relaxed) + 1, what, times })
    }

    pub fn folder() -> Arc<Node> {
        Node::new(What::Folder(Mutex::default()))
    }

    pub fn file(bytes: Bytes) -> Arc<Node> {
        Node::new(What::File(RwLock::new(bytes)))
    }

    pub fn times(&self) -> Times {
        *lock(&self.times)
    }

    pub fn set_times(&self, change: impl FnOnce(&mut Times)) {
        change(&mut lock(&self.times));
    }

    pub fn entries(&self) -> Result<&Mutex<Entries>> {
        if let What::Folder(entries) = &self.what { Ok(entries) } else { Err(Error::NotFolder) }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.what, What::Folder(_))
    }

    fn bytes(&self) -> Result<&RwLock<Bytes>> {
        match &self.what {
            What::File(bytes) => Ok(bytes),
            What::Folder(_) => Err(Error::IsFolder),
            What::Link(_) => Err(Error::Invalid),
        }
    }

    pub fn size(&self) -> u64 {
        match &self.what {
            What::Folder(_) => 4096,
            What::Link(to) => to.len() as u64,
            What::File(bytes) => bytes.read().unwrap_or_else(PoisonError::into_inner).len(),
        }
    }

    /// Fills the start of `to`, and says how much. 0 at the end of the file.
    pub fn read_at(&self, to: &mut [u8], at: u64) -> Result<usize> {
        let (name, size) = match &*self.bytes()?.read().unwrap_or_else(PoisonError::into_inner) {
            Bytes::Own(bytes) => {
                let from = usize::try_from(at).ok().and_then(|at| bytes.get(at..)).unwrap_or_default();
                let count = from.len().min(to.len());
                to[..count].copy_from_slice(&from[..count]);
                return Ok(count);
            }
            Bytes::Fixed(bytes) => {
                let at = usize::try_from(at).map_or(bytes.size, |at| at.min(bytes.size));
                let count = (bytes.size - at).min(to.len());
                // SAFETY: the range lies in the size, and the caller gives room of its own.
                unsafe { std::ptr::copy_nonoverlapping(bytes.at.add(at), to.as_mut_ptr(), count) };
                return Ok(count);
            }
            Bytes::Page { name, size } => (name.clone(), *size),
        };
        // The page can wait for the network, so nobody waits for the file meanwhile. A page never changes one.
        let count = size.saturating_sub(at).min(to.len() as u64) as usize;
        read_page(&name, &mut to[..count], at).map(|()| count)
    }

    pub fn write_at(&self, from: &[u8], at: u64) -> Result<()> {
        self.change(|bytes| {
            let start = usize::try_from(at).map_err(|_| Error::NoSpace)?;
            let end = start.checked_add(from.len()).ok_or(Error::NoSpace)?;
            if end as u64 > bytes.len() {
                bytes.resize(end)?;
            }
            bytes.put(from, start);
            Ok(())
        })
    }

    /// Writes behind the end, and says where that was.
    pub fn append(&self, from: &[u8]) -> Result<u64> {
        self.change(|bytes| {
            let start = bytes.len() as usize;
            bytes.resize(start.checked_add(from.len()).ok_or(Error::NoSpace)?)?;
            bytes.put(from, start);
            Ok(start as u64)
        })
    }

    pub fn set_size(&self, size: u64) -> Result<()> {
        let size = usize::try_from(size).map_err(|_| Error::NoSpace)?;
        self.change(|bytes| bytes.resize(size))
    }

    /// The address of a part of the file, for a mapping that shares it. It is valid as long as the node. The part can go beyond the
    /// size up to the end of the last page. None for a file of the page that nobody has changed.
    pub fn share(&self, at: u64, len: usize, writes: bool) -> Result<Option<usize>> {
        let mut bytes = self.bytes()?.write().unwrap_or_else(PoisonError::into_inner);
        if matches!(*bytes, Bytes::Page { .. }) {
            if !writes {
                return Ok(None);
            }
            *bytes = own(&bytes)?;
        }
        if let Bytes::Own(own) = &*bytes {
            *bytes = Bytes::Fixed(Fixed::new(own)?);
        }
        let Bytes::Fixed(fixed) = &*bytes else { return Err(Error::Io) };
        let at = usize::try_from(at).map_err(|_| Error::Invalid)?;
        let is_inside = at.checked_add(len).is_some_and(|end| end <= fixed.room);
        if is_inside { Ok(Some(fixed.at.addr() + at)) } else { Err(Error::Invalid) }
    }

    fn change<R>(&self, f: impl FnOnce(&mut Bytes) -> Result<R>) -> Result<R> {
        let mut bytes = self.bytes()?.write().unwrap_or_else(PoisonError::into_inner);
        if matches!(*bytes, Bytes::Page { .. }) {
            *bytes = own(&bytes)?;
        }
        let result = f(&mut bytes)?;
        drop(bytes);
        self.set_times(|times| times.changed = now());
        Ok(result)
    }
}

/// A copy of a file of the page.
fn own(bytes: &Bytes) -> Result<Bytes> {
    let Bytes::Page { name, size } = bytes else { return Err(Error::Io) };
    let mut own = Vec::new();
    resize(&mut own, usize::try_from(*size).map_err(|_| Error::NoSpace)?)?;
    read_page(name, &mut own, 0)?;
    Ok(Bytes::Own(own))
}

fn resize(bytes: &mut Vec<u8>, size: usize) -> Result<()> {
    if size > bytes.capacity() {
        let room = if bytes.is_empty() { 0 } else { size / ROOM };
        let more = size - bytes.len();
        // Without so much room, the size alone can still fit.
        if bytes.try_reserve_exact(more + room).is_err() {
            bytes.try_reserve_exact(more).map_err(|_| Error::NoSpace)?;
        }
    }
    bytes.resize(size, 0);
    if size < bytes.capacity() / 2 {
        bytes.shrink_to_fit();
    }
    Ok(())
}

fn read_page(name: &str, mut to: &mut [u8], mut at: u64) -> Result<()> {
    while !to.is_empty() {
        let count = page::read(name, to, at).filter(|count| *count > 0).ok_or(Error::Io)?;
        to = to.get_mut(count..).ok_or(Error::Io)?;
        at += count as u64;
    }
    Ok(())
}

/// The end of a way through the tree.
pub struct Place {
    /// The folder with the name. None for the folder that the way begins in.
    pub parent: Option<(Arc<Node>, Vec<u8>)>,
    /// None when only the last name is missing.
    pub node: Option<Arc<Node>>,
}

impl Place {
    pub fn existing(self) -> Result<Arc<Node>> {
        self.node.ok_or(Error::Missing)
    }
}

pub struct Tree {
    pub root: Arc<Node>,
    /// Held by whoever changes which names there are.
    names: Mutex<()>,
}

impl Tree {
    /// With the files of the page, and a folder for files that nobody keeps.
    pub fn new() -> Tree {
        let tree = Tree { root: Node::folder(), names: Mutex::new(()) };
        for name in page::names() {
            let Some(size) = page::size(&name) else { continue };
            // A name that is a folder and a file can only be one of them.
            let _ = tree.add_page_file(name, size);
        }
        let _ = tree.make_folder(&tree.root, b"tmp");
        tree
    }

    fn add_page_file(&self, name: String, size: u64) -> Result<()> {
        let parts: Vec<&[u8]> = parts(name.as_bytes()).collect();
        let (last, folders) = parts.split_last().ok_or(Error::Invalid)?;
        let mut folder = self.root.clone();
        for part in folders {
            let next = lock(folder.entries()?).entry(part.to_vec()).or_insert_with(Node::folder).clone();
            folder = next;
        }
        let last = last.to_vec();
        lock(folder.entries()?).insert(last, Node::file(Bytes::Page { name, size }));
        Ok(())
    }

    /// Goes along a path from a folder. The last name can be missing. `follow` is about a link at the end.
    pub fn walk(&self, from: &Arc<Node>, path: &[u8], follow: bool) -> Result<Place> {
        let mut left: Vec<Vec<u8>> = parts(path).map(<[u8]>::to_vec).collect();
        left.reverse();
        let wants_folder = path.ends_with(b"/");
        let mut way: Vec<(Vec<u8>, Arc<Node>)> = vec![(Vec::new(), from.clone())];
        let mut links = 0;
        while let Some(part) = left.pop() {
            let here = way[way.len() - 1].1.clone();
            if part == b".." {
                if way.len() > 1 {
                    way.pop();
                } else if !Arc::ptr_eq(&here, &self.root) {
                    return Err(Error::Outside);
                }
                continue;
            }
            if part.len() > LONGEST_NAME {
                return Err(Error::LongName);
            }
            let next = lock(here.entries()?).get(&part).cloned();
            let is_last = left.is_empty();
            let Some(node) = next else {
                let place = Place { parent: Some((here, part)), node: None };
                return if is_last { Ok(place) } else { Err(Error::Missing) };
            };
            if let What::Link(to) = &node.what
                && (!is_last || follow || wants_folder)
            {
                links += 1;
                if links > MOST_LINKS {
                    return Err(Error::TooManyLinks);
                }
                if to.starts_with(b"/") {
                    way = vec![(Vec::new(), self.root.clone())];
                }
                let more: Vec<Vec<u8>> = parts(to).map(<[u8]>::to_vec).collect();
                left.extend(more.into_iter().rev());
                continue;
            }
            way.push((part, node));
        }
        let (name, node) = way.pop().ok_or(Error::Invalid)?;
        if wants_folder && !node.is_folder() {
            return Err(Error::NotFolder);
        }
        Ok(Place { parent: way.pop().map(|(_, folder)| (folder, name)), node: Some(node) })
    }

    /// The node at a path, or a new file when `new` says that it may be made. With `is_new`, a node that is there is an error.
    pub fn open(
        &self,
        from: &Arc<Node>,
        path: &[u8],
        follow: bool,
        new: bool,
        is_new: bool,
    ) -> Result<Arc<Node>> {
        let _names = new.then(|| lock(&self.names));
        let place = self.walk(from, path, follow && !is_new)?;
        match (place.node, place.parent) {
            (Some(_), _) if new && is_new => Err(Error::Exists),
            (Some(node), _) => Ok(node),
            (None, Some((folder, name))) if new && !path.ends_with(b"/") => {
                let node = Node::file(Bytes::Own(Vec::new()));
                self.insert(&folder, name, node.clone())?;
                Ok(node)
            }
            _ => Err(Error::Missing),
        }
    }

    fn insert(&self, folder: &Node, name: Vec<u8>, node: Arc<Node>) -> Result<()> {
        lock(folder.entries()?).insert(name, node);
        folder.set_times(|times| times.changed = now());
        Ok(())
    }

    fn take(&self, folder: &Node, name: &[u8]) -> Result<()> {
        lock(folder.entries()?).remove(name);
        folder.set_times(|times| times.changed = now());
        Ok(())
    }

    fn make(&self, from: &Arc<Node>, path: &[u8], node: Arc<Node>) -> Result<()> {
        let _names = lock(&self.names);
        let place = self.walk(from, path, false)?;
        match (place.node, place.parent) {
            (None, Some((folder, name))) => self.insert(&folder, name, node),
            _ => Err(Error::Exists),
        }
    }

    pub fn make_folder(&self, from: &Arc<Node>, path: &[u8]) -> Result<()> {
        self.make(from, path, Node::folder())
    }

    pub fn make_link(&self, from: &Arc<Node>, path: &[u8], to: &[u8]) -> Result<()> {
        self.make(from, path, Node::new(What::Link(to.to_vec())))
    }

    /// Takes a name away. Whoever has the file open keeps it.
    pub fn remove(&self, from: &Arc<Node>, path: &[u8], is_folder: bool) -> Result<()> {
        let _names = lock(&self.names);
        let place = self.walk(from, path, false)?;
        let node = place.node.ok_or(Error::Missing)?;
        match (&node.what, is_folder) {
            (What::Folder(entries), true) if !lock(entries).is_empty() => return Err(Error::NotEmpty),
            (What::Folder(_), true) => {}
            (What::Folder(_), false) => return Err(Error::IsFolder),
            (_, true) => return Err(Error::NotFolder),
            (_, false) => {}
        }
        let (folder, name) = place.parent.ok_or(Error::Invalid)?;
        self.take(&folder, &name)
    }

    pub fn rename(&self, from: (&Arc<Node>, &[u8]), to: (&Arc<Node>, &[u8])) -> Result<()> {
        let _names = lock(&self.names);
        let (old, new) = (self.walk(from.0, from.1, false)?, self.walk(to.0, to.1, false)?);
        let node = old.node.ok_or(Error::Missing)?;
        let ((folder, name), (target, new_name)) =
            (old.parent.ok_or(Error::Invalid)?, new.parent.ok_or(Error::Invalid)?);
        if let Some(there) = new.node {
            if Arc::ptr_eq(&there, &node) {
                return Ok(());
            }
            match (node.is_folder(), &there.what) {
                (true, What::Folder(entries)) if !lock(entries).is_empty() => return Err(Error::NotEmpty),
                (true, What::Folder(_)) => {}
                (true, _) => return Err(Error::NotFolder),
                (false, What::Folder(_)) => return Err(Error::IsFolder),
                (false, _) => {}
            }
        }
        if has(&node, &target) {
            return Err(Error::Invalid);
        }
        self.take(&folder, &name)?;
        self.insert(&target, new_name, node)
    }
}

/// True when a folder is another one or lies somewhere in it.
fn has(folder: &Arc<Node>, other: &Arc<Node>) -> bool {
    if Arc::ptr_eq(folder, other) {
        return true;
    }
    let Ok(entries) = folder.entries() else { return false };
    let folders: Vec<Arc<Node>> = lock(entries).values().filter(|node| node.is_folder()).cloned().collect();
    folders.iter().any(|folder| has(folder, other))
}

/// The names in a path.
fn parts(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.split(|byte| *byte == b'/').filter(|part| !part.is_empty() && *part != b".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(tree: &Tree, path: &str) -> Result<Vec<u8>> {
        let node = tree.walk(&tree.root, path.as_bytes(), true)?.existing()?;
        let mut all = vec![0; node.size() as usize + 9];
        let count = node.read_at(&mut all, 0)?;
        all.truncate(count);
        Ok(all)
    }

    fn write(tree: &Tree, path: &str, text: &[u8]) {
        tree.open(&tree.root, path.as_bytes(), true, true, false).unwrap().write_at(text, 0).unwrap();
    }

    fn names(tree: &Tree, path: &str) -> Vec<String> {
        let folder = tree.walk(&tree.root, path.as_bytes(), true).unwrap().existing().unwrap();
        lock(folder.entries().unwrap()).keys().map(|k| String::from_utf8_lossy(k).into()).collect()
    }

    #[test]
    fn files_of_the_page_are_there_and_can_change() {
        let tree = Tree::new();
        assert_eq!(names(&tree, "/"), ["image", "tmp"]);
        assert_eq!(names(&tree, "image"), ["a.dex", "etc", "lost"]);
        assert_eq!(read(&tree, "/image/etc/hosts").unwrap(), b"127.0.0.1 localhost\n");
        let node = tree.walk(&tree.root, b"image/a.dex", true).unwrap().existing().unwrap();
        let mut some = [0; 4];
        assert_eq!((node.size(), node.read_at(&mut some, 8), some), (10, Ok(2), [8, 9, 0, 0]));
        assert_eq!(node.read_at(&mut some, 11), Ok(0));
        // From here on the bytes are its own.
        node.write_at(&[70], 7).unwrap();
        assert_eq!(read(&tree, "image/a.dex").unwrap(), [0, 1, 2, 3, 4, 5, 6, 70, 8, 9]);
        assert_eq!(read(&tree, "image/lost").unwrap_err(), Error::Io);
    }

    #[test]
    fn a_file_grows_shrinks_and_has_holes() {
        let tree = Tree::new();
        write(&tree, "a", b"one");
        let node = tree.walk(&tree.root, b"a", true).unwrap().existing().unwrap();
        node.write_at(b"!", 5).unwrap();
        assert_eq!(read(&tree, "a").unwrap(), b"one\0\0!");
        assert_eq!(node.append(b"two"), Ok(6));
        node.set_size(1).unwrap();
        node.set_size(2).unwrap();
        assert_eq!(read(&tree, "a").unwrap(), b"o\0");
        assert_eq!(node.write_at(b"x", u64::MAX), Err(Error::NoSpace));
        for i in 0..1000u64 {
            node.write_at(&[i as u8; 7], i * 7).unwrap();
        }
        assert_eq!(node.size(), 7000);
    }

    #[test]
    fn a_mapped_file_and_its_mappings_are_the_same_bytes() {
        let tree = Tree::new();
        write(&tree, "a", b"one");
        let node = tree.walk(&tree.root, b"a", true).unwrap().existing().unwrap();
        let at = node.share(0, GUEST_PAGE, true).unwrap().unwrap();
        assert_eq!(node.share(1, 9, false), Ok(Some(at + 1)));
        assert!(at.is_multiple_of(GUEST_PAGE));
        // SAFETY: the node lives, and the page belongs to it.
        unsafe { (at as *mut u8).write(b'O') };
        assert_eq!(read(&tree, "a").unwrap(), b"One");
        node.append(b" two").unwrap();
        // SAFETY: as above.
        assert_eq!(unsafe { std::slice::from_raw_parts(at as *const u8, 8) }, b"One two\0");
        node.set_size(2).unwrap();
        node.set_size(4).unwrap();
        assert_eq!(read(&tree, "a").unwrap(), b"On\0\0");
        assert_eq!(node.set_size(GUEST_PAGE as u64 + 1), Err(Error::NoSpace), "it has its place");
        assert_eq!(node.share(0, GUEST_PAGE + 1, false), Err(Error::Invalid));
        let page = tree.walk(&tree.root, b"image/a.dex", true).unwrap().existing().unwrap();
        assert_eq!(page.share(0, 4, false), Ok(None));
        assert!(page.share(0, 4, true).unwrap().is_some());
        assert_eq!(read(&tree, "image/a.dex").unwrap().len(), 10);
    }

    #[test]
    fn names_come_go_and_move() {
        let tree = Tree::new();
        let root = &tree.root;
        assert_eq!(tree.make_folder(root, b"a/b"), Err(Error::Missing));
        tree.make_folder(root, b"a").unwrap();
        tree.make_folder(root, b"a/b/").unwrap();
        assert_eq!(tree.make_folder(root, b"a"), Err(Error::Exists));
        write(&tree, "a/b/c", b"text");
        assert_eq!(tree.remove(root, b"a/b", true), Err(Error::NotEmpty));
        assert_eq!(tree.remove(root, b"a/b", false), Err(Error::IsFolder));
        assert_eq!(tree.remove(root, b"a/b/c", true), Err(Error::NotFolder));
        assert_eq!(tree.rename((root, b"a"), (root, b"a/b/d")), Err(Error::Invalid));
        tree.rename((root, b"a/b"), (root, b"tmp/x")).unwrap();
        assert_eq!(read(&tree, "tmp/x/c").unwrap(), b"text");
        assert_eq!(read(&tree, "tmp/x/c/").unwrap_err(), Error::NotFolder);
        write(&tree, "tmp/old", b"old");
        tree.rename((root, b"tmp/x/c"), (root, b"tmp/old")).unwrap();
        assert_eq!(
            (names(&tree, "tmp"), read(&tree, "tmp/old").unwrap()),
            (vec!["old".into(), "x".into()], b"text".into())
        );
        // Whoever has it open keeps it.
        let node = tree.walk(root, b"tmp/old", true).unwrap().existing().unwrap();
        tree.remove(root, b"tmp/old", false).unwrap();
        assert_eq!((read(&tree, "tmp/old").unwrap_err(), node.size()), (Error::Missing, 4));
        assert_eq!(tree.open(root, b"tmp/x", true, true, true).err(), Some(Error::Exists));
    }

    #[test]
    fn ways_lead_through_links() {
        let tree = Tree::new();
        let root = &tree.root;
        tree.make_folder(root, b"a").unwrap();
        write(&tree, "a/file", b"1");
        tree.make_link(root, b"a/near", b"file").unwrap();
        tree.make_link(root, b"far", b"/a").unwrap();
        tree.make_link(root, b"round", b"round").unwrap();
        assert_eq!(read(&tree, "far/near").unwrap(), b"1");
        assert_eq!(read(&tree, "far/../a/./near").unwrap(), b"1");
        assert_eq!(read(&tree, "../../a/file").unwrap(), b"1", "the root has no parent");
        assert_eq!(read(&tree, "round").unwrap_err(), Error::TooManyLinks);
        let link = tree.walk(root, b"far", false).unwrap().existing().unwrap();
        assert!(matches!(&link.what, What::Link(to) if to == b"/a"));
        assert!(tree.walk(root, b"far/", false).unwrap().existing().unwrap().is_folder());
        // A write through a link to nothing makes the file that it names.
        tree.make_link(root, b"new", b"a/new").unwrap();
        write(&tree, "new", b"2");
        assert_eq!(read(&tree, "a/new").unwrap(), b"2");
        let folder = tree.walk(root, b"a", true).unwrap().existing().unwrap();
        assert_eq!(tree.walk(&folder, b"../tmp", true).err(), Some(Error::Outside));
        assert_eq!(tree.walk(root, &[b'x'; 256], true).err(), Some(Error::LongName));
    }
}
