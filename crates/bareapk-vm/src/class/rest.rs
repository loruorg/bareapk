//! Classes of the platform that a session opens only when somebody asks for them.
//!
//! A platform for a slow connection has the classes that hardly any app uses in the folder `rest`, in DEX files with a number as
//! the name. `rest/index` has a line for each package: its name with slashes, or a dot for none, and the number of the file. A
//! package in several files has a line for each, with the simple name of the first class in it. The names are in the order of
//! their bytes.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bareapk_dex::Dex;

use super::boot::BootFile;
use super::dexfile::DexFile;
use crate::Vm;

pub(crate) struct Rest {
    folder: PathBuf,
    rows: Vec<Row>,
    /// What this session has opened.
    files: Mutex<BTreeMap<u32, &'static DexFile>>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Row {
    package: Box<[u8]>,
    first: Box<[u8]>,
    file: u32,
}

impl Rest {
    /// None if the platform has all its classes in the boot files.
    pub fn of(platform: &Path) -> io::Result<Option<Rest>> {
        let folder = platform.join("rest");
        let text = match std::fs::read_to_string(folder.join("index")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            text => text?,
        };
        let rows = rows_of(&text).ok_or_else(|| io::Error::other("rest/index is not a list of packages"))?;
        Ok(Some(Rest { folder, rows, files: Mutex::default() }))
    }

    /// The file and the row in its class table for a descriptor. This can wait for a server.
    pub fn find(&self, vm: &Vm, descriptor: &[u8]) -> Result<Option<(&'static DexFile, u32)>, String> {
        let Some(number) = file_of(&self.rows, descriptor) else { return Ok(None) };
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let file = match files.get(&number) {
            Some(file) => file,
            None => {
                let name = format!("rest/{number}.dex");
                let file = self.open(vm, number, &name).map_err(|e| format!("cannot open {name}: {e}"))?;
                *files.entry(number).or_insert(file)
            }
        };
        Ok(file.find_class(descriptor).map(|def| (file, def)))
    }

    fn open(&self, vm: &Vm, number: u32, name: &str) -> io::Result<&'static DexFile> {
        let file = File::open(self.folder.join(format!("{number}.dex")))?;
        let len = file.metadata()?.len() as usize;
        let bytes = vm.space().add_file(&file, 0, len)?;
        let dex = Dex::parse(bytes).map_err(io::Error::other)?;
        let file = BootFile { dex, name: name.into(), location: name.into(), parts: None };
        let file = DexFile::of_boot(vm.space(), file).map_err(io::Error::other)?;
        vm.add_dex_file(file).ok_or_else(|| io::Error::other("the session has too many DEX files"))
    }
}

fn rows_of(text: &str) -> Option<Vec<Row>> {
    let row = |line: &str| {
        let mut words = line.split(' ');
        let (package, file) = (words.next()?, words.next()?.parse().ok()?);
        let first = words.next().unwrap_or_default();
        words.next().is_none().then(|| Row {
            package: package.as_bytes().into(),
            first: first.as_bytes().into(),
            file,
        })
    };
    let mut rows: Vec<Row> = text.lines().map(row).collect::<Option<_>>()?;
    rows.sort_unstable();
    Some(rows)
}

/// The file that has a class, if any has it.
fn file_of(rows: &[Row], descriptor: &[u8]) -> Option<u32> {
    let name = descriptor.strip_prefix(b"L")?.strip_suffix(b";")?;
    let (package, class) = match name.iter().rposition(|b| *b == b'/') {
        Some(end) => (&name[..end], &name[end + 1..]),
        None => (&b"."[..], name),
    };
    let after = rows.partition_point(|r| (&*r.package, &*r.first) <= (package, class));
    rows[..after].last().filter(|r| *r.package == *package).map(|r| r.file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_file_of_a_class() {
        let text = ". 9\nandroid/widget 12 AbsListView\nandroid/widget 13 Gallery$Params\nandroid/widget/inline 4\njava/a 1\n";
        let rows = rows_of(text).unwrap();
        let file = |name: &str| file_of(&rows, name.as_bytes());
        assert_eq!([file("Landroid/widget/AbsListView;"), file("Landroid/widget/Gallery;")], [Some(12); 2]);
        assert_eq!([file("Landroid/widget/Gallery$Params;"), file("Landroid/widget/Zoom;")], [Some(13); 2]);
        assert_eq!(
            [file("Landroid/widget/inline/X;"), file("Ljava/a/A;"), file("LTop;")],
            [Some(4), Some(1), Some(9)]
        );
        // In front of the first class of a package, and packages that only begin like one.
        assert_eq!(
            [file("Landroid/widget/A;"), file("Landroid/X;"), file("Ljava/a/b/C;"), file("Lcom/App;")],
            [None; 4]
        );
        assert_eq!([file("I"), file("[Ljava/a/A;"), file("L;")], [None, None, Some(9)]);
    }

    #[test]
    fn a_wrong_line_is_an_error() {
        assert!(rows_of("").unwrap().is_empty());
        for text in ["java/a", "java/a x", "java/a 1 B c", "\n"] {
            assert!(rows_of(text).is_none(), "{text:?}");
        }
    }
}
