//! Finding members by name.

use std::cmp::Ordering::{self, Equal, Less};
use std::sync::atomic::Ordering::Relaxed;

use bareapk_dex::{FieldId, access, mutf8};

use super::at::{self, Many};
use super::dexfile::DexFile;
use super::{Class, Field, Method, mflag};
use crate::hash;

/// The slots of a table of virtual methods in the order of the hashes of their names.
pub(crate) struct Index {
    slots: Many<(u32, u32)>,
}

impl Class {
    /// Slots of the table whose methods have this hash.
    pub(crate) fn slots_with(&'static self, hash: u32) -> impl Iterator<Item = u32> {
        let slots = self.index().slots.get();
        let from = slots.partition_point(|s| s.0 < hash);
        slots[from..].iter().take_while(move |s| s.0 == hash).map(|s| s.1)
    }

    fn index(&'static self) -> &'static Index {
        self.by_hash.get().unwrap_or_else(|| {
            let mut slots: Vec<(u32, u32)> =
                (0..self.vtable_len).map(|i| (self.vtable_method(i).hash, i)).collect();
            slots.sort_unstable();
            let space = at::tables(self).space();
            let made = Index { slots: Many::of(space.keep_all(slots)) };
            // Two threads can come here at once. Then the second list stays unused.
            self.by_hash.set(&space.keep_all(vec![made])[0])
        })
    }

    pub(crate) fn vtable_method(&self, slot: u32) -> &'static Method {
        self.at_offset(self.vtable()[slot as usize])
    }

    /// Data of the runtime by its offset. Only for offsets that the linker wrote.
    pub(crate) fn at_offset<T>(&self, offset: u32) -> &'static T {
        // SAFETY: `self` lies at `id` bytes from the start of the range, and the linker wrote the offset of a `T`.
        unsafe {
            &*std::ptr::from_ref(self).cast::<u8>().offset(offset as isize - self.id as isize).cast::<T>()
        }
    }

    fn own(
        &'static self,
        name: &[u8],
        descriptor: Option<&str>,
        hash: Option<u32>,
    ) -> Option<&'static Method> {
        self.methods().iter().find(|m| {
            hash.is_none_or(|h| h == m.hash)
                && m.name_bytes() == name
                && descriptor.is_none_or(|d| m.descriptor() == d)
        })
    }

    pub(crate) fn find_own_method(&'static self, name: &str, descriptor: &str) -> Option<&'static Method> {
        let bytes = mutf8::encode(name.encode_utf16());
        let hash = hash::method(&bytes, hash::add(hash::START, descriptor.as_bytes()));
        self.own(&bytes, Some(descriptor), Some(hash))
    }

    pub(crate) fn find_method(&'static self, name: &str, descriptor: &str) -> Option<&'static Method> {
        let bytes = mutf8::encode(name.encode_utf16());
        let hash = hash::method(&bytes, hash::add(hash::START, descriptor.as_bytes()));
        self.walk(|c| c.own(&bytes, Some(descriptor), Some(hash)))
    }

    /// Asks the class, its superclasses and then all interfaces.
    pub(crate) fn walk<T>(&'static self, mut ask: impl FnMut(&'static Class) -> Option<T>) -> Option<T> {
        let mut up = Some(self);
        while let Some(c) = up {
            if let Some(found) = ask(c) {
                return Some(found);
            }
            up = c.parent();
        }
        self.rows().iter().find_map(|i| ask(i.interface()))
    }

    /// The method of a reference in code: found by the signature of another file's method table.
    pub(crate) fn find_like(
        &'static self,
        hash: u32,
        same: impl Fn(&Method) -> bool,
    ) -> Option<&'static Method> {
        let own = |c: &'static Class| {
            c.methods().iter().find(|m| m.hash == hash && m.access & mflag::COPIED == 0 && same(m))
        };
        if let Some(m) = own(self) {
            return Some(m);
        }
        if let Some(parent) = self.parent().filter(|_| !self.is_interface()) {
            // What the class inherits, or got from interfaces in place of that. The linker has used this index already. With an
            // obfuscator, methods that cannot see each other share a name. Then the nearest one counts.
            let inherited = parent.slots_with(hash).map(|slot| self.vtable_method(slot)).filter(|m| same(m));
            let nearest = inherited.max_by_key(|m| (m.access & mflag::COPIED == 0, m.class().depth));
            // Then methods of its own interfaces, which have a slot too, and what no table has.
            let new = || {
                let new = (parent.vtable_len..self.vtable_len).map(|slot| self.vtable_method(slot));
                new.filter(|m| m.hash == hash).find(|m| same(m))
            };
            let direct = || {
                let mut up = Some(parent);
                while let Some(c) = up {
                    if let Some(m) = c.direct_methods().iter().find(|m| m.hash == hash && same(m)) {
                        return Some(m);
                    }
                    up = c.parent();
                }
                None
            };
            if let Some(m) = nearest.or_else(new).or_else(direct) {
                return Some(m);
            }
        }
        let mut found: Option<&'static Method> = None;
        for m in self.rows().iter().filter_map(|i| own(i.interface())) {
            let better = match found {
                None => true,
                Some(f) => f.is_abstract() && !m.is_abstract() || m.class().is_subclass_of(f.class()),
            };
            if better {
                found = Some(m);
            }
        }
        found
    }

    /// The code that runs when `method` is called on an object of this class.
    #[inline]
    pub(crate) fn select(&self, method: &'static Method) -> &'static Method {
        if !method.is_virtual() {
            return method;
        }
        let slot = method.vindex.load(Relaxed);
        if method.class().is_interface() && method.access & mflag::COPIED == 0 {
            return self.select_interface(method.class(), slot).unwrap_or(method);
        }
        self.vtable_method(slot)
    }

    pub(crate) fn select_interface(&self, interface: &Class, slot: u32) -> Option<&'static Method> {
        let row = self.rows().iter().find(|i| i.interface().id == interface.id)?;
        Some(self.at_offset(*row.methods().get(slot as usize)?))
    }

    pub(crate) fn find_field(&'static self, name: &str, letter: Option<u8>) -> Option<&'static Field> {
        self.find_field_named(name, &|f| letter.is_none_or(|l| l == f.letter()))
    }

    /// A field with this name that is one of the `wanted`.
    pub(crate) fn find_field_named(
        &'static self,
        name: &str,
        wanted: &dyn Fn(&Field) -> bool,
    ) -> Option<&'static Field> {
        let bytes = mutf8::encode(name.encode_utf16());
        self.walk_fields(&|class| class.own_field(|f| mutf8::compare(f.name_bytes(), &bytes), wanted))
    }

    /// The field that a file means.
    pub(crate) fn find_field_of(&'static self, file: &DexFile, id: &FieldId) -> Option<&'static Field> {
        let (name, ty) =
            (file.dex.string(id.name).ok()?.as_bytes(), file.dex.type_name(id.ty).ok()?.as_bytes());
        self.walk_fields(&|class| {
            // The numbers in one file say which names are equal, and which one comes first.
            if class.file().is_some_and(|own| std::ptr::eq(own, file)) {
                let order = |f: &Field| {
                    file.dex.field(f.index).map_or(Less, |x| (x.name, x.ty).cmp(&(id.name, id.ty)))
                };
                return class.own_field(order, |_| true);
            }
            class.own_field(|f| mutf8::compare(f.name_bytes(), name), |f| f.descriptor() == ty)
        })
    }

    /// Its own field that is equal to something in the order of names, and that `fits`. A class can have thousands of fields, and
    /// its initializer looks for each of them.
    fn own_field(
        &'static self,
        order: impl Fn(&Field) -> Ordering,
        fits: impl Fn(&Field) -> bool,
    ) -> Option<&'static Field> {
        if self.dex().is_none() {
            // The fields of a class that Rust code has made are few, and have no order.
            return self.fields().iter().find(|f| order(f) == Equal && fits(f));
        }
        // The names of a file are in order, and so are the static fields of a class, and then the others.
        let (statics, others) = self.fields().split_at(self.static_count as usize);
        [statics, others].into_iter().find_map(|part| {
            let first = part.partition_point(|f| order(f) == Less);
            part[first..].iter().take_while(|f| order(f) == Equal).find(|f| fits(f))
        })
    }

    /// Asks in the order of the language: the class, its interfaces, then its superclass.
    fn walk_fields(
        &'static self,
        own: &dyn Fn(&'static Class) -> Option<&'static Field>,
    ) -> Option<&'static Field> {
        own(self)
            .or_else(|| self.own_interfaces().find_map(|i| i.walk_fields(own)))
            .or_else(|| self.parent()?.walk_fields(own))
    }

    /// The class itself if the platform has it, else the first one above it that the platform has. Rust code means members of
    /// this one: a class of an app can have others with the same names, and they do not take the place of private ones.
    pub(crate) fn of_platform(&'static self) -> &'static Class {
        let mut class = self;
        while !class.loader().is_boot() {
            // `Object` ends each line of classes, and it is one of the platform.
            let Some(parent) = class.parent() else { break };
            class = parent;
        }
        class
    }

    pub(crate) fn may_touch(&self, class: &Class) -> bool {
        class.access & access::PUBLIC != 0 || self.same_package(class) || std::ptr::eq(self, class)
    }

    /// The access rules for members, as Java has them.
    pub(crate) fn may_use(&self, owner: &Class, flags: u32) -> bool {
        if flags & access::PUBLIC != 0 || std::ptr::eq(self, owner) {
            return true;
        }
        if flags & access::PRIVATE != 0 {
            // Members of one source file are nest mates. Their compiler gives private access without bridges.
            return self.same_package(owner) && outermost(self.desc()) == outermost(owner.desc());
        }
        flags & access::PROTECTED != 0 && self.is_subclass_of(owner) || self.same_package(owner)
    }
}

fn outermost(descriptor: &[u8]) -> &[u8] {
    let end = descriptor.iter().position(|c| *c == b'$').unwrap_or(descriptor.len() - 1);
    &descriptor[..end]
}
