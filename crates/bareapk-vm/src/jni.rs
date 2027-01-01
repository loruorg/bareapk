//! What JNI needs from the runtime beside the interface for Rust code: names for classes and members that C code keeps,
//! calls with raw words, and references that live as long as a call of guest code.
//!
//! The functions of JNI themselves are in `bareapk-native`, because they work on the registers of the guest.

use std::cell::RefCell;
use std::sync::atomic::Ordering::Relaxed;

use crate::class::{Class, Field, Method, flag};
use crate::mem::mark::object_size;
use crate::mem::space::{CODE_START, FILES_START, HEAP_START, META_START};
use crate::object::{JavaType, Ref};
use crate::thread::NATIVE;
use crate::{Env, Text, Thrown};

/// References that guest code on this thread has. The collector keeps their objects.
#[derive(Default)]
pub struct Locals(pub(crate) RefCell<Vec<Ref>>);

impl Locals {
    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn push(&self, r: Ref) {
        self.0.borrow_mut().push(r);
    }

    /// Forgets everything behind the first `len` ones.
    pub fn truncate(&self, len: usize) {
        self.0.borrow_mut().truncate(len);
    }

    /// Forgets the youngest one that names this object, but none of the first `floor`. False if there is none.
    pub fn remove(&self, r: Ref, floor: usize) -> bool {
        let mut all = self.0.borrow_mut();
        match all.iter().rposition(|x| *x == r) {
            Some(i) if i >= floor => {
                all.remove(i);
                true
            }
            _ => false,
        }
    }

    pub fn contains(&self, r: Ref) -> bool {
        self.0.borrow().iter().rev().any(|x| *x == r)
    }
}

impl Env {
    pub fn locals(&self) -> &Locals {
        &self.locals
    }

    /// True if an object begins here. For references that come from code that nobody trusts.
    pub fn is_object(&self, r: Ref) -> bool {
        self.vm().heap().is_object(r.offset())
    }

    /// Proof of the exception that is pending, if there is one.
    pub fn pending_exception(&self) -> Option<Thrown> {
        (!self.exception().is_null()).then(|| self.pending())
    }

    /// Ends the managed state of a thread that has just attached itself and whose callers have no `Ref`. From now on it
    /// touches objects only inside of [`managed`](Self::managed).
    pub fn rest(&self) {
        self.state.store(NATIVE, std::sync::atomic::Ordering::SeqCst);
        // A collection may wait for this thread already.
        self.managed(|| {});
    }

    /// Runs the static initializer of a class if that has not happened yet.
    pub fn initialize_class(&self, class: &Class) -> Result<(), Thrown> {
        self.initialize(self.keep_class(class))
    }

    /// Finds a class as the code of `from` does it. None stands for the platform.
    pub fn find_class_like(&self, from: Option<&Class>, name: &str) -> Result<&Class, Thrown> {
        let loader = from.map_or_else(|| self.vm().boot_loader(), |c| self.keep_class(c).loader());
        let descriptor = crate::class::loader::descriptor_of(name);
        match self.load(loader, &descriptor)? {
            Some(c) => Ok(c),
            None => Err(self.throw("java/lang/ClassNotFoundException", &crate::class::dotted(&descriptor))),
        }
    }

    /// The `java.lang.ClassLoader` of a class, or null for the platform.
    pub fn loader_of(&self, class: &Class) -> Ref {
        self.keep_class(class).loader().object(self)
    }

    /// The class whose code runs now, from the youngest activation of this thread.
    pub fn running_class(&self) -> Option<&Class> {
        self.caller(0).map(Method::class)
    }

    /// Looks up a method for C code. Unlike [`method`](Self::method) it returns constructors only of the class itself.
    pub fn find_method(&self, class: &Class, name: &str, descriptor: &str) -> Option<&Method> {
        let class = self.keep_class(class);
        if name.starts_with('<') {
            return class.find_own_method(name, descriptor);
        }
        class.find_method(name, descriptor)
    }

    /// Looks up a field by its name and descriptor.
    pub fn find_field(&self, class: &Class, name: &str, descriptor: &str, is_static: bool) -> Option<&Field> {
        let fits = |f: &Field| f.is_static() == is_static && f.descriptor() == descriptor.as_bytes();
        self.keep_class(class).find_field_named(name, &fits)
    }

    /// Calls a method with raw words, `this` first. With `exact` the code is that of the method itself, else the class of
    /// `this` decides. The words must have the types of the method.
    pub fn invoke_words(&self, method: &Method, words: &[u32], exact: bool) -> Result<u64, Thrown> {
        let m = self.keep_method(method);
        if words.len() != usize::from(m.ins) {
            let text = format!("{} takes {} words, not {}", m.full_name(), m.ins, words.len());
            return Err(self.throw("java/lang/InternalError", &text));
        }
        let target = if m.is_static() {
            self.initialize(m.class_static())?;
            m
        } else {
            let this = Ref::from_offset(words.first().copied().unwrap_or(0));
            if this.is_null() {
                let text = format!("Attempt to invoke '{}' on a null object reference", m.full_name());
                return Err(self.throw("java/lang/NullPointerException", &text));
            }
            if exact { m } else { self.class_of_static(this).select(m) }
        };
        self.invoke_raw(target, words)
    }

    /// Makes an object with a constructor and its raw words, without `this`.
    pub fn construct(&self, class: &Class, init: &Method, words: &[u32]) -> Result<Ref, Thrown> {
        let (class, init) = (self.keep_class(class), self.keep_method(init));
        if class.flags & flag::STRING != 0 {
            let factory = self.string_factory(init)?;
            return self.invoke_raw(factory, words).map(Ref::from_raw);
        }
        let object = self.alloc_object(class)?;
        let words = [&[object.offset()], words].concat();
        self.invoke_words(init, &words, true)?;
        Ok(object)
    }

    /// Reads a field. `object` is not used for a static one, whose class must be initialized.
    #[inline]
    pub fn read_field(&self, object: Ref, f: &Field) -> u64 {
        let place = self.place_of(object, f);
        let order = crate::api::order(f);
        match f.letter() {
            b'Z' => self.load_at::<bool>(place, f.offset, order).to_raw(),
            b'B' => self.load_at::<i8>(place, f.offset, order).to_raw(),
            b'C' => self.load_at::<u16>(place, f.offset, order).to_raw(),
            b'S' => self.load_at::<i16>(place, f.offset, order).to_raw(),
            b'J' | b'D' => self.load_at::<i64>(place, f.offset, order).to_raw(),
            b'L' if f.is_class_word() => self.class_of_static(place).object().to_raw(),
            _ => self.load_at::<i32>(place, f.offset, order).to_raw(),
        }
    }

    /// Writes a field. A reference must have the type of the field.
    #[inline]
    pub fn write_field(&self, object: Ref, f: &Field, raw: u64) {
        let place = self.place_of(object, f);
        let order = crate::api::store_order(f);
        match f.letter() {
            b'Z' => self.store_at(place, f.offset, bool::from_raw(raw), order),
            b'B' => self.store_at(place, f.offset, i8::from_raw(raw), order),
            b'C' => self.store_at(place, f.offset, u16::from_raw(raw), order),
            b'S' => self.store_at(place, f.offset, i16::from_raw(raw), order),
            b'J' | b'D' => self.store_at(place, f.offset, raw as i64, order),
            b'I' | b'F' => self.store_at(place, f.offset, raw as i32, order),
            _ => self.store_at(place, f.offset, Ref::from_raw(raw), order),
        }
    }

    fn place_of(&self, object: Ref, f: &Field) -> Ref {
        if f.is_static() {
            return self.keep_field(f).class_static().object();
        }
        self.check_place(object, f.offset);
        object
    }

    /// Ends with a clear message before somebody reads behind an object. The class of a text, an array or a `Class` does not know
    /// the size, so the object itself has to tell it.
    pub(crate) fn check_place(&self, object: Ref, offset: u32) {
        assert!(!object.is_null(), "a field of null");
        assert!(offset < object_size(self.vm(), object.offset()), "the object has no such field");
    }

    fn keep_field(&self, f: &Field) -> &'static Field {
        // SAFETY: fields are never freed or moved before the runtime.
        unsafe { &*std::ptr::from_ref(f) }
    }

    /// Stores into an array of references, with the check that Java code has.
    pub fn store_element(&self, array: Ref, index: i32, value: Ref) -> Result<(), Thrown> {
        let all = self.array_range::<Ref>(array, index, 1)?;
        let class = self.class_of_static(array);
        if let (Some(v), Some(want)) = (value.non_null(), class.element())
            && !self.class_of_static(v).is_subclass_of(want)
        {
            let text = format!("{} cannot be stored in an array of {}", self.class_of(v).name(), want.name());
            return Err(self.throw("java/lang/ArrayStoreException", &text));
        }
        all.set(0, value);
        Ok(())
    }

    /// True if the field can hold the object, or null.
    pub fn fits_field(&self, f: &Field, value: Ref) -> Result<bool, Thrown> {
        if value.is_null() {
            return Ok(true);
        }
        let holder = self.keep_field(f).class_static();
        let want = self.load(holder.loader(), f.descriptor())?;
        Ok(want.is_none_or(|w| self.class_of_static(value).is_subclass_of(w)))
    }

    /// The units of a string, or None for another object.
    pub fn text_of(&self, s: Ref) -> Option<Text<'_>> {
        self.class_of_static(s.non_null()?).is_string().then(|| self.text(s))
    }

    /// The length of an array, or None for another object.
    pub fn length_of(&self, array: Ref) -> Option<usize> {
        let class = self.class_of_static(array.non_null()?);
        class.is_array().then(|| self.load_at::<i32>(array, crate::object::ARRAY_LENGTH, Relaxed) as usize)
    }

    /// The address of the first element of an array of any primitive type, and the size of all.
    pub fn array_bytes(&self, array: Ref) -> Option<(*mut u8, usize)> {
        let len = self.length_of(array)?;
        let class = self.class_of_static(array);
        if class.letter == b'L' {
            return None;
        }
        let shift = crate::object::shift_of(class.letter);
        Some((self.at(array.offset() + crate::object::array_data(shift)), len << shift))
    }

    /// Makes an array of a primitive type by its letter.
    pub fn new_primitive_array(&self, letter: u8, len: i32) -> Result<Ref, Thrown> {
        let Some(element) = self.vm().primitive(letter) else {
            return Err(self.throw_argument("not a primitive type"));
        };
        self.alloc_array(self.array_of(element)?, len)
    }
}

impl Env {
    /// The method of a name that [`Method::address`] gave to C code, or None for anything else.
    pub fn method_at(&self, address: u64) -> Option<&Method> {
        let offset = self.data_at(address)?;
        // SAFETY: the address is aligned and in the runtime's own data. All bytes there are valid for the number that the
        // comparison reads, and only a method has its own offset in this place. A page that is not in use yet faults, as a
        // wrong name does on a phone.
        unsafe {
            let id = (address as usize as *const u32).wrapping_byte_add(std::mem::offset_of!(Method, id));
            (id.read() == offset).then(|| &*(address as usize as *const Method))
        }
    }

    /// The method of a [number](Method::number), or None for a number of something else.
    pub fn method_numbered(&self, number: u32) -> Option<&Method> {
        self.method_at(self.base as u64 + u64::from(number))
    }

    /// The field of a name that [`Field::address`] gave to C code, or None for a number that cannot be one.
    pub fn field_at(&self, address: u64) -> Option<&Field> {
        self.data_at(address)?;
        // SAFETY: C code can only have the address of a field, or one of its own that is not in this range.
        Some(unsafe { &*(address as usize as *const Field) })
    }

    /// The offset of an address in the data of the runtime, where classes and their members are.
    fn data_at(&self, address: u64) -> Option<u32> {
        let offset = u32::try_from(address.checked_sub(self.base as u64)?).ok()?;
        // The classes of an app can lie between its files.
        let is_data =
            (META_START..HEAP_START).contains(&offset) || (FILES_START..CODE_START).contains(&offset);
        (offset.is_multiple_of(8) && is_data).then_some(offset)
    }

    /// The class behind a `java.lang.Class`, or None for another object.
    pub fn class_in(&self, object: Ref) -> Option<&Class> {
        let is_class = self.class_of_static(object.non_null()?).flags & flag::CLASS != 0;
        is_class.then(|| self.class_static(object))
    }
}

impl Method {
    /// The address that C code gets as the name of the method.
    pub fn address(&self) -> u64 {
        std::ptr::from_ref(self) as u64
    }
}

impl Field {
    /// The address that C code gets as the name of the field.
    pub fn address(&self) -> u64 {
        std::ptr::from_ref(self) as u64
    }
}
