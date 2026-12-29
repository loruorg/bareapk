//! What a private folder has beside its files: permission bits that differ from the usual ones, symbolic links, FIFOs and
//! socket names. Host file systems store these differently or not at all, so one file in the folder keeps them.
//!
//! The file is a list of changes. It is written anew when it has grown to more than its contents need.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::ops::Bound;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;

use crate::errno::Result;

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

struct State {
    entries: BTreeMap<String, Entry>,
    log: File,
    lines: usize,
}

pub struct MetaStore {
    state: Mutex<State>,
    links: AtomicUsize,
    entries: AtomicUsize,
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

fn load(text: &str) -> (BTreeMap<String, Entry>, bool, usize) {
    let (mut entries, mut distinct, mut lines) = (BTreeMap::new(), false, 0);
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
    (entries, distinct, lines)
}

impl MetaStore {
    pub fn open(folder: &Path) -> Result<MetaStore> {
        let path = folder.join(FILE);
        let text = match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let (entries, distinct, lines) = load(&text);
        if lines > 200 && lines > entries.len() * 2 {
            let mut new: String = entries.iter().map(|(p, e)| line(p, e)).collect();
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
            distinct: AtomicBool::new(distinct),
            state: Mutex::new(State { entries, log, lines }),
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

    pub fn remove(&self, path: &str) -> Result<()> {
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
        if self.entries.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        let mut s = self.state.lock();
        let below =
            |p: &str, dir: &str| p.strip_prefix(dir).is_some_and(|r| r.is_empty() || r.starts_with('/'));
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
        }
        let m = MetaStore::open(&dir).unwrap();
        assert_eq!(m.get("b/c/l"), Some(link));
        assert_eq!(m.get("b/c/f").unwrap().mode, 0o640);
        assert_eq!(m.get("ab"), None);
        assert_eq!(m.children("b/c").len(), 1);
        assert!(m.has_links() && m.has_distinct());
        drop(m);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
