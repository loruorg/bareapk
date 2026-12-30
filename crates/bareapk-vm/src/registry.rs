//! Native methods written in Rust.

use std::any::type_name;

use crate::class::{Class, Method, dotted};
use crate::hash::Map;
use crate::object::{JavaType, Ref};
use crate::{Env, Thrown};

type Call = unsafe extern "C" fn(*const (), &Env, &Method, *const u32) -> u64;

/// Code that runs when a native method is called.
pub struct NativeCode {
    call: Call,
    data: *const (),
    drop: unsafe fn(*const ()),
    /// Letters of the return type and the arguments. None if the code takes any arguments.
    shape: Option<(u8, Vec<u8>)>,
    name: &'static str,
}

// SAFETY: `data` is a function or closure that is `Send` and `Sync`.
unsafe impl Send for NativeCode {}
// SAFETY: as above.
unsafe impl Sync for NativeCode {}

impl Drop for NativeCode {
    fn drop(&mut self) {
        // SAFETY: `data` was made for `drop` by the constructor and is dropped once.
        unsafe { (self.drop)(self.data) }
    }
}

impl NativeCode {
    /// Offsets of the fields that machine code reads.
    pub(crate) const CALL: usize = std::mem::offset_of!(NativeCode, call);
    pub(crate) const DATA: usize = std::mem::offset_of!(NativeCode, data);

    /// Code for any signature. `f` gets the method and the raw arguments: one word for each 32 bits, `this` first.
    /// It returns the raw result, or an error after it has thrown.
    pub fn raw<F>(f: F) -> NativeCode
    where
        F: Fn(&Env, &Method, &[u32]) -> Result<u64, Thrown> + Send + Sync + 'static,
    {
        unsafe extern "C" fn call<F>(data: *const (), env: &Env, method: &Method, args: *const u32) -> u64
        where
            F: Fn(&Env, &Method, &[u32]) -> Result<u64, Thrown>,
        {
            // SAFETY: `data` is the `F` of this code, and the interpreter passes `ins` words.
            let (f, args) =
                unsafe { (&*data.cast::<F>(), std::slice::from_raw_parts(args, method.ins.into())) };
            f(env, method, args).unwrap_or(0)
        }
        NativeCode::new(f, call::<F>, None)
    }

    fn new<F>(f: F, call: Call, shape: Option<(u8, Vec<u8>)>) -> NativeCode {
        unsafe fn drop_box<F>(data: *const ()) {
            // SAFETY: `data` came from `Box::into_raw` with this type.
            drop(unsafe { Box::from_raw(data.cast_mut().cast::<F>()) });
        }
        let data = Box::into_raw(Box::new(f)).cast_const().cast();
        NativeCode { call, data, drop: drop_box::<F>, shape, name: type_name::<F>() }
    }

    /// # Safety
    /// `args` has the words that `method` takes, and `self` was checked against `method`.
    #[inline(always)]
    pub(crate) unsafe fn call(&self, env: &Env, method: &Method, args: *const u32) -> u64 {
        // SAFETY: passed on to the caller.
        unsafe { (self.call)(self.data, env, method, args) }
    }

    /// Compares the types of the Rust function with those of the method.
    pub(crate) fn check(&self, method: &Method) -> Result<(), String> {
        let Some((ret, args)) = &self.shape else { return Ok(()) };
        let mut want: Vec<u8> = method.shorty()[1..].to_vec();
        if !method.is_static() {
            want.insert(0, b'L');
        }
        // A function without a result fits a method that returns nothing, and the other way round it does not.
        if *args == want && *ret == method.shorty()[0] {
            return Ok(());
        }
        Err(format!(
            "the Rust function `{}` has the types {}({}), but {} has {}({})",
            self.name,
            *ret as char,
            String::from_utf8_lossy(args),
            method.full_name(),
            method.shorty()[0] as char,
            String::from_utf8_lossy(&want)
        ))
    }
}

/// A type that a native function can take.
pub trait Arg: Sized {
    /// The letter of the Java type. References have `L`.
    const LETTER: u8;
    /// Converts the raw value. It can throw, for example when a value must not be null.
    fn from_arg(env: &Env, raw: u64) -> Result<Self, Thrown>;
}

/// A type that a native function can return.
pub trait Ret {
    /// The letter of the Java type. References have `L`, and `()` has `V`.
    const LETTER: u8;
    /// Converts the value to its raw form. It can throw, for example when there is no memory for a string.
    fn into_raw(self, env: &Env) -> Result<u64, Thrown>;
}

macro_rules! plain {
    ($($t:ty)*) => {$(
        impl Arg for $t {
            const LETTER: u8 = <$t as JavaType>::LETTER;
            #[inline(always)]
            fn from_arg(_: &Env, raw: u64) -> Result<Self, Thrown> {
                Ok(<$t as JavaType>::from_raw(raw))
            }
        }
        impl Ret for $t {
            const LETTER: u8 = <$t as JavaType>::LETTER;
            #[inline(always)]
            fn into_raw(self, _: &Env) -> Result<u64, Thrown> {
                Ok(self.to_raw())
            }
        }
    )*};
}
plain!(bool i8 u16 i16 i32 i64 f32 f64 Ref);

impl Ret for () {
    const LETTER: u8 = b'V';
    #[inline(always)]
    fn into_raw(self, _: &Env) -> Result<u64, Thrown> {
        Ok(0)
    }
}

impl<T: Ret> Ret for Result<T, Thrown> {
    const LETTER: u8 = T::LETTER;
    #[inline(always)]
    fn into_raw(self, env: &Env) -> Result<u64, Thrown> {
        self.and_then(|v| v.into_raw(env))
    }
}

/// A `java.lang.String` that must not be null. Lone surrogates become U+FFFD.
impl Arg for String {
    const LETTER: u8 = b'L';
    fn from_arg(env: &Env, raw: u64) -> Result<Self, Thrown> {
        env.string(Ref::from_raw(raw))
    }
}

/// A `java.lang.String` that can be null.
impl Arg for Option<String> {
    const LETTER: u8 = b'L';
    fn from_arg(env: &Env, raw: u64) -> Result<Self, Thrown> {
        Ref::from_raw(raw).non_null().map(|r| env.string(r)).transpose()
    }
}

impl Ret for &str {
    const LETTER: u8 = b'L';
    fn into_raw(self, env: &Env) -> Result<u64, Thrown> {
        env.new_string(self).map(JavaType::to_raw)
    }
}

impl Ret for String {
    const LETTER: u8 = b'L';
    fn into_raw(self, env: &Env) -> Result<u64, Thrown> {
        self.as_str().into_raw(env)
    }
}

/// None is null.
impl Ret for Option<String> {
    const LETTER: u8 = b'L';
    fn into_raw(self, env: &Env) -> Result<u64, Thrown> {
        self.map_or(Ok(0), |s| s.into_raw(env))
    }
}

/// None is null.
impl Ret for Option<Ref> {
    const LETTER: u8 = b'L';
    fn into_raw(self, _: &Env) -> Result<u64, Thrown> {
        Ok(self.unwrap_or_default().to_raw())
    }
}

/// Functions and closures that can be a native method: `Fn(&Env, A, B, ...) -> R` with up to 14 arguments that are
/// [`Arg`] and a result that is [`Ret`]. For a method that is not static, the first argument is `this`.
pub trait IntoNative<Types> {
    fn into_native(self) -> NativeCode;
}

macro_rules! into_native {
    ($($a:ident)*) => {
        impl<F, R, $($a,)*> IntoNative<fn($($a,)*) -> R> for F
        where
            F: Fn(&Env, $($a,)*) -> R + Send + Sync + 'static,
            R: Ret,
            $($a: Arg,)*
        {
            fn into_native(self) -> NativeCode {
                #[allow(non_snake_case, unused_mut, unused_variables, unused_assignments)]
                unsafe extern "C" fn call<F, R, $($a,)*>(data: *const (), env: &Env, _: &Method, args: *const u32) -> u64
                where
                    F: Fn(&Env, $($a,)*) -> R,
                    R: Ret,
                    $($a: Arg,)*
                {
                    // SAFETY: `data` is the `F` of this code.
                    let f = unsafe { &*data.cast::<F>() };
                    let mut at = args;
                    $(
                        let wide = matches!($a::LETTER, b'J' | b'D');
                        // SAFETY: the types were compared with the method, and the caller passes all its words.
                        let raw = unsafe {
                            if wide { at.cast::<u64>().read_unaligned() } else { u64::from(at.read()) }
                        };
                        at = at.wrapping_add(1 + usize::from(wide));
                        let Ok($a) = $a::from_arg(env, raw) else { return 0 };
                    )*
                    f(env, $($a,)*).into_raw(env).unwrap_or(0)
                }
                NativeCode::new(self, call::<F, R, $($a,)*>, Some((R::LETTER, vec![$($a::LETTER,)*])))
            }
        }
    };
}
into_native!();
into_native!(A);
into_native!(A B);
into_native!(A B C);
into_native!(A B C D);
into_native!(A B C D E);
into_native!(A B C D E G);
into_native!(A B C D E G H);
into_native!(A B C D E G H I);
into_native!(A B C D E G H I J);
into_native!(A B C D E G H I J K);
into_native!(A B C D E G H I J K L);
into_native!(A B C D E G H I J K L M);
into_native!(A B C D E G H I J K L M N);
into_native!(A B C D E G H I J K L M N O);

pub(crate) struct Entry {
    pub name: &'static str,
    pub descriptor: &'static str,
    pub code: &'static NativeCode,
}

/// All native methods of a runtime. Each crate with natives adds its own before the runtime starts.
///
/// ```
/// use bareapk_vm::{Env, Ref, Registry};
///
/// fn uptime_millis(_env: &Env) -> i64 { 42 }
/// fn length(env: &Env, _this: Ref, text: String) -> i32 { text.len() as i32 }
///
/// fn register(reg: &mut Registry) {
///     reg.class("com/example/Clock")
///         .method("uptimeMillis", "()J", uptime_millis)
///         .method("length", "(Ljava/lang/String;)I", length);
/// }
/// ```
#[derive(Default)]
pub struct Registry {
    classes: Map<Vec<u8>, Vec<Entry>>,
}

/// The natives of one class, while they are written down.
pub struct ClassNatives<'a> {
    entries: &'a mut Vec<Entry>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    /// Starts or continues the list of a class. `name` has slashes: `android/os/Parcel`.
    pub fn class(&mut self, name: &str) -> ClassNatives<'_> {
        ClassNatives { entries: self.classes.entry(crate::class::loader::descriptor_of(name)).or_default() }
    }

    pub(crate) fn find(&self, descriptor: &[u8]) -> Option<&[Entry]> {
        self.classes.get(descriptor).map(Vec::as_slice)
    }

    /// Compares every entry with the classes of the platform. Returns one line for each entry that has no method, or
    /// whose types differ. Tests of a crate with natives call this, so a typing error shows at once.
    pub fn check(env: &Env) -> Vec<String> {
        let mut wrong = Vec::new();
        for (descriptor, entries) in &env.vm().registry().classes {
            let class = match env.load(env.vm().boot_loader(), descriptor) {
                Ok(Some(c)) => c,
                Ok(None) => {
                    wrong.push(format!("{}: no such class", dotted(descriptor)));
                    continue;
                }
                Err(t) => {
                    wrong.push(format!("{}: {}", dotted(descriptor), env.describe(env.catch(t))));
                    continue;
                }
            };
            for e in entries {
                match class.find_own_method(e.name, e.descriptor) {
                    None => {
                        wrong.push(format!("{}.{}{}: no such method", class.name(), e.name, e.descriptor))
                    }
                    Some(m) => wrong.extend(e.code.check(m).err()),
                }
            }
        }
        wrong.sort();
        wrong
    }

    /// Native methods of `class` that nobody has written.
    pub fn missing(class: &Class) -> Vec<String> {
        let missing =
            |m: &&Method| m.is_native() && m.native.load(std::sync::atomic::Ordering::Relaxed).is_null();
        class.declared_methods().iter().filter(missing).map(Method::full_name).collect()
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        for e in self.classes.values().flatten() {
            // SAFETY: the entry owns the leaked box, and the runtime that used it is gone.
            drop(unsafe { Box::from_raw(std::ptr::from_ref(e.code).cast_mut()) });
        }
    }
}

impl ClassNatives<'_> {
    fn add(&mut self, name: &'static str, descriptor: &'static str, code: NativeCode) -> &mut Self {
        let code = Box::leak(Box::new(code));
        if let Some(old) = self.entries.iter_mut().find(|e| e.name == name && e.descriptor == descriptor) {
            let before = std::mem::replace(old, Entry { name, descriptor, code });
            // SAFETY: the entry owned the leaked box, and the runtime has not started.
            drop(unsafe { Box::from_raw(std::ptr::from_ref(before.code).cast_mut()) });
        } else {
            self.entries.push(Entry { name, descriptor, code });
        }
        self
    }

    /// Adds the code of a native method. `descriptor` is that of the DEX file: `(ILjava/lang/String;)V`.
    /// A later entry for the same method replaces an earlier one.
    pub fn method<T>(
        &mut self,
        name: &'static str,
        descriptor: &'static str,
        f: impl IntoNative<T>,
    ) -> &mut Self {
        self.add(name, descriptor, f.into_native())
    }

    /// Puts Rust code in the place of a method that has code in the DEX file. It does the same as
    /// [`method`](Self::method), and says to the reader that there is something to replace.
    pub fn replace<T>(
        &mut self,
        name: &'static str,
        descriptor: &'static str,
        f: impl IntoNative<T>,
    ) -> &mut Self {
        self.add(name, descriptor, f.into_native())
    }

    /// Adds code that takes the raw arguments, for methods whose types [`IntoNative`] cannot say.
    pub fn raw(&mut self, name: &'static str, descriptor: &'static str, code: NativeCode) -> &mut Self {
        self.add(name, descriptor, code)
    }
}
