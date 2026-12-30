//! The classes of an app that were linked in an earlier session.
//!
//! The first session with an app writes a [`Plan`]: where its DEX files lie in the memory range, and which classes it used.
//! A maker links those classes with the start image and writes their data to a file. A later session with the same files at
//! the same places maps it. A class of the file is in no loader and has no `Class` object before the app asks for it. Then
//! the session makes the object and connects the class, which takes much less time than to link it.
//!
//! The file has nothing that code of the app has done: no static fields, no resolved entries, no objects.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::*;

use sha2::{Digest, Sha256};

use super::format::{self, Key, Kind};
use super::table::{self, Row};
use crate::class::at::{Many, near, offset_of};
use crate::class::dexfile::DexFile;
use crate::class::loader::Loader;
use crate::class::{Class, mirror};
use crate::mem::space::{FILES_START, Space};
use crate::{Env, Thrown, Vm};

/// What the only section of the file starts with.
#[repr(C)]
pub(super) struct AppRoots {
    /// Places of the classes. The hash is the row in the class table of the file, and its number in the session.
    pub classes: Many<Row>,
    /// The end of the part for files that the maker used.
    pub end: u32,
}

/// The hash of a class in the table of [`AppRoots`].
pub(super) fn row_of(file: u32, def: u32) -> u32 {
    (file << 20 ^ file >> 12 ^ def).wrapping_mul(0x9e37_79b1)
}

/// A DEX file of the app at its place.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct PlannedFile {
    /// Its number in the session.
    pub number: u32,
    /// Where its bytes start in the range.
    pub place: u32,
    pub tables: u32,
    /// The file of the host, and the part of it.
    pub path: PathBuf,
    pub offset: u64,
    pub length: u32,
}

/// What a maker needs to do the work of a session again.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub(crate) struct Plan {
    pub files: Vec<PlannedFile>,
    /// Where the data of the classes goes.
    pub start: u32,
    /// Number of the file, and row in its class table. Files of the platform are possible too.
    pub classes: Vec<(u32, u32)>,
}

const HEAD: &str = "classes of an app, 1";

impl Plan {
    /// Lines of text: the head, the start, the files, and then the classes.
    pub fn write(&self) -> String {
        let mut out = format!("{HEAD}\n{}\n", self.start);
        for f in &self.files {
            let path = f.path.to_string_lossy();
            out += &format!("file {} {} {} {} {} {path}\n", f.number, f.place, f.tables, f.offset, f.length);
        }
        for (file, def) in &self.classes {
            out += &format!("{file} {def}\n");
        }
        out
    }

    /// None if the text is not from [`write`](Self::write).
    pub fn read(text: &str) -> Option<Plan> {
        let mut lines = text.lines();
        if lines.next()? != HEAD {
            return None;
        }
        let mut plan = Plan { start: lines.next()?.parse().ok()?, ..Plan::default() };
        for line in lines {
            if let Some(file) = line.strip_prefix("file ") {
                let mut words = file.splitn(6, ' ');
                let mut next = || words.next();
                plan.files.push(PlannedFile {
                    number: next()?.parse().ok()?,
                    place: next()?.parse().ok()?,
                    tables: next()?.parse().ok()?,
                    offset: next()?.parse().ok()?,
                    length: next()?.parse().ok()?,
                    path: next()?.into(),
                });
            } else {
                let (file, def) = line.split_once(' ')?;
                plan.classes.push((file.parse().ok()?, def.parse().ok()?));
            }
        }
        Some(plan)
    }
}

/// The key for these files at their places in sessions with a start image.
pub(super) fn key_of<'a>(start_image: &Key, files: impl Iterator<Item = &'a DexFile>, start: u32) -> Key {
    let mut hash = Sha256::new();
    hash.update(start_image);
    hash.update(start.to_le_bytes());
    for f in files {
        let place = offset_of(f.dex.data().as_ptr());
        let tables = offset_of(f.tables());
        for number in [f.number(), place, tables, f.dex.data().len() as u32] {
            hash.update(number.to_le_bytes());
        }
        // The checksum and the digest in the head of the file.
        hash.update(f.dex.data().get(8..32).unwrap_or_default());
    }
    hash.finalize().into()
}

pub(super) fn file_in(folder: &Path, key: &Key) -> PathBuf {
    let name: String = key[..12].iter().map(|b| format!("{b:02x}")).collect();
    folder.join(name).with_extension("classes")
}

/// The name under which a maker leaves a file. The next session that starts gives it the name of the old one.
pub(super) fn newer(file: &Path) -> PathBuf {
    file.with_extension("classes.new")
}

/// The classes of the app that a session has linked ahead of time.
pub(crate) struct AppClasses {
    /// None if there is no file yet. Then the session writes a plan.
    rows: Option<&'static [Row]>,
    files: Vec<PlannedFile>,
    /// Where the data of the classes lies or would lie.
    start: u32,
    key: Key,
}

impl Vm {
    /// Looks for a file with the classes of DEX files that an app has just opened. Only the first files count, because they
    /// are those of the app itself. `sources` tells where they lie on the host.
    pub(crate) fn open_app_classes(&self, files: &[&'static DexFile], sources: &[(PathBuf, u64)]) {
        let (Some(folder), Some(start_image)) = (&self.options.app_classes, self.start_image_key()) else {
            return;
        };
        if files.is_empty() || files.len() != sources.len() || self.app_classes.get().is_some() {
            return;
        }
        let space = self.space();
        let start = space.files_end();
        let key = key_of(start_image, files.iter().copied(), start);
        let planned = |(f, (path, offset)): (&&'static DexFile, &(PathBuf, u64))| PlannedFile {
            number: f.number(),
            place: offset_of(f.dex.data().as_ptr()),
            tables: offset_of(f.tables()),
            path: path.clone(),
            offset: *offset,
            length: f.dex.data().len() as u32,
        };
        let planned = files.iter().zip(sources).map(planned).collect();
        let file = file_in(folder, &key);
        // Fails when there is no newer one, or when another session has the old one and the system keeps it then.
        let _ = std::fs::rename(newer(&file), &file);
        let rows = map(space, &file, &key, start);
        let _ = self.app_classes.set(AppClasses { rows, files: planned, start, key });
    }

    /// The place of a class that the file has.
    fn app_class(&self, file: u32, def: u32) -> Option<&'static Class> {
        let rows = self.app_classes.get()?.rows?;
        let class = |id| near::<Class>(rows, id);
        let same = |id| class(id).def_index == def && class(id).file_number() == file;
        table::find(rows, row_of(file, def), same).map(class)
    }

    /// How many classes of the session an earlier one has linked.
    pub fn app_classes_used(&self) -> usize {
        self.classes().iter().rev().filter(|c| c.id >= FILES_START).count()
    }

    /// What [`make_app_classes`](super::app_make::make_app_classes) needs for the classes that this session has used, and the
    /// file for its result. None if nothing is to do: without a start image, when fewer than `least` classes are new, or when
    /// the file has nearly all of them.
    pub fn plan_app_classes(&self, least: usize) -> Option<(String, PathBuf)> {
        let (app, folder) = (self.app_classes.get()?, self.options.app_classes.as_ref()?);
        let first = app.files.first()?.number;
        let last = first + app.files.len() as u32;
        let own = self.classes()[self.ahead_classes.load(Relaxed)..].to_vec();
        let of_app = |c: &&&'static Class| {
            c.dex().is_some() && ((first..last).contains(&c.file_number()) || c.file_number() < first)
        };
        let is_new = |c: &&'static Class| self.app_class(c.file_number(), c.def_index).is_none();
        let used: Vec<&'static Class> = own.iter().filter(of_app).copied().collect();
        let new = used.iter().filter(|c| is_new(c)).count();
        if new < least.max(1) || new * 10 < used.len() {
            return None;
        }
        let mut classes: Vec<(u32, u32)> = used.iter().map(|c| (c.file_number(), c.def_index)).collect();
        // Classes of the present file may be used again another time.
        let there = app.rows.unwrap_or_default().iter().filter(|r| r[1] != 0);
        let there = there.map(|r| near::<Class>(app.rows.unwrap_or_default(), r[1]));
        let known: std::collections::HashSet<(u32, u32)> = classes.iter().copied().collect();
        classes.extend(there.map(|c| (c.file_number(), c.def_index)).filter(|c| !known.contains(c)));
        let plan = Plan { files: app.files.clone(), start: app.start, classes };
        Some((plan.write(), file_in(folder, &app.key)))
    }
}

/// Maps the file at its place. None if there is no good one.
fn map(space: &Space, path: &Path, key: &Key, start: u32) -> Option<&'static [Row]> {
    let image = format::open(path, key).ok()?;
    let classes = image.head.section(Kind::Classes)?;
    if classes.place != start || (classes.length as usize) < size_of::<AppRoots>() {
        return None;
    }
    space.add_sections(&image).ok()?;
    // SAFETY: the section is long enough, and the maker wrote a value of this type at its start.
    let roots: &'static AppRoots = unsafe { &*space.at(classes.place).cast() };
    (space.skip_files_to(roots.end) && space.add_counters(classes.place, classes.length).is_ok())
        .then(|| roots.classes.get())
}

impl Env {
    /// Connects a class that was linked in an earlier session. None if the file has it not, or if it does not fit any more:
    /// then it is linked as usual.
    pub(crate) fn connect_app_class(
        &self,
        loader: &'static Loader,
        file: &'static DexFile,
        def: u32,
    ) -> Option<Result<&'static Class, Thrown>> {
        let vm = self.vm();
        let class = vm.app_class(file.number(), def)?;
        // As when a class is linked, its superclass and interfaces come first. Another class loader can have others.
        for parent in class.parent().into_iter().chain(class.own_interfaces()) {
            match self.load(loader, parent.desc()) {
                Ok(Some(found)) if std::ptr::eq(found, parent) => {}
                Ok(_) => return None,
                Err(thrown) => return Some(Err(thrown)),
            }
        }
        // A second loader with the same file links the class for itself.
        if !class.claim(loader) {
            return None;
        }
        if let Some(parent) = class.parent().filter(|_| !class.is_interface()) {
            for (slot, id) in parent.vtable().iter().enumerate() {
                if class.vtable()[slot] != *id {
                    parent.vtable_method(slot as u32).note_overridden();
                }
            }
        }
        // The words for native code are those of this session.
        for m in class.methods().iter().filter(|m| m.native.load(Relaxed) != 0) {
            let Some(at) = vm.registry().entry_of(m).and_then(|e| vm.space().add_native(e.code())) else {
                return Some(Err(self.throw("java/lang/InternalError", &format!("no code for {m:?}"))));
            };
            m.native.store(at, Release);
        }
        if let Err(thrown) = mirror::create(self, class) {
            return Some(Err(thrown));
        }
        vm.add_class(class);
        Some(Ok(class))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_comes_back_as_written() {
        let file = |number, path: &str| PlannedFile {
            number,
            place: 0x4500_0000 + number,
            tables: 0x4600_0040,
            path: path.into(),
            offset: 1 << 33,
            length: 77,
        };
        let plan = Plan {
            files: vec![file(26, "/a folder/x y.dex"), file(27, "C:\\data\\app.apk")],
            start: 0x4700_0000,
            classes: vec![(26, 0), (27, 65_000), (3, 9)],
        };
        assert_eq!(Plan::read(&plan.write()), Some(plan));
        assert_eq!(Plan::read(""), None);
        assert_eq!(Plan::read("classes of an app, 1\n7\nfile 1 2 x\n"), None);
        assert_eq!(Plan::read("classes of an app, 1\n7\n1\n"), None);
    }
}
