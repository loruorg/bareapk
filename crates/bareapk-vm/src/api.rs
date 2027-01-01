//! Using Java from Rust: classes, objects, fields and calls.

use std::marker::PhantomData;
use std::sync::atomic::Ordering;

use crate::class::loader::descriptor_of;
use crate::class::{Class, Field, Method, dotted};
use crate::object::{JavaType, Ref};
use crate::{Env, Thrown};

/// A tuple of arguments for a Java method: `()`, `(1,)`, `(object, 2i64, true)`. The elements are the types that
/// implement [`JavaType`], and they must match the method's descriptor.
pub trait Args {
    #[doc(hidden)]
    fn put(&self, words: &mut Words);
}

/// The most words that a call from Rust can have.
const MAX_WORDS: usize = 32;

#[doc(hidden)]
pub struct Words {
    words: [u32; MAX_WORDS],
    len: usize,
    letters: [u8; 16],
    count: usize,
}

impl Words {
    fn new() -> Words {
        Words { words: [0; MAX_WORDS], len: 0, letters: [0; 16], count: 0 }
    }

    fn push<T: JavaType>(&mut self, value: T) {
        let raw = value.to_raw();
        self.words[self.len] = raw as u32;
        self.len += 1;
        if T::SHIFT == 3 {
            self.words[self.len] = (raw >> 32) as u32;
            self.len += 1;
        }
        self.letters[self.count] = T::LETTER;
        self.count += 1;
    }
}

macro_rules! args {
    ($($t:ident $i:tt),*) => {
        impl<$($t: JavaType),*> Args for ($($t,)*) {
            #[allow(unused_variables)]
            fn put(&self, words: &mut Words) {
                $(words.push(self.$i);)*
            }
        }
    };
}
args!();
args!(A 0);
args!(A 0, B 1);
args!(A 0, B 1, C 2);
args!(A 0, B 1, C 2, D 3);
args!(A 0, B 1, C 2, D 3, E 4);
args!(A 0, B 1, C 2, D 3, E 4, F 5);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11, M 12);
args!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11, M 12, N 13);

/// Arguments of one type, as many as the method has. What is too long for a call does not match the method.
impl<T: JavaType> Args for &[T] {
    fn put(&self, words: &mut Words) {
        self.iter().take(15).for_each(|v| words.push(*v));
    }
}

/// What a call from Rust can give back: `()` or a [`JavaType`].
pub trait Outcome: Sized {
    #[doc(hidden)]
    const RETURNS: u8;
    #[doc(hidden)]
    fn from_result(raw: u64) -> Self;
}

impl Outcome for () {
    const RETURNS: u8 = b'V';
    fn from_result(_: u64) {}
}

impl<T: JavaType> Outcome for T {
    const RETURNS: u8 = T::LETTER;
    fn from_result(raw: u64) -> T {
        T::from_raw(raw)
    }
}

/// A field that was looked up once. It can be stored anywhere, for example in an
/// [extension](crate::Vm::extension), and used with the runtime that it came from.
pub struct FieldId<T> {
    vm: u64,
    offset: u32,
    /// The class of a static field, else zero.
    holder: u32,
    volatile: bool,
    _type: PhantomData<fn() -> T>,
}

impl<T> Clone for FieldId<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for FieldId<T> {}

/// A method that was looked up once, like [`FieldId`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct MethodId {
    vm: u64,
    offset: u32,
}

impl Env {
    // --- Classes ---

    pub(crate) fn find_class_static(&self, name: &str) -> Result<&'static Class, Thrown> {
        let descriptor = descriptor_of(name);
        match self.load(self.vm().boot_loader(), &descriptor)? {
            Some(c) => Ok(c),
            None => Err(self.no_class(&descriptor, None)),
        }
    }

    /// Finds a class of the platform. The name has slashes: `java/lang/String`, `[I`, `[Ljava/lang/String;`.
    pub fn find_class(&self, name: &str) -> Result<&Class, Thrown> {
        self.find_class_static(name)
    }

    /// Finds a class as a `java.lang.ClassLoader` sees it. Null stands for the boot loader.
    pub fn find_class_in(&self, loader: Ref, name: &str) -> Result<&Class, Thrown> {
        let descriptor = descriptor_of(name);
        let loader = self.loader_of_object(loader)?;
        match self.load(loader, &descriptor)? {
            Some(c) => Ok(c),
            None => Err(self.throw("java/lang/ClassNotFoundException", &dotted(&descriptor))),
        }
    }

    // --- Objects ---

    /// Makes an object and calls a constructor: `env.new_object("java/lang/Integer", "(I)V", (5,))`.
    pub fn new_object(&self, class: &str, descriptor: &str, args: impl Args) -> Result<Ref, Thrown> {
        let class = self.find_class_static(class)?;
        self.new_object_of(class, descriptor, args)
    }

    /// Makes an object of a class that is known already.
    pub fn new_object_of(&self, class: &Class, descriptor: &str, args: impl Args) -> Result<Ref, Thrown> {
        let class = self.keep_class(class);
        let Some(init) = class.find_own_method("<init>", descriptor) else {
            return Err(self.no_method(class, "<init>", descriptor));
        };
        let object = self.alloc_object(class)?;
        self.invoke::<()>(init, object, args)?;
        Ok(object)
    }

    fn no_method(&self, class: &Class, name: &str, descriptor: &str) -> Thrown {
        self.throw("java/lang/NoSuchMethodError", &format!("{}.{name}{descriptor}", class.name()))
    }

    // --- Calls ---

    /// Calls a method of an object, as Java code does it: the code depends on the class of the object.
    ///
    /// ```no_run
    /// # fn f(env: &bareapk_vm::Env, list: bareapk_vm::Ref) -> Result<(), bareapk_vm::Thrown> {
    /// let size: i32 = env.call(list, "size", "()I", ())?;
    /// env.call::<()>(list, "clear", "()V", ())?;
    /// # Ok(()) }
    /// ```
    pub fn call<R: Outcome>(
        &self,
        object: Ref,
        name: &str,
        descriptor: &str,
        args: impl Args,
    ) -> Result<R, Thrown> {
        if object.is_null() {
            let text = format!("Attempt to invoke '{name}{descriptor}' on a null object reference");
            return Err(self.throw("java/lang/NullPointerException", &text));
        }
        let class = self.class_of_static(object);
        let found = class.of_platform().find_method(name, descriptor);
        match found.or_else(|| class.find_method(name, descriptor)) {
            Some(m) => self.invoke(m, object, args),
            None => Err(self.no_method(class, name, descriptor)),
        }
    }

    /// Calls a static method of a platform class.
    pub fn call_static<R: Outcome>(
        &self,
        class: &str,
        name: &str,
        descriptor: &str,
        args: impl Args,
    ) -> Result<R, Thrown> {
        let class = self.find_class_static(class)?;
        match class.find_method(name, descriptor) {
            Some(m) => self.invoke(m, Ref::NULL, args),
            None => Err(self.no_method(class, name, descriptor)),
        }
    }

    /// Calls a method. A virtual method is looked up in the class of `this`. For a static one, `this` is not used.
    pub fn invoke<R: Outcome>(&self, method: &Method, this: Ref, args: impl Args) -> Result<R, Thrown> {
        self.invoke_as(method, this, args, false)
    }

    /// Calls this method and no other that a class below has in its place, as `super.method()` does.
    pub fn invoke_exact<R: Outcome>(&self, method: &Method, this: Ref, args: impl Args) -> Result<R, Thrown> {
        self.invoke_as(method, this, args, true)
    }

    fn invoke_as<R: Outcome>(
        &self,
        method: &Method,
        this: Ref,
        args: impl Args,
        is_exact: bool,
    ) -> Result<R, Thrown> {
        let mut words = Words::new();
        let method = self.keep_method(method);
        if !method.is_static() {
            words.push(this);
        }
        args.put(&mut words);
        let skip = usize::from(!method.is_static());
        if words.letters[skip..words.count] != method.letters()[1..] || R::RETURNS != method.letters()[0] {
            let text = format!(
                "Rust code calls {} with the types ({}){}",
                method.full_name(),
                String::from_utf8_lossy(&words.letters[skip..words.count]),
                R::RETURNS as char
            );
            return Err(self.throw("java/lang/InternalError", &text));
        }
        let target = if method.is_static() {
            self.initialize(method.class_static())?;
            method
        } else {
            if this.is_null() {
                let text = format!("Attempt to invoke '{}' on a null object reference", method.full_name());
                return Err(self.throw("java/lang/NullPointerException", &text));
            }
            if is_exact { method } else { self.class_of_static(this).select(method) }
        };
        self.invoke_raw(target, &words.words[..words.len]).map(R::from_result)
    }

    /// Calls a virtual method of the runtime's own list with raw arguments.
    pub(crate) fn call_method<R: Outcome>(
        &self,
        this: Ref,
        method: &'static Method,
        args: &[u32],
    ) -> Result<R, Thrown> {
        let target = self.class_of_static(this).select(method);
        let words = [&[this.offset()], args].concat();
        self.invoke_raw(target, &words).map(R::from_result)
    }

    /// Looks a method up in a class, its superclasses and its interfaces.
    pub fn method<'a>(&self, class: &'a Class, name: &str, descriptor: &str) -> Result<&'a Method, Thrown> {
        let class = self.keep_class(class);
        class.find_method(name, descriptor).ok_or_else(|| self.no_method(class, name, descriptor))
    }

    /// A name for a method that can be stored.
    pub fn method_id(&self, method: &Method) -> MethodId {
        MethodId { vm: self.vm().id, offset: method.id }
    }

    /// The method of a stored name.
    ///
    /// # Panics
    /// If the name comes from another runtime.
    pub fn method_of(&self, id: MethodId) -> &Method {
        assert_eq!(id.vm, self.vm().id, "the method belongs to another runtime");
        // SAFETY: the offset came from a method of this runtime, and methods stay where they are.
        unsafe { &*self.at(id.offset).cast::<Method>() }
    }

    // --- Fields ---

    /// Reads a field of an object: `env.field::<i32>(fd, "descriptor")`. Private fields are fine.
    pub fn field<T: JavaType>(&self, object: Ref, name: &str) -> Result<T, Thrown> {
        let f = self.instance_field(object, name, T::LETTER)?;
        Ok(self.load_at(object, f.offset, order(f)))
    }

    pub fn set_field<T: JavaType>(&self, object: Ref, name: &str, value: T) -> Result<(), Thrown> {
        let f = self.instance_field(object, name, T::LETTER)?;
        self.check_store(f, value)?;
        self.store_at(object, f.offset, value, store_order(f));
        Ok(())
    }

    /// If the class of an object has a field with this name that belongs to each object. Versions of the platform differ in that.
    pub fn has_field(&self, object: Ref, name: &str) -> bool {
        let of_object = |f: &Field| !f.is_static();
        !object.is_null() && self.class_of_static(object).find_field_named(name, &of_object).is_some()
    }

    fn instance_field(&self, object: Ref, name: &str, letter: u8) -> Result<&'static Field, Thrown> {
        if object.is_null() {
            let text = format!("Attempt to use field '{name}' on a null object reference");
            return Err(self.throw("java/lang/NullPointerException", &text));
        }
        self.field_named(self.class_of_static(object), name, letter, false)
    }

    /// A value from Rust code can have a wrong class. Java code relies on the types of fields, so this is checked.
    fn check_store<T: JavaType>(&self, f: &'static Field, value: T) -> Result<(), Thrown> {
        if T::LETTER != b'L' || value.to_raw() == 0 {
            return Ok(());
        }
        let class = self.class_of_static(Ref::from_raw(value.to_raw()));
        let loader = f.class_static().loader();
        match self.load(loader, f.descriptor())? {
            Some(want) if !class.is_subclass_of(want) => {
                let text = format!("Rust code stores a {} into {f:?} of type {}", class.name(), want.name());
                Err(self.throw("java/lang/ClassCastException", &text))
            }
            _ => Ok(()),
        }
    }

    /// Reads a static field of a platform class.
    pub fn static_field<T: JavaType>(&self, class: &str, name: &str) -> Result<T, Thrown> {
        let class = self.find_class_static(class)?;
        let f = self.field_named(class, name, T::LETTER, true)?;
        let holder = f.class_static();
        self.initialize(holder)?;
        Ok(self.load_at(holder.object(), f.offset, order(f)))
    }

    pub fn set_static_field<T: JavaType>(&self, class: &str, name: &str, value: T) -> Result<(), Thrown> {
        let class = self.find_class_static(class)?;
        let f = self.field_named(class, name, T::LETTER, true)?;
        let holder = f.class_static();
        self.initialize(holder)?;
        self.check_store(f, value)?;
        self.store_at(holder.object(), f.offset, value, store_order(f));
        Ok(())
    }

    /// Runs the static initializer of a platform class once more, because what it reads is different now. A class that has not
    /// started yet stays as it is.
    pub fn start_again(&self, class: &str) -> Result<(), Thrown> {
        let class = self.find_class_static(class)?;
        match class.find_own_method("<clinit>", "()V").filter(|_| class.is_initialized()) {
            Some(initializer) => self.invoke_raw(initializer, &[]).map(drop),
            None => Ok(()),
        }
    }

    /// Looks a field up once, for code that reads or writes it often.
    pub fn field_id<T: JavaType>(&self, class: &Class, name: &str) -> Result<FieldId<T>, Thrown> {
        let class = self.keep_class(class);
        let f = self.field_named(class, name, T::LETTER, false)?;
        Ok(FieldId {
            vm: self.vm().id,
            offset: f.offset,
            holder: 0,
            volatile: f.is_volatile(),
            _type: PhantomData,
        })
    }

    /// Like [`field_id`](Self::field_id) for a static field. Runs the static initializer of its class.
    pub fn static_field_id<T: JavaType>(&self, class: &Class, name: &str) -> Result<FieldId<T>, Thrown> {
        let f = self.field_named(self.keep_class(class), name, T::LETTER, true)?;
        let holder = f.class_static();
        self.initialize(holder)?;
        let holder = holder.object().offset();
        Ok(FieldId {
            vm: self.vm().id,
            offset: f.offset,
            holder,
            volatile: f.is_volatile(),
            _type: PhantomData,
        })
    }

    fn field_place<T>(&self, object: Ref, id: FieldId<T>) -> Ref {
        assert_eq!(id.vm, self.vm().id, "the field belongs to another runtime");
        if id.holder != 0 {
            return Ref::from_offset(id.holder);
        }
        self.check_place(object, id.offset);
        object
    }

    /// Reads a field that was looked up before. `object` is not used for a static field.
    ///
    /// # Panics
    /// If `object` is null or too small for the field.
    #[inline]
    pub fn get<T: JavaType>(&self, object: Ref, id: FieldId<T>) -> T {
        let order = if id.volatile { Ordering::SeqCst } else { Ordering::Relaxed };
        self.load_at(self.field_place(object, id), id.offset, order)
    }

    /// Writes a field that was looked up before. A reference must have the type of the field.
    ///
    /// # Panics
    /// If `object` is null or too small for the field.
    #[inline]
    pub fn set<T: JavaType>(&self, object: Ref, id: FieldId<T>, value: T) {
        let order = if id.volatile { Ordering::SeqCst } else { Ordering::Relaxed };
        self.store_at(self.field_place(object, id), id.offset, value, order);
    }
}

pub(crate) fn order(f: &Field) -> Ordering {
    if f.is_volatile() { Ordering::SeqCst } else { Ordering::Relaxed }
}

pub(crate) fn store_order(f: &Field) -> Ordering {
    order(f)
}
