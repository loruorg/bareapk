//! Finding members by name.

use std::sync::atomic::Ordering::*;

use bareapk_dex::access;

use super::at::{self, Many};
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
        let bytes = bareapk_dex::mutf8::encode(name.encode_utf16());
        let hash = hash::method(&bytes, hash::add(hash::START, descriptor.as_bytes()));
        self.own(&bytes, Some(descriptor), Some(hash))
    }

    pub(crate) fn find_method(&'static self, name: &str, descriptor: &str) -> Option<&'static Method> {
        let bytes = bareapk_dex::mutf8::encode(name.encode_utf16());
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
        let mut up = Some(self);
        while let Some(c) = up {
            if let Some(m) = own(c) {
                return Some(m);
            }
            up = c.parent();
        }
        // Methods that classes got from interfaces have a slot in the table, which makes calls simple.
        if !self.is_interface()
            && let Some(m) = self
                .slots_with(hash)
                .map(|s| self.vtable_method(s))
                .find(|m| m.access & mflag::COPIED != 0 && same(m))
        {
            return Some(m);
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
        self.find_field_by(&|f| letter.is_none_or(|l| l == f.letter()) && f.name() == name)
    }

    /// The order of the language: the class, its interfaces, then its superclass.
    pub(crate) fn find_field_by(&'static self, same: &dyn Fn(&Field) -> bool) -> Option<&'static Field> {
        self.fields()
            .iter()
            .find(|f| same(f))
            .or_else(|| self.own_interfaces().find_map(|i| i.find_field_by(same)))
            .or_else(|| self.parent()?.find_field_by(same))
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
