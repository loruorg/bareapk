//! Which classes a class loader knows, and how a name becomes a class.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};

use super::dexfile::DexFile;
use super::{Class, at, link};
use crate::hash::{self, Map};
use crate::image::table::{self, Row};
use crate::mem::handles::Global;
use crate::mem::space::Space;
use crate::natives::loaders::Search;
use crate::{Env, Ref, Thrown};

/// The runtime's side of a `java.lang.ClassLoader`. The boot loader has no Java object.
pub struct Loader {
    id: AtomicU32,
    pub(crate) object: Option<Global>,
    classes: RwLock<Map<&'static [u8], &'static Class>>,
    /// It has defined a class.
    pub(crate) defines: AtomicBool,
    /// Classes of an image by the hash of their descriptor.
    pub(crate) ahead: OnceLock<&'static [Row]>,
    /// Classes that a thread defines right now.
    busy: Mutex<Map<Vec<u8>, u32>>,
    done: Condvar,
    /// The class path of the boot loader.
    pub(crate) path: OnceLock<BootPath>,
}

pub(crate) struct BootPath {
    pub files: Vec<&'static DexFile>,
    /// Where each class is, by the hash of its descriptor: the number of the file, from 1, in the upper half and the row in
    /// its class table. A start image has it. Else it is made in the background, because it takes longer than what a small
    /// program needs.
    pub index: OnceLock<&'static [Row]>,
}

impl BootPath {
    pub fn find(&self, descriptor: &[u8]) -> Option<(&'static DexFile, u32)> {
        if let Some(index) = self.index.get() {
            let place = |v: u32| Some((*self.files.get((v >> 16) as usize - 1)?, v & 0xffff));
            let found = table::find(index, hash_of(descriptor), |v| {
                place(v).and_then(|(file, def)| name_of(file, def)).is_some_and(|n| n == descriptor)
            });
            return found.and_then(place);
        }
        self.files.iter().find_map(|f| Some((*f, f.find_class(descriptor)?)))
    }

    pub fn build_index(&self, space: &Space) -> std::io::Result<()> {
        let mut rows = Vec::new();
        for (i, file) in self.files.iter().enumerate() {
            for def in 0..file.dex.class_count().min(0xffff) {
                if let Some(name) = name_of(file, def) {
                    rows.push((hash_of(name), (i as u32 + 1) << 16 | def));
                }
            }
        }
        // The first file with a class counts, and the table finds it first.
        let _ = self.index.set(table::make(space, rows.into_iter())?);
        Ok(())
    }
}

/// The descriptor of a row in the class table of a file.
fn name_of(file: &DexFile, def: u32) -> Option<&'static [u8]> {
    let name = file.dex.class_def_type(def).and_then(|t| file.dex.type_name(t));
    name.ok().map(|n| n.as_bytes())
}

/// The hash of a descriptor in the tables of a start image.
pub(crate) fn hash_of(descriptor: &[u8]) -> u32 {
    hash::add(hash::START, descriptor)
}

impl Loader {
    pub(crate) fn new(id: u32, object: Option<Global>) -> Loader {
        Loader {
            id: AtomicU32::new(id),
            object,
            classes: RwLock::default(),
            defines: AtomicBool::new(false),
            ahead: OnceLock::new(),
            busy: Mutex::default(),
            done: Condvar::new(),
            path: OnceLock::new(),
        }
    }

    /// Its number in the session.
    pub(crate) fn id(&self) -> u32 {
        self.id.load(Relaxed)
    }

    /// Gives it another number. It must have no class yet.
    pub(crate) fn set_id(&self, id: u32) {
        self.id.store(id, Relaxed);
    }

    pub(crate) fn is_boot(&self) -> bool {
        self.object.is_none()
    }

    /// A class that this loader has defined or was asked for before.
    pub(crate) fn known(&self, descriptor: &[u8]) -> Option<&'static Class> {
        if let Some(rows) = self.ahead.get() {
            let class = |id| at::near::<Class>(rows, id);
            if let Some(id) = table::find(rows, hash_of(descriptor), |id| class(id).desc() == descriptor) {
                return Some(class(id));
            }
        }
        self.classes.read().unwrap_or_else(|e| e.into_inner()).get(descriptor).copied()
    }

    /// Notes the answer for a name. The first answer stays.
    pub(crate) fn note(&self, class: &'static Class) -> &'static Class {
        let mut classes = self.classes.write().unwrap_or_else(|e| e.into_inner());
        classes.entry(class.desc()).or_insert(class)
    }

    pub(crate) fn object(&self, env: &Env) -> Ref {
        self.object.as_ref().map_or(Ref::NULL, |g| g.get(env))
    }
}

/// The descriptor for a name with slashes: `java/lang/String` or `[I`.
pub(crate) fn descriptor_of(name: &str) -> Vec<u8> {
    let bytes = bareapk_dex::mutf8::encode(name.encode_utf16());
    if bytes.first() == Some(&b'[') {
        return bytes;
    }
    [b"L", &bytes[..], b";"].concat()
}

impl Env {
    /// The class for a descriptor as `loader` sees it. None if there is no such class.
    pub(crate) fn load(
        &self,
        loader: &'static Loader,
        descriptor: &[u8],
    ) -> Result<Option<&'static Class>, Thrown> {
        if let Some(c) = loader.known(descriptor) {
            return Ok(Some(c));
        }
        match descriptor {
            [b'[', element @ ..] => {
                let component = match element {
                    [letter] => self.vm().primitive(*letter),
                    _ => self.load(loader, element)?,
                };
                let Some(component) = component.filter(|c| c.letter != b'V' || !c.is_primitive()) else {
                    return Ok(None);
                };
                Ok(Some(loader.note(self.array_of(component)?)))
            }
            [b'L', .., b';'] => {
                if !loader.is_boot() {
                    if loader.path.get().is_none() {
                        return self.load_with_java(loader, descriptor);
                    }
                    // The maker of app classes has no Java code for its loader. The platform comes first, as in a session.
                    if let Some(class) = self.load(self.vm().boot_loader(), descriptor)? {
                        return Ok(Some(loader.note(class)));
                    }
                }
                match loader.path.get().and_then(|p| p.find(descriptor)) {
                    Some((file, def)) => self.define(loader, file, def).map(Some),
                    None if loader.is_boot() => self.load_from_rest(loader, descriptor),
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// A class that the platform has beside its boot files.
    fn load_from_rest(
        &self,
        loader: &'static Loader,
        descriptor: &[u8],
    ) -> Result<Option<&'static Class>, Thrown> {
        let vm = self.vm();
        // An image cannot have it, because its file has another place in each session.
        let Some(rest) = vm.rest().filter(|_| vm.maker.is_none()) else { return Ok(None) };
        match self.blocking(|| rest.find(vm, descriptor)) {
            Ok(Some((file, def))) => self.define(loader, file, def).map(Some),
            Ok(None) => Ok(None),
            Err(text) => Err(self.throw("java/lang/NoClassDefFoundError", &text)),
        }
    }

    /// Defines a class of a DEX file, or waits until another thread has done it.
    pub(crate) fn define(
        &self,
        loader: &'static Loader,
        file: &'static DexFile,
        def: u32,
    ) -> Result<&'static Class, Thrown> {
        let name = match file.dex.class_def_type(def).and_then(|t| file.dex.type_name(t)) {
            Ok(n) => n.as_bytes(),
            Err(e) => return Err(self.throw("java/lang/ClassFormatError", &e.to_string())),
        };
        let me = self.tid();
        loop {
            let mut busy = loader.busy.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = loader.known(name) {
                return Ok(c);
            }
            match busy.get(name) {
                None => {
                    busy.insert(name.to_vec(), me);
                    break;
                }
                Some(t) if *t == me => {
                    drop(busy);
                    return Err(self.throw("java/lang/ClassCircularityError", &super::dotted(name)));
                }
                Some(_) => {
                    drop(busy);
                    self.blocking(|| {
                        let busy = loader.busy.lock().unwrap_or_else(|e| e.into_inner());
                        let gone = loader.done.wait_while(busy, |b| b.contains_key(name));
                        drop(gone);
                    });
                }
            }
        }
        // The first class that an app asks for can bring all classes of its image.
        let taken = self.take_app_image(loader, file).map(|()| loader.known(name));
        let result = match taken {
            Ok(Some(class)) => Ok(class),
            Ok(None) => link::define(self, loader, file, def),
            Err(thrown) => Err(thrown),
        };
        if let Ok(c) = result {
            loader.note(c);
            loader.defines.store(true, Relaxed);
        }
        loader.busy.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
        loader.done.notify_all();
        if let Ok(class) = result {
            self.note_class_ready(class);
        }
        result
    }

    /// The array type with this type of elements.
    pub(crate) fn array_of(&self, component: &'static Class) -> Result<&'static Class, Thrown> {
        if let Some(c) = component.array.get() {
            return Ok(c);
        }
        let descriptor = [b"[", component.desc()].concat();
        if let Some(c) = component.loader().known(&descriptor) {
            return Ok(c);
        }
        let class = component.loader().note(link::array(self, component, &descriptor)?);
        Ok(component.array.set(class))
    }

    fn load_with_java(
        &self,
        loader: &'static Loader,
        descriptor: &[u8],
    ) -> Result<Option<&'static Class>, Thrown> {
        let object = loader.object(self);
        if let Search::Found(found) = self.load_from_path(object, descriptor)? {
            return Ok(Some(loader.note(found)));
        }
        let name = self.new_string(&super::dotted(descriptor))?;
        let known = self.vm().known();
        let class = match self.call_method::<Ref>(object, known.loader_load_class, &[name.offset()]) {
            Ok(c) => c,
            Err(t) => {
                let e = self.exception();
                if self.class_of(e).is_subclass_of(known.class_not_found) {
                    self.catch(t);
                    return Ok(None);
                }
                return Err(t);
            }
        };
        if class.is_null() {
            return Ok(None);
        }
        let class = self.class_static(class);
        if class.desc() != descriptor {
            let text = format!("loader returned {} for {}", class.name(), super::dotted(descriptor));
            return Err(self.throw("java/lang/NoClassDefFoundError", &text));
        }
        Ok(Some(loader.note(class)))
    }
}
