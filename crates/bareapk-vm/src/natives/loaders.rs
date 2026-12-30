//! Class loaders and the DEX files that they own.

use std::sync::atomic::Ordering::Relaxed;

use crate::class::Class;
use crate::class::dexfile::DexFile;
use crate::class::loader::Loader;
use crate::object::Ref;
use crate::{Env, Thrown};

impl Env {
    /// The runtime's side of a `ClassLoader`, made when it is first needed.
    pub(crate) fn loader_of_object(&self, object: Ref) -> Result<&'static Loader, Thrown> {
        let vm = self.vm();
        if object.is_null() || self.class_of(object).descriptor() == b"Ljava/lang/BootClassLoader;" {
            return Ok(vm.boot_loader());
        }
        if !self.is_instance(object, vm.known().class_loader) {
            return Err(self.throw_argument("not a class loader"));
        }
        // Zero stands for "none yet".
        let known: i64 = self.field(object, "classTable")?;
        if let Some(loader) = (known as u32).checked_sub(1).and_then(|id| vm.loader(id)) {
            return Ok(loader);
        }
        self.monitor_enter(object);
        let known: i64 = self.field(object, "classTable")?;
        let loader = match (known as u32).checked_sub(1).and_then(|id| vm.loader(id)) {
            Some(l) => l,
            None => {
                let Some(l) = vm.add_loader(Some(self.global(object))) else {
                    self.monitor_exit(object)?;
                    return Err(self.throw("java/lang/OutOfMemoryError", "too many class loaders"));
                };
                self.set_field(object, "classTable", i64::from(l.id() + 1))?;
                l
            }
        };
        self.monitor_exit(object)?;
        Ok(loader)
    }

    /// Looks a class up as the loaders of the platform do it, without running their Java code. None if the loader has
    /// a class of its own, or if the class is in none of the files.
    pub(crate) fn load_from_path(
        &self,
        object: Ref,
        descriptor: &[u8],
    ) -> Result<Option<&'static Class>, Thrown> {
        let known = self.vm().known();
        let class = self.class_of_static(object);
        let last = match class.desc() {
            b"Ldalvik/system/PathClassLoader;"
            | b"Ldalvik/system/DexClassLoader;"
            | b"Ldalvik/system/InMemoryDexClassLoader;" => false,
            b"Ldalvik/system/DelegateLastClassLoader;" => true,
            _ => return Ok(None),
        };
        let loader = self.loader_of_object(object)?;
        if let Some(c) = loader.known(descriptor) {
            return Ok(Some(c));
        }
        if last && let Some(c) = self.load(self.vm().boot_loader(), descriptor)? {
            return Ok(Some(c));
        }
        let from_parent = || -> Result<Option<&'static Class>, Thrown> {
            let parent: Ref = self.load_at(object, known.loader_parent, Relaxed);
            let loader = self.loader_of_object(parent)?;
            if loader.is_boot() {
                return self.load(loader, descriptor);
            }
            self.load_from_path(parent, descriptor)
        };
        if !last && let Some(c) = from_parent()? {
            return Ok(Some(c));
        }
        let from_shared = |field: u32| -> Result<Option<&'static Class>, Thrown> {
            let list: Ref = self.load_at(object, field, Relaxed);
            if list.is_null() {
                return Ok(None);
            }
            for shared in self.elements::<Ref>(list)?.iter() {
                if let Some(c) = self.load_from_path(shared, descriptor)? {
                    return Ok(Some(c));
                }
            }
            Ok(None)
        };
        if let Some(c) = from_shared(known.shared_loaders)? {
            return Ok(Some(c));
        }
        for file in self.path_files(object)? {
            if let Some(def) = file.find_class(descriptor) {
                return self.define(loader, file, def).map(Some);
            }
        }
        if let Some(c) = from_shared(known.shared_loaders_after)? {
            return Ok(Some(c));
        }
        if last { from_parent() } else { Ok(None) }
    }

    /// The DEX files on the path of a `BaseDexClassLoader`.
    pub(crate) fn path_files(&self, loader: Ref) -> Result<Vec<&'static DexFile>, Thrown> {
        let known = self.vm().known();
        let mut files = Vec::new();
        let list: Ref = self.load_at(loader, known.path_list, Relaxed);
        // The path is null while the constructor runs.
        let Some(list) = list.non_null() else { return Ok(files) };
        let elements: Ref = self.load_at(list, known.dex_elements, Relaxed);
        let Some(elements) = elements.non_null() else { return Ok(files) };
        for element in self.elements::<Ref>(elements)?.iter().filter(|e| !e.is_null()) {
            let file: Ref = self.load_at(element, known.element_file, Relaxed);
            if !file.is_null() {
                files.extend(self.cookie_files(self.load_at(file, known.dex_cookie, Relaxed))?);
            }
        }
        Ok(files)
    }

    /// The files behind the `long[]` that a `dalvik.system.DexFile` has.
    pub(crate) fn cookie_files(&self, cookie: Ref) -> Result<Vec<&'static DexFile>, Thrown> {
        if cookie.is_null() {
            return Ok(Vec::new());
        }
        let numbers = self.read_array::<i64>(cookie)?;
        Ok(numbers.into_iter().filter_map(|n| self.vm().dex_file(n)).collect())
    }
}
