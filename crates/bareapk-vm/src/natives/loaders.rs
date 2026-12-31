//! Class loaders and the DEX files that they own.

use std::sync::atomic::Ordering::Relaxed;

use crate::class::Class;
use crate::class::dexfile::DexFile;
use crate::class::loader::Loader;
use crate::object::Ref;
use crate::{Env, Thrown};

/// The answer of a search that runs no Java code.
pub(crate) enum Search {
    Found(&'static Class),
    Nothing,
    /// A loader that is written by an app comes first. Only its own code knows what it has.
    Unknown,
}

impl Search {
    /// Goes on somewhere else if nothing was found.
    fn or(self, next: impl FnOnce() -> Result<Search, Thrown>) -> Result<Search, Thrown> {
        if matches!(self, Search::Nothing) { next() } else { Ok(self) }
    }
}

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

    /// Looks a class up as the loaders of the platform do it, in the same order.
    pub(crate) fn load_from_path(&self, object: Ref, descriptor: &[u8]) -> Result<Search, Thrown> {
        let known = self.vm().known();
        let class = self.class_of_static(object);
        let last = match class.desc() {
            b"Ldalvik/system/PathClassLoader;"
            | b"Ldalvik/system/DexClassLoader;"
            | b"Ldalvik/system/InMemoryDexClassLoader;" => false,
            b"Ldalvik/system/DelegateLastClassLoader;" => true,
            _ => return Ok(Search::Unknown),
        };
        let loader = self.loader_of_object(object)?;
        if let Some(c) = loader.known(descriptor) {
            return Ok(Search::Found(c));
        }
        if last && let Some(c) = self.load(self.vm().boot_loader(), descriptor)? {
            return Ok(Search::Found(c));
        }
        let from_parent = || -> Result<Search, Thrown> {
            let parent: Ref = self.load_at(object, known.loader_parent, Relaxed);
            let loader = self.loader_of_object(parent)?;
            if loader.is_boot() {
                return Ok(self.load(loader, descriptor)?.map_or(Search::Nothing, Search::Found));
            }
            self.load_from_path(parent, descriptor)
        };
        let from_shared = |field: u32| -> Result<Search, Thrown> {
            let list: Ref = self.load_at(object, field, Relaxed);
            let mut found = Search::Nothing;
            if !list.is_null() {
                for shared in self.elements::<Ref>(list)?.iter() {
                    found = found.or(|| self.load_from_path(shared, descriptor))?;
                }
            }
            Ok(found)
        };
        let from_files = || -> Result<Search, Thrown> {
            for file in self.path_files(object)? {
                if let Some(def) = file.find_class(descriptor) {
                    return self.define(loader, file, def).map(Search::Found);
                }
            }
            Ok(Search::Nothing)
        };
        let from_own = || {
            from_shared(known.shared_loaders)?.or(from_files)?.or(|| from_shared(known.shared_loaders_after))
        };
        if last { from_own()?.or(from_parent) } else { from_parent()?.or(from_own) }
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
