//! Makes the image of an app, see [`app`](super::app).

use std::collections::HashSet;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use bareapk_os::patiently;

use super::app::{AppRoots, HEADS, Plan, PlannedFile, code_of, file_in, key_of, newer};
use super::format::{self, Code, Key, Kind};
use super::make::{MakeError, remove_old};
use super::table;
use crate::class::at::{APP_LOADER, At, Many};
use crate::class::dexfile::DexFile;
use crate::class::loader::{BootPath, Loader, hash_of};
use crate::class::{Class, Method};
use crate::compiled::ahead::{Digest32, Part};
use crate::mem::check::references;
use crate::mem::mark::object_size;
use crate::mem::space::{APP_OBJECTS, Fixed};
use crate::object::Ref;
use crate::registry::Registry;
use crate::vm::{Options, StartError};
use crate::{Env, Vm};

/// The methods and fields of one app are never longer.
const MEMBERS: u32 = 96 << 20;

/// Makes machine code for methods of an app and of the platform, and maps nothing: it gets the runtime with the classes of the
/// app, the `java.lang.ClassLoader` that finds them, the list of the methods, the path of the file and the key for it. None
/// if there is no compiler for this processor.
pub type MakeCode<'a> = &'a dyn Fn(&Env, Ref, &str, &Path, &Key) -> Result<Option<Digest32>, String>;

/// What an image has.
#[derive(Clone, Copy, Debug, Default)]
pub struct Made {
    pub classes: usize,
    pub strings: usize,
    /// Bytes of the image without machine code.
    pub bytes: usize,
}

fn wrong(text: impl Into<String>) -> MakeError {
    MakeError::App(text.into())
}

/// Does the work of a [plan](Vm::plan_app_image) and writes the image to the file that the plan is for. The options are those of
/// the sessions, with a start image.
pub fn make_app_image(
    options: &Options,
    natives: Registry,
    plan: &str,
    to: &Path,
    code: Option<MakeCode<'_>>,
) -> Result<Made, MakeError> {
    let failed = |e: std::io::Error| MakeError::Start(StartError::Memory(e));
    let plan = Plan::read(plan).ok_or_else(|| wrong("this is no plan"))?;
    let mut started = HashSet::new();
    let env = Vm::start_with(options.clone(), natives.into(), None, |vm| {
        started = vm.classes().iter().filter(|c| c.is_initialized()).map(|c| c.id).collect();
    })?;
    let vm: &Arc<Vm> = env.vm();
    let start_image = *vm.start_image_key().ok_or_else(|| wrong("there is no start image"))?;
    let space = vm.space();
    let files = open_files(vm, &plan.files)?;
    // A plan of another program, or for files that have changed since then, leads to another name.
    let key = key_of(&start_image, files.iter().copied(), plan.start);
    let folder = to.parent().filter(|folder| file_in(folder, &key) == to);
    let folder = folder.ok_or_else(|| wrong("the plan is for other files"))?;
    std::fs::create_dir_all(folder).map_err(|e| MakeError::Write(e.into()))?;
    let (heads, members) = (plan.start, plan.start + HEADS);
    let fixed = Fixed { classes: heads, objects: vm.heap().ahead_end, started };
    let _ = space.fixed.set(fixed);
    // These get no fixed place, because sessions have them already.
    for text in &plan.early {
        env.intern_literal(text).map_err(|t| wrong(env.describe(env.catch(t))))?;
    }
    space.put_classes_at(heads, HEADS, MEMBERS).map_err(failed)?;
    vm.heap().fill_app_part().map_err(failed)?;
    let roots = space.alloc_meta(size_of::<AppRoots>()).cast::<AppRoots>();

    let (loader, object) = make_loader(&env, files)?;
    for (file, def) in &plan.classes {
        let Some(dex) = vm.dex_file((*file).into()) else { continue };
        // A class that cannot be linked fails again when the app asks for it.
        if let Ok(name) = dex.dex.class_def_type(*def).and_then(|t| dex.dex.type_name(t))
            && let Err(thrown) = env.load(loader, name.as_bytes())
        {
            env.catch(thrown);
        }
    }
    let code = code.map(|make| add_code(&env, object, &plan.methods, to, &key, make)).transpose()?.flatten();

    let all = vm.classes().clone();
    let (own, others): (Vec<_>, Vec<_>) =
        all.into_iter().filter(|c| c.id >= heads).partition(|c| space.has_fixed_place(c));
    own.iter().for_each(|c| env.settle_class(c));
    // Some classes lose their object now, and the list of all classes still names them.
    vm.collect_no_more(&env);
    let made = Made { classes: own.len(), ..Made::default() };
    let made_roots = roots_of(vm, &own, &others)?;
    // SAFETY: the memory was made for this value. Its lists can be read only when it is in the range.
    let roots: &AppRoots = unsafe {
        roots.write(made_roots);
        &*roots
    };
    let strings = roots.strings.get().iter().filter(|r| r[1] != 0).count();
    let objects_end = roots.objects_end;
    let heads_end = space.heads_end().unwrap_or(heads);
    let parts = [
        (Kind::Classes, heads, space.bytes(heads, heads_end)),
        (Kind::Members, members, space.bytes(members, space.meta_end())),
        (Kind::Heap, APP_OBJECTS, space.bytes(APP_OBJECTS, objects_end)),
    ];
    let bytes = parts.iter().map(|p| p.2.len()).sum();
    let named = code.map(|c| Code { digest: c.digest, length: c.length });
    format::write(&newer(to), &key, named, &parts).map_err(MakeError::Write)?;
    remove_old(folder, "classes");
    remove_other_code(to, code);
    Ok(Made { strings, bytes, ..made })
}

/// Opens the DEX files of the app at the places and with the numbers that they had in the session.
fn open_files(vm: &Vm, planned: &[PlannedFile]) -> Result<Vec<&'static DexFile>, MakeError> {
    let failed = |e: std::io::Error| MakeError::Start(StartError::Memory(e));
    vm.skip_dex_files_to(planned.first().map_or(1, |f| f.number));
    let mut files = Vec::new();
    for f in planned {
        let host = File::open(&f.path).map_err(failed)?;
        let bytes = vm.space().place_file(f.place, &host, f.offset, f.length as usize).map_err(failed)?;
        let made = DexFile::placed(vm.space(), bytes, f.tables).map_err(|e| wrong(e.to_string()))?;
        // The session that made the plan can have unpacked the file, and a computer can stop before all of it is on the disk.
        if made.dex.compute_checksum() != made.dex.checksum() {
            return Err(wrong("a DEX file is damaged"));
        }
        let file = vm.add_dex_file(made).filter(|made| made.number() == f.number);
        files.push(file.ok_or_else(|| wrong("the session had other files before"))?);
    }
    Ok(files)
}

/// A class loader that finds the classes of the app without Java code. Its object has only what the runtime asks for.
fn make_loader(env: &Env, files: Vec<&'static DexFile>) -> Result<(&'static Loader, Ref), MakeError> {
    let make = || {
        let class = env.find_class_static("dalvik/system/PathClassLoader")?;
        let object = env.alloc_object(class)?;
        // The object lives as long as this process.
        std::mem::forget(env.global(object));
        Ok((env.loader_of_object(object)?, object))
    };
    let (loader, object) = make().map_err(|t| wrong(env.describe(env.catch(t))))?;
    let _ = loader.path.set(BootPath { files, index: std::sync::OnceLock::new() });
    loader.set_id(APP_LOADER);
    env.vm().space().tables().set_loader(APP_LOADER as usize, loader);
    Ok((loader, object))
}

/// Makes the file with machine code, gives it the name that belongs to its contents, and gives the methods their entries.
fn add_code(
    env: &Env,
    loader: Ref,
    methods: &str,
    to: &Path,
    key: &Key,
    make: MakeCode<'_>,
) -> Result<Option<Digest32>, MakeError> {
    let own = to.with_extension(format!("{}.code.new", bareapk_mem::process_id()));
    let work = || {
        let Some(name) = make(env, loader, methods, &own, key)? else { return Ok(None) };
        let path = code_of(to, &name.digest);
        // The name says what is in it, so the same code from another maker does the same service.
        let size = |file: &Path| file.metadata().map(|m| m.len()).ok();
        let is_there = || size(&path).is_some_and(|len| size(&own) == Some(len));
        patiently(|| std::fs::rename(&own, &path).or_else(|e| if is_there() { Ok(()) } else { Err(e) }))
            .map_err(|e| e.to_string())?;
        env.vm().map_ahead(Part::App, &path, key, Some(name)).map_err(|e| e.to_string())?;
        env.vm().enter_ahead(Part::App);
        Ok(Some(name))
    };
    let made = work().map_err(|e: String| wrong(format!("no machine code: {e}")));
    // It is gone when it got its name. Else it has one that nobody opens, and the error above counts.
    let _ = std::fs::remove_file(&own);
    made
}

/// Removes machine code of earlier images of the same app. A session that has it mapped keeps it.
fn remove_other_code(image: &Path, code: Option<Digest32>) {
    let (Some(folder), Some(name)) = (image.parent(), image.file_stem()) else { return };
    let now = code.map(|c| code_of(image, &c.digest));
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()) {
        let is_code = file.extension().is_some_and(|e| e == "code");
        let is_ours =
            file.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(name.as_encoded_bytes()));
        // The image that sessions still use can name another file than the new one. Then the next session makes a new image.
        if is_code && is_ours && Some(&file) != now.as_ref() {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Lets the classes be as a session wants them, and lists them. `others` lie among them, but name something without a fixed
/// place.
fn roots_of(vm: &Vm, own: &[&'static Class], others: &[&'static Class]) -> Result<AppRoots, MakeError> {
    let space = vm.space();
    let fields = vm.mirror_fields();
    for class in own {
        vm.set_word(class.object().offset() + fields.class_loader, 0);
        // Array types never start.
        if class.dex().is_some() {
            class.forget_maker();
        }
        class.array.retain(|array| space.has_fixed_place(array));
    }
    for class in others.iter().filter(|c| c.object().offset() >= APP_OBJECTS) {
        vm.heap().forget_object(class.object().offset(), class.mirror_size.next_multiple_of(8));
    }
    if let Some(o) = vm.heap().object_in_two_blocks(|o| object_size(vm, o)) {
        return Err(MakeError::Native(format!("a {} lies in two blocks of the heap", vm.class_at(o).name())));
    }
    let objects_end = vm.heap().app_part_end();
    if let Some((from, to)) = stray(vm, own, objects_end) {
        let text = format!("{from} names a {to} that sessions do not have");
        return Err(MakeError::Native(text));
    }
    let starts = vm.heap().app_part_starts(objects_end);
    let classes = own.iter().map(|c| At::of(Some(*c))).collect();
    let by_name = table::rows(own.iter().map(|c| (hash_of(c.desc()), c.id)));
    let strings: Vec<(u32, u32)> = vm.interned.rows().into_iter().filter(|r| r.1 >= APP_OBJECTS).collect();
    Ok(AppRoots {
        classes: Many::of(space.keep_all(classes)),
        by_name: Many::of(space.keep_all(by_name)),
        strings: Many::of(space.keep_all(table::rows(strings.into_iter()))),
        overridden: Many::of(space.keep_all(overridden(own, space.image_end()))),
        starts: Many::of(space.keep_all(starts)),
        objects_end,
        files_end: space.files_end(),
    })
}

/// A class or an object of the image that names an object outside of it, and the class of that one. The collector of each
/// session would follow the reference to memory that has something else.
fn stray(vm: &Vm, own: &[&'static Class], end: u32) -> Option<(String, String)> {
    let large = vm.heap().ahead_large();
    let is_there = |o: u32| o == 0 || vm.space().is_object_in_image(o) || large.iter().any(|l| l[0] == o);
    let name = |o: u32| vm.class_at(o).name();
    if let Some(class) = own.iter().find(|c| !is_there(c.object().offset())) {
        return Some((class.name(), "java.lang.Class".into()));
    }
    let mut found = None;
    vm.heap().each_object_between(APP_OBJECTS, end, |o| {
        found = found.or_else(|| references(vm, o).find(|r| !is_there(*r)).map(|r| (o, r)));
    });
    found.map(|(from, to)| (format!("a {}", name(from)), name(to)))
}

/// The methods in front of `end` that a class has another one for.
fn overridden(classes: &[&'static Class], end: u32) -> Vec<u32> {
    let mut found = HashSet::new();
    for class in classes.iter().filter(|c| !c.is_interface()) {
        let Some(parent) = class.parent() else { continue };
        let changed = parent.vtable().iter().zip(class.vtable()).filter(|(old, new)| old != new);
        found.extend(changed.map(|(old, _)| *old).filter(|old| *old < end));
    }
    let mut all: Vec<u32> = found.into_iter().collect();
    all.sort_unstable();
    all
}

impl Env {
    fn settle_class(&self, class: &'static Class) {
        class.slots_with(0).for_each(drop);
        class.methods().iter().for_each(|m| self.settle_method(m));
        for slot in 0..class.vtable_len {
            self.settle_method(class.vtable_method(slot));
        }
    }
}

impl Method {
    /// True if a session can use machine code for the method that was made in another process.
    pub fn has_fixed_place(&self) -> bool {
        let class = self.class_static();
        crate::class::at::tables(class).space().has_fixed_place(class)
    }
}
