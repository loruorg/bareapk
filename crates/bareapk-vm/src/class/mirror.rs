//! `java.lang.Class` objects.

use std::sync::atomic::Ordering::*;

use super::Class;
use crate::object::{JavaType, Ref};
use crate::{Env, Thrown};

/// Makes the `Class` object. The first classes are linked before `java.lang.Class` is, and get theirs later.
pub(crate) fn create(env: &Env, class: &'static Class) -> Result<(), Thrown> {
    let vm = env.vm();
    let Some(class_class) = vm.class_class() else { return Ok(()) };
    let size = class.mirror_size.next_multiple_of(8);
    let place = vm.heap().alloc_immortal(size).or_else(|| env.alloc_words(size));
    let Some(place) = place else {
        return Err(env.throw_no_memory(size as usize));
    };
    let object = Ref::from_offset(place);
    env.store_at::<i32>(object, crate::object::CLASS_WORD, class_class.id as i32, Relaxed);
    env.store_at::<i32>(object, vm.static_base() - 4, class.id as i32, Relaxed);
    let f = vm.mirror_fields();
    env.store_at(object, f.access_flags, class.access as i32, Relaxed);
    env.store_at(object, f.super_class, class.superclass.map_or(Ref::NULL, Class::object), Relaxed);
    env.store_at(object, f.component_type, class.component.map_or(Ref::NULL, Class::object), Relaxed);
    env.store_at(object, f.class_loader, class.loader.object(env), Relaxed);
    env.store_at(object, f.dex_class_def_index, class.def_index.min(0xffff) as i32, Relaxed);
    env.store_at(object, f.object_size, class.object_size as i32, Relaxed);
    if class.is_primitive() {
        env.store_at(object, f.primitive_type, primitive_number(class.letter), Relaxed);
    }
    class.mirror.store(place, Release);
    Ok(())
}

/// The numbers that `Class.primitiveType` has: the kind, and the size of an element in the upper half.
fn primitive_number(letter: u8) -> i32 {
    let kind = match letter {
        b'Z' => 1,
        b'B' => 2,
        b'C' => 3,
        b'S' => 4,
        b'I' => 5,
        b'J' => 6,
        b'F' => 7,
        b'D' => 8,
        _ => 9,
    };
    let shift = if letter == b'V' { 0 } else { crate::object::shift_of(letter) as i32 };
    kind | shift << 16
}

impl Env {
    /// The class that a `java.lang.Class` object stands for.
    ///
    /// # Panics
    /// If `object` is not a `Class` object. Natives get those from Java code, which is typed.
    pub fn class_from_object(&self, object: Ref) -> &Class {
        self.class_static(object)
    }

    pub(crate) fn class_static(&self, object: Ref) -> &'static Class {
        let is_class = !object.is_null() && Some(self.class_of(object)) == self.vm().class_class();
        assert!(is_class, "{object:?} is not a java.lang.Class");
        let id = self.load_at::<i32>(object, self.vm().static_base() - 4, Relaxed) as u32;
        // SAFETY: `create` wrote the place of the class into its object.
        unsafe { &*self.at(id).cast::<Class>() }
    }

    /// Reads a static field that the linker placed.
    pub(crate) fn static_raw<T: JavaType>(&self, class: &Class, offset: u32) -> T {
        self.load_at(class.object(), offset, Relaxed)
    }
}
