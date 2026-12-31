//! The classes that the demo does not need, in many small DEX files. The engine gets one when an app asks for a class in it.
//!
//! `rest/index` has a line for each package, sorted: the package with slashes, or `.` for classes without one, and the number of
//! its file, `rest/12.dex`. A package that is larger than one file has several lines, each with the simple name of its first
//! class behind the number. The classes of a package are sorted by that name.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use super::code::Classes;
use super::{Result, folder};
use crate::java_fixtures::Tools;

/// Bytes of the DEX files of single classes that go into one file. Together they need about half of that.
const MOST: u64 = 2 << 20;
/// So many files are made at the same time. Each needs a Java machine.
const JOBS: usize = 6;

/// A file, with its classes, and the index.
#[derive(Default)]
struct Plan<'a> {
    files: Vec<Vec<&'a str>>,
    index: String,
}

/// Shares classes out. Each comes with its size.
fn plan<'a>(classes: impl Iterator<Item = (&'a str, u64)>) -> Plan<'a> {
    let mut packages: BTreeMap<&str, Vec<(&str, &str, u64)>> = BTreeMap::new();
    for (class, size) in classes {
        let (package, name) = class.rsplit_once('/').unwrap_or((".", class));
        packages.entry(package).or_default().push((name, class, size));
    }
    let (mut out, mut used) = (Plan::default(), MOST);
    for (package, mut classes) in packages {
        classes.sort_unstable();
        let all: u64 = classes.iter().map(|(_, _, size)| size).sum();
        // A package stays together when it fits into a file.
        let is_split = all > MOST;
        if used + all > MOST {
            used = MOST;
        }
        let mut is_first = true;
        for (name, class, size) in classes {
            let is_new = used + size > MOST;
            if is_new {
                out.files.push(Vec::new());
                used = 0;
            }
            used += size;
            let number = out.files.len() - 1;
            if is_first || is_new {
                let start = if is_split { format!(" {name}") } else { String::new() };
                out.index += &format!("{package} {number}{start}\n");
            }
            is_first = false;
            out.files[number].push(class);
        }
    }
    out
}

/// Writes the files and their index into a folder. Gives the number of files.
pub fn make(
    tools: &Tools,
    classes: &Classes,
    chosen: &BTreeSet<String>,
    work: &Path,
    to: &Path,
) -> Result<usize> {
    let plan = plan(classes.others(chosen));
    folder::write(&to.join("index"), plan.index.as_bytes())?;
    let next = AtomicUsize::new(0);
    let one = |number: usize, names: &[&str]| -> Result<()> {
        let place = work.join(format!("rest-{number}"));
        let made = classes.merge(tools, work, &place, names.iter().copied())?;
        let [file] = &made[..] else {
            return Err(format!("{} classes do not fit into one file", names.len()).into());
        };
        std::fs::copy(file, to.join(format!("{number}.dex")))?;
        std::fs::remove_dir_all(place)?;
        Ok(())
    };
    let run = || -> Result<()> {
        loop {
            let number = next.fetch_add(1, Relaxed);
            let Some(names) = plan.files.get(number) else { return Ok(()) };
            one(number, names)?;
        }
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..JOBS).map(|_| scope.spawn(run)).collect();
        let done = threads.into_iter().map(|thread| thread.join().map_err(|_| "a thread has failed")?);
        done.collect::<Result<()>>()
    })?;
    Ok(plan.files.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file for a class, as the engine looks it up.
    fn find(index: &str, class: &str) -> Option<usize> {
        let (package, name) = class.rsplit_once('/').unwrap_or((".", class));
        let lines = index.lines().map(|line| line.split(' ').collect::<Vec<_>>());
        let own = lines.filter(|words| words[0] == package);
        own.take_while(|words| words.get(2).is_none_or(|first| *first <= name)).last()?[1].parse().ok()
    }

    #[test]
    fn the_index_leads_to_every_class() {
        let half = MOST / 2;
        let all = [
            ("Alone", 10),
            ("a/Small", 10),
            ("a/b/Large", half),
            ("a/b/Large$1", half),
            ("a/b/Other", half),
            ("a/b/Zoo", 10),
            ("a/bc/Next", 10),
            ("z/Last", MOST + 1),
        ];
        let plan = plan(all.into_iter());
        assert_eq!(plan.index, ". 0\na 0\na/b 1 Large\na/b 2 Other\na/bc 2\nz 3 Last\n");
        for (class, _) in all {
            let number = find(&plan.index, class).unwrap();
            assert!(plan.files[number].contains(&class), "{class} is not in {number}");
        }
        assert_eq!(find(&plan.index, "a/b/Aaa"), None, "it would be in front of the first one");
        assert_eq!(find(&plan.index, "b/Small"), None);
        assert_eq!(plan.files.iter().map(Vec::len).sum::<usize>(), all.len());
    }
}
