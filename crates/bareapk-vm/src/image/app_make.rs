//! Makes the file with the linked classes of an app, see [`app`](super::app).

use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use super::app::{AppRoots, Plan, file_in, key_of, newer, row_of};
use super::format::{self, Kind};
use super::make::{MakeError, remove_old};
use super::table;
use crate::class::at::Many;
use crate::class::dexfile::DexFile;
use crate::class::loader::BootPath;
use crate::class::{Class, Implements};
use crate::registry::Registry;
use crate::vm::{Options, StartError};
use crate::{Env, Vm};

/// The class data of one app is never longer.
const MOST: u32 = 96 << 20;

/// Links the classes of a [plan](Vm::plan_app_classes) and writes them to the file that the plan is for. The options are those
/// of the sessions, with a start image. Gives the number of classes.
pub fn make_app_classes(
    options: &Options,
    natives: Registry,
    plan: &str,
    to: &Path,
) -> Result<usize, MakeError> {
    let wrong = |text: &str| MakeError::App(text.to_owned());
    let failed = |e: std::io::Error| MakeError::Start(StartError::Memory(e));
    let plan = Plan::read(plan).ok_or_else(|| wrong("this is no plan"))?;
    let env = Vm::start(options.clone(), natives)?;
    let vm: &Arc<Vm> = env.vm();
    let start_image = *vm.start_image_key().ok_or_else(|| wrong("there is no start image"))?;
    let space = vm.space();
    let first = plan.files.first().map_or(1, |f| f.number);
    vm.skip_dex_files_to(first);
    let mut files = Vec::new();
    for f in &plan.files {
        let host = File::open(&f.path).map_err(failed)?;
        let bytes = space.place_file(f.place, &host, f.offset, f.length as usize).map_err(failed)?;
        // The session that made the plan can have unpacked the file, and a computer can stop before all of it is on the disk.
        let made = DexFile::placed(space, bytes, f.tables).map_err(|e| wrong(&e.to_string()))?;
        if made.dex.compute_checksum() != made.dex.checksum() {
            return Err(wrong("a DEX file is damaged"));
        }
        let file = vm.add_dex_file(made).filter(|made| made.number() == f.number);
        files.push(file.ok_or_else(|| wrong("the session had other files before"))?);
    }
    // A plan of another program, or for files that have changed since then, leads to another name.
    let key = key_of(&start_image, files.iter().copied(), plan.start);
    if to.parent().is_none_or(|folder| file_in(folder, &key) != to) {
        return Err(wrong("the plan is for other files"));
    }
    space.put_classes_at(plan.start, MOST).map_err(failed)?;
    let roots = space.alloc_meta(size_of::<AppRoots>()).cast::<AppRoots>();

    // Any object makes this loader one that is not the boot loader.
    let object = env.global(vm.known().object.object());
    let loader = vm.add_loader(Some(object)).ok_or_else(|| wrong("too many class loaders"))?;
    let _ = loader.path.set(BootPath { files, index: std::sync::OnceLock::new() });
    for (file, def) in &plan.classes {
        let Some(dex) = vm.dex_file((*file).into()) else { continue };
        let name = dex.dex.class_def_type(*def).and_then(|t| dex.dex.type_name(t));
        let from = if *file < first { vm.boot_loader() } else { loader };
        // A class that cannot be linked fails again when the app asks for it.
        if let Ok(name) = name
            && let Err(thrown) = env.load(from, name.as_bytes())
        {
            env.catch(thrown);
        }
    }
    let all = vm.classes().clone();
    let new = |c: &&'static Class| c.id >= plan.start && c.dex().is_some();
    let made: Vec<&'static Class> = all.iter().filter(new).copied().collect();
    made.iter().for_each(|c| env.settle_class(c));
    let is_there = |id: u32| id >= plan.start || id < space.image_end();
    let whole: Vec<&'static Class> = made.iter().filter(|c| names_only(c, is_there)).copied().collect();
    made.iter().for_each(|c| c.disconnect());

    let rows = whole.iter().map(|c| (row_of(c.file_number(), c.def_index), c.id));
    let rows = space.keep_all(table::rows(rows));
    let end = space.meta_end().next_multiple_of(format::ALIGN);
    // SAFETY: the memory was made for this value.
    unsafe { roots.write(AppRoots { classes: Many::of(rows), end }) };
    let bytes = space.bytes(plan.start, space.meta_end());
    format::write(&newer(to), &key, None, &[(Kind::Classes, plan.start, bytes)]).map_err(MakeError::Write)?;
    to.parent().into_iter().for_each(|folder| remove_old(folder, "classes"));
    Ok(whole.len())
}

/// True if a class refers only to places that `is_there` knows. The others exist only in this process.
fn names_only(class: &'static Class, is_there: impl Fn(u32) -> bool) -> bool {
    let parents = class.parent().into_iter().chain(class.own_interfaces()).map(|c| c.id);
    let rows = class.rows().iter().map(Implements::interface).map(|c| c.id);
    let methods = class.rows().iter().flat_map(|r| r.methods()).chain(class.vtable()).copied();
    let owners = (0..class.vtable_len).map(|slot| class.vtable_method(slot).class().id);
    parents.chain(rows).chain(methods).chain(owners).all(is_there)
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
