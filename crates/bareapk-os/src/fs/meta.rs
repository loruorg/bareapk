//! What a private folder has beside its files: permission bits that differ from the usual ones, extended attributes, symbolic
//! links, FIFOs and socket names. Host file systems store these differently or not at all, so one file in the folder keeps them.
//!
//! The file is a list of changes. It is written anew when it has grown to more than its contents need.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::ops::Bound;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;

use crate::errno::{Errno, Result};

/// Name of the file in the host folder. Guests do not see it.
pub const FILE: &str = ".bareapk-meta";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A file or folder of the host. Only `mode` is special.
    Host,
    Link(String),
    Fifo,
    Socket,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub mode: u32,
}

/// The extended attributes of a file, by their names.
type Attributes = BTreeMap<String, Vec<u8>>;

/// The most bytes that all attributes of one file may have, as with blocks of 4 KiB on a phone.
const MOST_ATTRIBUTES: usize = 4000;

/// What the file says.
#[derive(Default)]
struct Loaded {
    entries: BTreeMap<String, Entry>,
    attributes: BTreeMap<String, Attributes>,
    distinct: bool,
    lines: usize,
}

struct State {
    entries: BTreeMap<String, Entry>,
    attributes: BTreeMap<String, Attributes>,
    log: File,
    lines: usize,
}

pub struct MetaStore {
    state: Mutex<State>,
    links: AtomicUsize,
    entries: AtomicUsize,
    /// Files that have attributes.
    attributed: AtomicUsize,
    /// Two names in one folder differ only in case.
    distinct: AtomicBool,
}

fn quote(path: &str) -> String {
    path.replace('%', "%25").replace('\n', "%0A").replace('\t', "%09")
}

fn unquote(text: &str) -> String {
    text.replace("%09", "\t").replace("%0A", "\n").replace("%25", "%")
}

fn line(path: &str, e: &Entry) -> String {
    let (letter, target) = match &e.kind {
        Kind::Host => ("m", ""),
        Kind::Link(t) => ("l", t.as_str()),
        Kind::Fifo => ("p", ""),
        Kind::Socket => ("s", ""),
    };
    format!("{letter}\t{:o}\t{}\t{}\n", e.mode, quote(path), quote(target))
}

/// An attribute, or without a value the news that it is gone.
fn attribute_line(path: &str, name: &str, value: Option<&[u8]>) -> String {
    let letter = if value.is_some() { "x" } else { "y" };
    let digits: String = value.unwrap_or_default().iter().map(|b| format!("{b:02x}")).collect();
    format!("{letter}\t0\t{}\t{}\t{digits}\n", quote(path), quote(name))
}

fn from_digits(text: &str) -> Option<Vec<u8>> {
    let pairs = text.as_bytes().chunks(2);
    pairs.map(|p| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok()).collect()
}

fn load(text: &str) -> Loaded {
    let Loaded { mut entries, mut attributes, mut distinct, mut lines } = Loaded::default();
    for l in text.lines() {
        lines += 1;
        let mut parts = l.split('\t');
        let (Some(letter), Some(mode), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let kind = match letter {
            "m" => Kind::Host,
            "l" => Kind::Link(unquote(parts.next().unwrap_or(""))),
            "p" => Kind::Fifo,
            "s" => Kind::Socket,
            "c" => {
                distinct = true;
                continue;
            }
            "x" | "y" => {
                let name = unquote(parts.next().unwrap_or(""));
                let own: &mut Attributes = attributes.entry(unquote(path)).or_default();
                match parts.next().and_then(from_digits).filter(|_| letter == "x") {
                    Some(value) => own.insert(name, value),
                    None => own.remove(&name),
                };
                continue;
            }
            "z" => {
                attributes.remove(&unquote(path));
                continue;
            }
            _ => {
                entries.remove(&unquote(path));
                continue;
            }
        };
        // A damaged last line after a power failure has no valid number.
        if let Ok(mode) = u32::from_str_radix(mode, 8) {
            entries.insert(unquote(path), Entry { kind, mode });
        }
    }
    attributes.retain(|_, own| !own.is_empty());
    Loaded { entries, attributes, distinct, lines }
}

/// If a path is a folder or in it.
fn below(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl MetaStore {
    pub fn open(folder: &Path) -> Result<MetaStore> {
        let path = folder.join(FILE);
        let text = match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let Loaded { entries, attributes, distinct, lines } = load(&text);
        if lines > 200 && lines > (entries.len() + attributes.len()) * 2 {
            let mut new: String = entries.iter().map(|(p, e)| line(p, e)).collect();
            for (path, own) in &attributes {
                new.extend(own.iter().map(|(name, value)| attribute_line(path, name, Some(value))));
            }
            if distinct {
                new.push_str("c\t0\t\t\n");
            }
            let part = folder.join(format!("{FILE}.new"));
            std::fs::write(&part, new)?;
            std::fs::rename(&part, &path)?;
        }
        let log = File::options().append(true).create(true).open(&path)?;
        let links = entries.values().filter(|e| matches!(e.kind, Kind::Link(_))).count();
        Ok(MetaStore {
            links: AtomicUsize::new(links),
            entries: AtomicUsize::new(entries.len()),
            attributed: AtomicUsize::new(attributes.len()),
            distinct: AtomicBool::new(distinct),
            state: Mutex::new(State { entries, attributes, log, lines }),
        })
    }

    pub fn has_links(&self) -> bool {
        self.links.load(Ordering::Acquire) != 0
    }

    pub fn has_distinct(&self) -> bool {
        self.distinct.load(Ordering::Acquire)
    }

    pub fn set_distinct(&self) -> Result<()> {
        if !self.distinct.swap(true, Ordering::AcqRel) {
            self.state.lock().log.write_all(b"c\t0\t\t\n")?;
        }
        Ok(())
    }

    fn count(&self, s: &State) {
        self.entries.store(s.entries.len(), Ordering::Release);
        self.links
            .store(s.entries.values().filter(|e| matches!(e.kind, Kind::Link(_))).count(), Ordering::Release);
    }

    pub fn get(&self, path: &str) -> Option<Entry> {
        if self.entries.load(Ordering::Acquire) == 0 {
            return None;
        }
        self.state.lock().entries.get(path).cloned()
    }

    pub fn set(&self, path: &str, entry: Entry) -> Result<()> {
        let mut s = self.state.lock();
        if s.entries.get(path) == Some(&entry) {
            return Ok(());
        }
        s.log.write_all(line(path, &entry).as_bytes())?;
        s.lines += 1;
        let link = matches!(entry.kind, Kind::Link(_));
        s.entries.insert(path.to_owned(), entry);
        self.entries.store(s.entries.len(), Ordering::Release);
        if link {
            self.count(&s);
        }
        Ok(())
    }

    pub fn attribute(&self, path: &str, name: &str) -> Option<Vec<u8>> {
        if self.attributed.load(Ordering::Acquire) == 0 {
            return None;
        }
        self.state.lock().attributes.get(path)?.get(name).cloned()
    }

    /// The names of all attributes of a file.
    pub fn attributes(&self, path: &str) -> Vec<String> {
        let state = self.state.lock();
        state.attributes.get(path).into_iter().flat_map(|own| own.keys().cloned()).collect()
    }

    /// Sets an attribute, or without a value removes it.
    pub fn set_attribute(&self, path: &str, name: &str, value: Option<&[u8]>) -> Result<()> {
        let mut s = self.state.lock();
        let own = s.attributes.entry(path.to_owned()).or_default();
        let others: usize = own.iter().filter(|(n, _)| *n != name).map(|(n, v)| n.len() + v.len()).sum();
        if value.is_some_and(|v| others + name.len() + v.len() > MOST_ATTRIBUTES) {
            return Err(Errno::ENOSPC);
        }
        match value {
            Some(value) => own.insert(name.to_owned(), value.to_vec()),
            None => own.remove(name),
        };
        if own.is_empty() {
            s.attributes.remove(path);
        }
        s.log.write_all(attribute_line(path, name, value).as_bytes())?;
        s.lines += 1;
        self.attributed.store(s.attributes.len(), Ordering::Release);
        Ok(())
    }

    /// Forgets the attributes of a file that is gone.
    fn drop_attributes(&self, path: &str) -> Result<()> {
        if self.attributed.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        let mut s = self.state.lock();
        if s.attributes.remove(path).is_some() {
            s.log.write_all(format!("z\t0\t{}\t\n", quote(path)).as_bytes())?;
            self.attributed.store(s.attributes.len(), Ordering::Release);
        }
        Ok(())
    }

    /// Moves the attributes of a file, or of a folder and all below it.
    fn move_attributes(&self, from: &str, to: &str) -> Result<()> {
        if self.attributed.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        let mut s = self.state.lock();
        let all = std::mem::take(&mut s.attributes);
        let mut text = String::new();
        for (path, own) in all {
            let moved = below(&path, from).then(|| format!("{to}{}", &path[from.len()..]));
            if moved.is_some() || below(&path, to) {
                text += &format!("z\t0\t{}\t\n", quote(&path));
            }
            match moved {
                Some(new) => {
                    text.extend(own.iter().map(|(name, value)| attribute_line(&new, name, Some(value))));
                    s.attributes.insert(new, own);
                }
                None if below(&path, to) => {}
                None => {
                    s.attributes.insert(path, own);
                }
            }
        }
        s.log.write_all(text.as_bytes())?;
        self.attributed.store(s.attributes.len(), Ordering::Release);
        Ok(())
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        self.drop_attributes(path)?;
        if self.entries.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        let mut s = self.state.lock();
        if s.entries.remove(path).is_some() {
            s.log.write_all(format!("d\t0\t{}\t\n", quote(path)).as_bytes())?;
            self.count(&s);
        }
        Ok(())
    }

    /// Names in a folder that exist only here: links, FIFOs and sockets.
    pub fn children(&self, dir: &str) -> Vec<(String, Entry)> {
        let start = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        let s = self.state.lock();
        s.entries
            .range::<str, _>((Bound::Included(start.as_str()), Bound::Unbounded))
            .take_while(|(p, _)| p.starts_with(&start))
            .filter(|(p, e)| e.kind != Kind::Host && !p[start.len()..].contains('/'))
            .map(|(p, e)| (p[start.len()..].to_owned(), e.clone()))
            .collect()
    }

    /// Moves the entries of a file, or of a folder and all below it.
    pub fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.move_attributes(from, to)?;
        if self.entries.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        let mut s = self.state.lock();
        let gone: Vec<String> = s.entries.keys().filter(|p| below(p, to)).cloned().collect();
        let moved: Vec<String> = s.entries.keys().filter(|p| below(p, from)).cloned().collect();
        if gone.is_empty() && moved.is_empty() {
            return Ok(());
        }
        let mut text = String::new();
        for p in gone {
            s.entries.remove(&p);
            text += &format!("d\t0\t{}\t\n", quote(&p));
        }
        for p in moved {
            let Some(e) = s.entries.remove(&p) else { continue };
            text += &format!("d\t0\t{}\t\n", quote(&p));
            let new = format!("{to}{}", &p[from.len()..]);
            text += &line(&new, &e);
            s.entries.insert(new, e);
        }
        s.log.write_all(text.as_bytes())?;
        self.count(&s);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_come_back_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("bareapk-meta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = Entry { kind: Kind::Link("/data/x%\ty".into()), mode: 0o777 };
        {
            let m = MetaStore::open(&dir).unwrap();
            m.set("a/l", link.clone()).unwrap();
            m.set("a/f", Entry { kind: Kind::Host, mode: 0o640 }).unwrap();
            m.set("ab", Entry { kind: Kind::Fifo, mode: 0o600 }).unwrap();
            m.rename("a", "b/c").unwrap();
            m.remove("ab").unwrap();
            m.set_distinct().unwrap();
            m.set_attribute("d", "user.a", Some(&[0, 255])).unwrap();
            m.set_attribute("d", "user.b", Some(b"")).unwrap();
            m.set_attribute("d", "user.a", None).unwrap();
            m.set_attribute("d", "user.c", Some(b"c")).unwrap();
            m.rename("d", "e").unwrap();
            m.set_attribute("f", "user.a", Some(b"x")).unwrap();
            m.remove("f").unwrap();
            assert_eq!(m.set_attribute("e", "user.d", Some(&[0; 4096])), Err(Errno::ENOSPC));
        }
        let m = MetaStore::open(&dir).unwrap();
        assert_eq!(m.get("b/c/l"), Some(link));
        assert_eq!(m.get("b/c/f").unwrap().mode, 0o640);
        assert_eq!(m.get("ab"), None);
        assert_eq!(m.children("b/c").len(), 1);
        assert!(m.has_links() && m.has_distinct());
        assert_eq!((m.attributes("e"), m.attributes("d").len()), (vec!["user.b".into(), "user.c".into()], 0));
        assert_eq!((m.attribute("e", "user.c"), m.attribute("f", "user.a")), (Some(b"c".to_vec()), None));
        drop(m);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
