//! Open files and their numbers.

use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

use super::tree::{Node, Tree, What, lock, now};
use super::{Error, Result};

/// The page keeps 0, 1 and 2 for the streams.
const FIRST: u32 = 3;

/// How to open a file.
#[derive(Clone, Copy, Default)]
pub struct Ways {
    pub read: bool,
    pub write: bool,
    pub append: bool,
    pub follow: bool,
    pub create: bool,
    pub is_new: bool,
    pub cut: bool,
    pub is_folder: bool,
}

/// One name in a folder.
pub struct Name {
    pub name: Vec<u8>,
    pub node: Arc<Node>,
}

pub struct Open {
    pub node: Arc<Node>,
    pub ways: RwLock<Ways>,
    offset: Mutex<u64>,
    /// The names of a folder as they were when somebody began to read them. Names that go while they are read must not move the
    /// others.
    names: Mutex<Arc<Vec<Name>>>,
}

pub struct Files {
    pub tree: Tree,
    /// Where a number is free, there is None.
    open: RwLock<Vec<Option<Arc<Open>>>>,
}

/// The files of the program.
pub fn files() -> &'static Files {
    static FILES: LazyLock<Files> = LazyLock::new(Files::new);
    &FILES
}

pub enum From {
    Start,
    Here,
    End,
}

impl Open {
    fn new(node: Arc<Node>, ways: Ways) -> Arc<Open> {
        Arc::new(Open { node, ways: RwLock::new(ways), offset: Mutex::new(0), names: Mutex::default() })
    }

    pub fn ways(&self) -> Ways {
        *self.ways.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn check(&self, is_right: bool) -> Result<()> {
        if is_right { Ok(()) } else { Err(Error::BadFile) }
    }

    pub fn read_at(&self, to: &mut [u8], at: u64) -> Result<usize> {
        self.check(self.ways().read)?;
        self.node.read_at(to, at)
    }

    pub fn write_at(&self, from: &[u8], at: u64) -> Result<()> {
        self.check(self.ways().write)?;
        self.node.write_at(from, at)
    }

    pub fn set_size(&self, size: u64) -> Result<()> {
        self.check(self.ways().write)?;
        self.node.set_size(size)
    }

    /// Reads on from the last place. Two threads that do this with one file get different parts.
    pub fn read(&self, to: &mut [u8]) -> Result<usize> {
        let mut offset = lock(&self.offset);
        let count = self.read_at(to, *offset)?;
        *offset += count as u64;
        Ok(count)
    }

    pub fn write(&self, from: &[u8]) -> Result<()> {
        let mut offset = lock(&self.offset);
        if self.ways().append {
            self.check(self.ways().write)?;
            *offset = self.node.append(from)?;
        } else {
            self.write_at(from, *offset)?;
        }
        *offset += from.len() as u64;
        Ok(())
    }

    pub fn seek(&self, by: i64, from: From) -> Result<u64> {
        if self.node.is_folder() {
            return Err(Error::BadFile);
        }
        let mut offset = lock(&self.offset);
        let start = match from {
            From::Start => 0,
            From::Here => *offset,
            From::End => self.node.size(),
        };
        *offset =
            start.checked_add_signed(by).filter(|at| i64::try_from(*at).is_ok()).ok_or(Error::Invalid)?;
        Ok(*offset)
    }

    /// The names of a folder. `is_start` looks again.
    pub fn names(&self, is_start: bool) -> Result<Arc<Vec<Name>>> {
        let entries = self.node.entries()?;
        let mut names = lock(&self.names);
        if is_start || names.is_empty() {
            let own =
                [b".".as_slice(), b".."].map(|name| Name { name: name.to_vec(), node: self.node.clone() });
            let others = lock(entries)
                .iter()
                .map(|(name, node)| Name { name: name.clone(), node: node.clone() })
                .collect::<Vec<_>>();
            *names = Arc::new(own.into_iter().chain(others).collect());
        }
        Ok(names.clone())
    }
}

impl Files {
    pub fn new() -> Files {
        let tree = Tree::new();
        let ways = Ways { read: true, is_folder: true, ..Ways::default() };
        let root = Open::new(tree.root.clone(), ways);
        Files { tree, open: RwLock::new(vec![Some(root)]) }
    }

    pub fn get(&self, number: u32) -> Result<Arc<Open>> {
        let open = self.open.read().unwrap_or_else(PoisonError::into_inner);
        let place = number.checked_sub(FIRST).ok_or(Error::BadFile)?;
        open.get(place as usize).cloned().flatten().ok_or(Error::BadFile)
    }

    /// The first open folder is the root, and paths begin there.
    pub fn is_start(&self, number: u32) -> bool {
        number == FIRST
    }

    pub fn close(&self, number: u32) -> Result<()> {
        let mut open = self.open.write().unwrap_or_else(PoisonError::into_inner);
        let place = number.checked_sub(FIRST).ok_or(Error::BadFile)?;
        let old = open.get_mut(place as usize).and_then(Option::take).ok_or(Error::BadFile)?;
        // The end of a large file takes a while.
        drop(open);
        drop(old);
        Ok(())
    }

    /// Gives an open file another number, whose file is closed.
    pub fn renumber(&self, from: u32, to: u32) -> Result<()> {
        let mut open = self.open.write().unwrap_or_else(PoisonError::into_inner);
        let place = |number: u32| number.checked_sub(FIRST).map(|place| place as usize).ok_or(Error::BadFile);
        let (from, to) = (place(from)?, place(to)?);
        if open.get(from).is_none_or(Option::is_none) || open.get(to).is_none_or(Option::is_none) {
            return Err(Error::BadFile);
        }
        if from != to {
            open[to] = open[from].take();
        }
        Ok(())
    }

    pub fn open(&self, folder: u32, path: &[u8], ways: Ways) -> Result<u32> {
        let folder = self.get(folder)?;
        let node = self.tree.open(&folder.node, path, ways.follow, ways.create, ways.is_new)?;
        match &node.what {
            What::Folder(_) if ways.write || ways.cut => return Err(Error::IsFolder),
            What::Folder(_) => {}
            // It is open for nobody else.
            What::Link(_) => return Err(Error::TooManyLinks),
            What::File(_) if ways.is_folder => return Err(Error::NotFolder),
            What::File(_) if ways.cut && node.size() > 0 => node.set_size(0)?,
            What::File(_) => {}
        }
        let mut open = self.open.write().unwrap_or_else(PoisonError::into_inner);
        let new = Some(Open::new(node, ways));
        // The first place belongs to the root for ever, also when somebody has closed it.
        let place = open.iter().skip(1).position(Option::is_none).map_or(open.len(), |place| place + 1);
        if place == open.len() {
            open.push(new);
        } else {
            open[place] = new;
        }
        Ok(FIRST + place as u32)
    }

    /// The node at a path, for calls about a name.
    pub fn find(&self, folder: u32, path: &[u8], follow: bool) -> Result<Arc<Node>> {
        self.tree.walk(&self.get(folder)?.node, path, follow)?.existing()
    }
}

/// Changes the times of a node. None leaves one as it is.
pub fn set_times(node: &Node, read: Option<Time>, changed: Option<Time>) {
    let at = |time: Time| match time {
        Time::Now => now(),
        Time::At(time) => time,
    };
    node.set_times(|times| {
        times.read = read.map_or(times.read, at);
        times.changed = changed.map_or(times.changed, at);
    });
}

#[derive(Clone, Copy)]
pub enum Time {
    Now,
    /// Nanoseconds since 1970.
    At(u64),
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u32 = 3;
    const NEW: Ways = Ways {
        read: true,
        write: true,
        append: false,
        follow: true,
        create: true,
        is_new: false,
        cut: false,
        is_folder: false,
    };

    #[test]
    fn a_file_has_a_place_and_rights() {
        let files = Files::new();
        let file = files.get(files.open(ROOT, b"tmp/a", NEW).unwrap()).unwrap();
        file.write(b"one two").unwrap();
        assert_eq!(file.seek(-3, From::End), Ok(4));
        let mut some = [0; 9];
        assert_eq!((file.read(&mut some), &some[..3]), (Ok(3), b"two".as_slice()));
        assert_eq!(file.read(&mut some), Ok(0));
        assert_eq!((file.seek(2, From::Start), file.seek(-9, From::Here)), (Ok(2), Err(Error::Invalid)));
        let more = Ways { append: true, create: false, ..NEW };
        let more = files.get(files.open(ROOT, b"tmp/a", more).unwrap()).unwrap();
        more.write(b"!").unwrap();
        assert_eq!((more.seek(0, From::Here), file.node.size()), (Ok(8), 8));
        let reads = Ways { read: true, ..Ways::default() };
        let reads = files.get(files.open(ROOT, b"tmp/a", reads).unwrap()).unwrap();
        assert_eq!((reads.write(b"x"), reads.set_size(0)), (Err(Error::BadFile), Err(Error::BadFile)));
        files.open(ROOT, b"tmp/a", Ways { cut: true, ..NEW }).unwrap();
        assert_eq!(file.node.size(), 0);
    }

    #[test]
    fn numbers_are_used_again() {
        let files = Files::new();
        let open = |path: &[u8]| files.open(ROOT, path, NEW);
        let [a, b] = [open(b"a").unwrap(), open(b"b").unwrap()];
        assert_eq!((a, b), (4, 5));
        files.close(a).unwrap();
        assert_eq!((files.close(a), files.get(a).err()), (Err(Error::BadFile), Some(Error::BadFile)));
        assert_eq!(open(b"c"), Ok(a));
        files.renumber(a, b).unwrap();
        assert_eq!(
            (files.get(a).is_err(), files.get(b).unwrap().node.number),
            (true, files.find(ROOT, b"c", true).unwrap().number)
        );
        assert!([0, 2, 99].iter().all(|number| files.get(*number).is_err()));
        assert_eq!(files.open(ROOT, b"tmp", NEW), Err(Error::IsFolder));
        assert_eq!(
            files.open(ROOT, b"a", Ways { is_folder: true, ..Ways::default() }),
            Err(Error::NotFolder)
        );
        assert_eq!(files.open(ROOT, b"none", Ways::default()), Err(Error::Missing));
    }

    #[test]
    fn a_folder_can_be_emptied_while_somebody_reads_it() {
        let files = Files::new();
        files.tree.make_folder(&files.tree.root, b"x").unwrap();
        for name in ["x/1", "x/2", "x/3"] {
            files.open(ROOT, name.as_bytes(), NEW).unwrap();
        }
        let folder =
            files.get(files.open(ROOT, b"x", Ways { read: true, ..Ways::default() }).unwrap()).unwrap();
        let texts = |is_start| {
            let names = folder.names(is_start).unwrap();
            names.iter().map(|n| String::from_utf8_lossy(&n.name).into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(texts(true), [".", "..", "1", "2", "3"]);
        files.tree.remove(&files.tree.root, b"x/1", false).unwrap();
        assert_eq!(texts(false), [".", "..", "1", "2", "3"]);
        assert_eq!(texts(true), [".", "..", "2", "3"]);
        assert!(files.get(4).unwrap().names(true).is_err());
    }

    #[test]
    fn times_change_with_a_file_and_by_hand() {
        let files = Files::new();
        let node = files.get(files.open(ROOT, b"a", NEW).unwrap()).unwrap().node.clone();
        set_times(&node, Some(Time::At(7)), Some(Time::At(9)));
        assert_eq!((node.times().read, node.times().changed), (7, 9));
        node.write_at(b"x", 0).unwrap();
        assert!(node.times().changed > 9 && node.times().read == 7);
        set_times(&node, None, Some(Time::At(1)));
        assert_eq!((node.times().read, node.times().changed), (7, 1));
    }
}
