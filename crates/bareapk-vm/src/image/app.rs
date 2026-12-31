//! The image of an app: its classes as an earlier session has used them, linked, with their `Class` objects, the strings that
//! their code names, and machine code.
//!
//! A session writes a [`Plan`]: where the DEX files of the app lie in the memory range, and what the app has used. A maker
//! does the same with the start image in a process of its own, without running code of the app, and writes the image. A later
//! session with the same files at the same places maps it. All its parts have fixed places, so machine code can name them.
//!
//! When the class loader of the app defines its first class, the session looks if that loader finds the same classes as the
//! maker did. If so, it gets all of them at once. Else the image is not used, and classes are linked one by one.
//!
//! No class of the image has started. So nothing in it depends on what code of the app has done.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::Ordering::*;

use sha2::{Digest, Sha256};

use super::format::{self, Key, Kind};
use super::pages;
use super::table::{self, Row};
use crate::class::Class;
use crate::class::at::{self, APP_LOADER, At, Many, offset_of};
use crate::class::dexfile::DexFile;
use crate::class::loader::{Loader, hash_of};
use crate::compiled::ahead::{Digest32, Part};
use crate::mem::space::{FILES_START, Source};
use crate::object::Ref;
use crate::{Env, Thrown, Vm};

/// What the section with the members starts with.
#[repr(C)]
pub(super) struct AppRoots {
    /// All classes in the order in which they were linked, and array types among them.
    pub classes: Many<At<Class>>,
    /// The same by the hash of their descriptor.
    pub by_name: Many<Row>,
    /// Strings by their hash.
    pub strings: Many<Row>,
    /// Methods of the start image that a class of the app has another one for.
    pub overridden: Many<u32>,
    /// A bit for the start of each object.
    pub starts: Many<u64>,
    pub objects_end: u32,
    /// The end of the part for files that the maker used.
    pub files_end: u32,
}

/// Bytes for the classes themselves. Their members lie behind.
pub(super) const HEADS: u32 = 16 << 20;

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
    /// Number of the file, and row in its class table.
    pub classes: Vec<(u32, u32)>,
    /// Texts of strings, as modified UTF-8, that sessions have already when the app asks for its first class. They have no
    /// fixed place.
    pub early: Vec<Vec<u8>>,
    /// The methods that are worth machine code, one class or method on each line.
    pub methods: String,
}

const HEAD: &str = "image of an app, 2";
const METHODS: &str = "methods";

impl Plan {
    /// Lines of text: the head, the start, the files, the classes, the strings, and then the methods.
    pub fn write(&self) -> String {
        let mut out = format!("{HEAD}\n{}\n", self.start);
        for f in &self.files {
            let path = f.path.to_string_lossy();
            out += &format!("file {} {} {} {} {} {path}\n", f.number, f.place, f.tables, f.offset, f.length);
        }
        for (file, def) in &self.classes {
            out += &format!("{file} {def}\n");
        }
        for text in &self.early {
            out += "string ";
            text.iter().for_each(|b| out += &format!("{b:02x}"));
            out.push('\n');
        }
        out + METHODS + "\n" + &self.methods
    }

    /// None if the text is not from [`write`](Self::write).
    pub fn read(text: &str) -> Option<Plan> {
        let (facts, methods) = text.split_once(&format!("\n{METHODS}\n"))?;
        let mut lines = facts.lines();
        if lines.next()? != HEAD {
            return None;
        }
        let start = lines.next()?.parse().ok()?;
        let mut plan = Plan { start, methods: methods.into(), ..Plan::default() };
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
            } else if let Some(hex) = line.strip_prefix("string ") {
                let byte = |i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
                plan.early.push((0..hex.len()).step_by(2).map(byte).collect::<Option<_>>()?);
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

/// The file with the machine code that belongs to an image.
pub(super) fn code_of(image: &Path, digest: &[u8; 32]) -> PathBuf {
    let name: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    image.with_extension(format!("{name}.code"))
}

/// What a session knows about the image of its app.
pub(crate) struct AppImage {
    /// None if there is no file yet.
    roots: Option<&'static AppRoots>,
    /// When the file was made. Zero without one.
    date: u64,
    /// There is a file, but it is not good.
    is_damaged: bool,
    files: Vec<PlannedFile>,
    /// Where the data of the classes lies or would lie.
    start: u32,
    key: Key,
    state: Mutex<State>,
}

impl AppImage {
    /// What a list of pages depends on.
    pub(super) fn pages_key(&self) -> pages::App {
        pages::App { key: self.key, image: self.date }
    }
}

#[derive(Default)]
struct State {
    /// The app has asked for its first class.
    is_decided: bool,
    is_used: bool,
    /// The session has made a string of the image itself before, so the image cannot be used.
    has_conflict: bool,
    /// See [`Plan::early`].
    early: Vec<Vec<u8>>,
}

impl Vm {
    /// Looks for the image of an app that has just opened its DEX files. Only the first files count, because they are those of
    /// the app itself. `sources` tells where they lie on the host.
    pub(crate) fn open_app_image(&self, files: &[&'static DexFile], sources: &[(PathBuf, u64)]) {
        let (Some(folder), Some(start_image)) = (&self.options.app_images, self.start_image_key()) else {
            return;
        };
        if files.is_empty() || files.len() != sources.len() || self.app_image.get().is_some() {
            return;
        }
        let start = self.space().files_end();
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
        let roots = self.map_app_image(&file, &key, start);
        let date = roots.and_then(|_| file.metadata().ok()).map_or(0, |file| pages::date(&file));
        let is_damaged = roots.is_none() && file.exists();
        let state = Mutex::default();
        let _ = self.app_image.set(AppImage { roots, date, is_damaged, files: planned, start, key, state });
        self.read_ahead();
    }

    /// Maps an image at its places. None if there is no good one.
    fn map_app_image(&self, path: &Path, key: &Key, start: u32) -> Option<&'static AppRoots> {
        let image = format::open(path, key).ok()?;
        let place = |kind| image.head.section(kind).map(|s| (s.place, s.length));
        let (heads, members) = (place(Kind::Classes)?, place(Kind::Members)?);
        if heads.0 != start || members.0 != start + HEADS || (members.1 as usize) < size_of::<AppRoots>() {
            return None;
        }
        if let Some(code) = image.head.code {
            // The methods of the image have entries into this file.
            let name = Digest32 { digest: code.digest, length: code.length };
            self.map_ahead(Part::App, &code_of(path, &code.digest), key, Some(name)).ok()?;
        }
        let space = self.space();
        space.add_sections(&image).ok()?;
        image.head.sections.iter().for_each(|s| space.note_area(s.place, s.length, Source::AppImage));
        space.hold(image.file);
        // SAFETY: the section is long enough, and the maker wrote a value of this type at its start.
        let roots: &'static AppRoots = unsafe { &*space.at(members.0).cast() };
        let is_whole =
            space.skip_files_to(roots.files_end) && space.add_counters(members.0, members.1).is_ok();
        is_whole.then_some(roots)
    }

    /// True if the app got its classes from its image.
    pub fn has_app_image(&self) -> bool {
        self.app_image.get().is_some_and(|app| app.state.lock().unwrap_or_else(|e| e.into_inner()).is_used)
    }

    /// How many classes of the app came from its image.
    pub fn app_classes_used(&self) -> usize {
        self.classes().iter().rev().filter(|c| c.id >= FILES_START).count()
    }

    /// What [`make_app_image`](super::app_make::make_app_image) needs for the classes that this session has used, and the
    /// file for its result. `methods` names the methods that are worth machine code, in the form of the compiler, and
    /// `has_code` tells if many of them have none in the image. None if nothing is to do: without a start image, or when the
    /// image has the code and all but `least` classes, or nearly all.
    pub fn plan_app_image(
        &self,
        env: &Env,
        least: usize,
        has_code: bool,
        methods: impl FnOnce() -> String,
    ) -> Option<(String, PathBuf)> {
        let (app, folder) = (self.app_image.get()?, self.options.app_images.as_ref()?);
        let (is_used, has_conflict, mut early) = {
            let state = app.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.is_decided {
                return None;
            }
            (state.is_used, state.has_conflict, state.early.clone())
        };
        let (first, last) = (app.files.first()?.number, app.files.last()?.number);
        let all = self.classes()[self.ahead_classes.load(Relaxed)..].to_vec();
        let of_app = |c: &&'static Class| (first..=last).contains(&c.file_number());
        let used: Vec<&'static Class> = all.into_iter().filter(of_app).collect();
        let new = used.iter().filter(|c| c.id < FILES_START).count();
        let has_classes = new >= least.max(1) && new * 10 >= used.len();
        if used.is_empty() || !has_classes && !has_code {
            return None;
        }
        // Threads that run already go on with it, and nobody asks again.
        self.marks_runs.store(false, Relaxed);
        let file = file_in(folder, &app.key);
        if app.roots.is_none() && !app.is_damaged && (file.exists() || newer(&file).exists()) {
            // Another session of the app was faster.
            return None;
        }
        if app.roots.is_some() && !is_used {
            if !has_conflict {
                // The loader of this app finds other classes, and a new image would not change that.
                return None;
            }
            // Sessions differ in what they do first. No string of the last ones gets a fixed place.
            let last = env.blocking(|| std::fs::read_to_string(file.with_extension("plan"))).ok();
            early.extend(last.and_then(|text| Plan::read(&text)).into_iter().flat_map(|plan| plan.early));
            early.sort_unstable();
            early.dedup();
        }
        let plan = Plan {
            files: app.files.clone(),
            start: app.start,
            classes: used.iter().map(|c| (c.file_number(), c.def_index)).collect(),
            early,
            methods: methods(),
        };
        Some((plan.write(), file))
    }
}

impl Env {
    /// Gives a loader all classes of the image of its app when it defines its first class.
    pub(crate) fn take_app_image(&self, loader: &'static Loader, file: &DexFile) -> Result<(), Thrown> {
        let Some(app) = self.vm().app_image.get() else { return Ok(()) };
        if !app.files.iter().any(|f| f.number == file.number()) {
            return Ok(());
        }
        // Nothing in here waits or allocates, so no collection waits for a thread that waits for the lock.
        let mut state = app.state.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::replace(&mut state.is_decided, true) {
            return Ok(());
        }
        state.early = self.own_interned();
        if let Some(roots) = app.roots
            && self.finds_the_same(loader, app, roots)?
        {
            state.is_used = self.take_app_strings(roots.strings.get());
            state.has_conflict = !state.is_used;
            if state.is_used {
                self.vm().marks_runs.store(false, Relaxed);
                self.marks_runs.set(false);
                self.take_classes(loader, roots);
            }
        }
        Ok(())
    }

    /// True if a loader finds each class of an image where the maker has found it: first in the platform, then in the files of
    /// the app.
    fn finds_the_same(
        &self,
        loader: &'static Loader,
        app: &AppImage,
        roots: &AppRoots,
    ) -> Result<bool, Thrown> {
        let known = self.vm().known();
        let object = loader.object(self);
        if loader.is_boot()
            || loader.defines.load(Relaxed)
            || !matches!(
                self.class_of_static(object).desc(),
                b"Ldalvik/system/PathClassLoader;" | b"Ldalvik/system/DexClassLoader;"
            )
        {
            return Ok(false);
        }
        let parent: Ref = self.load_at(object, known.loader_parent, Relaxed);
        let files = self.path_files(object)?;
        if !self.loader_of_object(parent)?.is_boot()
            || !files.iter().map(|f| f.number()).eq(app.files.iter().map(|f| f.number))
        {
            return Ok(false);
        }
        // Shared libraries come before the files of the app. The maker did not see them.
        let shared: Ref = self.load_at(object, known.shared_loaders, Relaxed);
        let mut others = Vec::new();
        if !shared.is_null() {
            for library in self.elements::<Ref>(shared)?.iter() {
                others.extend(self.path_files(library)?);
            }
        }
        // The image has a table of its names, and a library has few classes.
        let rows = roots.by_name.get();
        let is_in_image = |name: &[u8]| {
            table::find(rows, hash_of(name), |id| at::near::<Class>(rows, id).desc() == name).is_some()
        };
        let hides_one = |f: &DexFile| {
            let mut types = (0..f.dex.class_count()).filter_map(|i| f.dex.class_def_type(i).ok());
            types.any(|t| f.dex.type_name(t).is_ok_and(|name| is_in_image(name.as_bytes())))
        };
        Ok(!others.iter().any(|f| hides_one(f)))
    }

    fn take_classes(&self, loader: &'static Loader, roots: &'static AppRoots) {
        let vm = self.vm();
        // Classes name their loader by this number.
        loader.set_id(APP_LOADER);
        vm.space().tables().set_loader(APP_LOADER as usize, loader);
        vm.heap().take_app_part(roots.objects_end, roots.starts.get());
        let object = loader.object(self);
        let field = vm.mirror_fields().class_loader;
        let classes: Vec<&'static Class> = roots.classes.get().iter().filter_map(At::get).collect();
        classes.iter().for_each(|c| self.store_at(c.object(), field, object, Relaxed));
        vm.add_classes(&classes);
        roots.overridden.get().iter().for_each(|id| vm.method_at(*id).note_overridden());
        vm.enter_app_image();
        let _ = loader.ahead.set(roots.by_name.get());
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
            classes: vec![(26, 0), (27, 65_000)],
            early: vec![b"a b".to_vec(), vec![0xc3, 0xa4], Vec::new()],
            methods: "LApp;\n run()V\n".into(),
        };
        assert_eq!(Plan::read(&plan.write()), Some(plan));
        assert_eq!(Plan::read(""), None);
        assert_eq!(Plan::read("image of an app, 2\n7\nfile 1 2 x\nmethods\n"), None);
        assert_eq!(Plan::read("image of an app, 2\n7\n1\nmethods\n"), None);
    }
}
