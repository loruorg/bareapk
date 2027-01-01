//! Native methods written in Rust.

use std::any::type_name;
use std::collections::BTreeSet;
use std::ops::Range;

use crate::class::{Class, Field, Method, dotted};
use crate::hash::{self, Map};
use crate::object::{JavaType, Ref};
use crate::{Env, Thrown};

type Call = unsafe extern "C" fn(*const (), &Env, &Method, *const u32) -> u64;

/// Code that runs when a native method is called.
pub struct NativeCode {
    call: Call,
    data: *const (),
    /// There are some thousand of these in each session, and most are never called. So what is rarely asked for is code.
    facts: fn() -> Facts,
}

struct Facts {
    drop: unsafe fn(*const ()),
    /// Letters of the return type and the arguments. None if the code takes any arguments.
    shape: Option<(u8, &'static [u8])>,
    name: &'static str,
}

// SAFETY: `data` is a function or closure that is `Send` and `Sync`.
unsafe impl Send for NativeCode {}
// SAFETY: as above.
unsafe impl Sync for NativeCode {}

impl Drop for NativeCode {
    fn drop(&mut self) {
        // SAFETY: `data` was made for `drop` by the constructor and is dropped once.
        unsafe { ((self.facts)().drop)(self.data) }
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
            let _scope = env.fresh.begin(true);
            f(env, method, args).unwrap_or(0)
        }
        let data = Box::into_raw(Box::new(f)).cast_const().cast();
        NativeCode { call: call::<F>, data, facts: facts::<F, Any> }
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
        let Facts { shape: Some((ret, args)), name, .. } = (self.facts)() else { return Ok(()) };
        let mut want: Vec<u8> = method.shorty()[1..].to_vec();
        if !method.is_static() {
            want.insert(0, b'L');
        }
        // A function without a result fits a method that returns nothing, and the other way round it does not.
        if args == want && ret == method.shorty()[0] {
            return Ok(());
        }
        Err(format!(
            "the Rust function `{}` has the types {}({}), but {} has {}({})",
            name,
            ret as char,
            String::from_utf8_lossy(args),
            method.full_name(),
            method.shorty()[0] as char,
            String::from_utf8_lossy(&want)
        ))
    }
}

/// The letters of a function's types.
trait Shape {
    const LETTERS: Option<(u8, &'static [u8])>;
}

/// The shape of code that takes any arguments.
struct Any;

impl Shape for Any {
    const LETTERS: Option<(u8, &'static [u8])> = None;
}

/// `F` is what `data` points to.
fn facts<F, S: Shape>() -> Facts {
    unsafe fn drop_box<F>(data: *const ()) {
        // SAFETY: `data` came from `Box::into_raw` with this type.
        drop(unsafe { Box::from_raw(data.cast_mut().cast::<F>()) });
    }
    Facts { drop: drop_box::<F>, shape: S::LETTERS, name: type_name::<F>() }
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
        impl<R: Ret, $($a: Arg,)*> Shape for fn($($a,)*) -> R {
            const LETTERS: Option<(u8, &'static [u8])> = Some((R::LETTER, &[$($a::LETTER,)*]));
        }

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
                    let _scope = env.fresh.begin(true);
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
                let data = Box::into_raw(Box::new(self)).cast_const().cast();
                NativeCode { call: call::<F, R, $($a,)*>, data, facts: facts::<F, fn($($a,)*) -> R> }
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
    code: NativeCode,
    pub ahead: Ahead,
}

/// What a native may do while a start image is made.
#[derive(Clone, Copy)]
pub(crate) enum Ahead {
    /// It stops the static initializer that calls it.
    No,
    /// See [`ClassNatives::ahead`].
    Runs,
    /// See [`ClassNatives::ahead_again`].
    RunsAgain,
    /// See [`ClassNatives::ahead_if`].
    RunsIf(Needs),
}

/// Says what a call with these raw arguments needs of a session. None if it is the same in all.
pub type Needs = fn(&Env, &[u32]) -> Option<String>;

impl Env {
    /// The text of a raw argument, for [`Needs`]. None if it is no string.
    pub fn text_of_argument(&self, args: &[u32], at: usize) -> Option<String> {
        let word = args.get(at).copied().filter(|w| self.vm().heap().is_object(*w))?;
        let object = Ref::from_offset(word);
        self.class_of(object).is_string().then(|| self.text(object).to_string())
    }
}

impl Ahead {
    fn number(self) -> u64 {
        match self {
            Ahead::No => 0,
            Ahead::Runs => 1,
            Ahead::RunsAgain => 2,
            Ahead::RunsIf(_) => 3,
        }
    }
}

impl Entry {
    /// The code. The runtime has its registry as long as anything can call natives, and the lists do not change any more.
    pub fn code(&self) -> &'static NativeCode {
        // SAFETY: see above.
        unsafe { &*std::ptr::from_ref(&self.code) }
    }

    pub fn is_for(&self, m: &Method) -> bool {
        let types = || hash::add(hash::START, self.descriptor.as_bytes());
        self.name.as_bytes() == m.name_bytes() && m.hash == hash::method(self.name.as_bytes(), types())
    }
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
    /// Descriptors of the classes with [`ClassNatives::starts_aside`].
    aside: BTreeSet<Vec<u8>>,
    shown: Shown,
}

/// What has to be done before an app reads a number of this object. See [`ClassNatives::shown`].
pub type Show = fn(&Env, Ref) -> Result<(), Thrown>;

/// By the descriptor of the class.
type Shown = Map<Vec<u8>, (&'static str, Show)>;

/// The natives of one class, while they are written down.
pub struct ClassNatives<'a> {
    entries: &'a mut Vec<Entry>,
    aside: &'a mut BTreeSet<Vec<u8>>,
    shown: &'a mut Shown,
    descriptor: Vec<u8>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    /// Starts or continues the list of a class. `name` has slashes: `android/os/Parcel`.
    pub fn class(&mut self, name: &str) -> ClassNatives<'_> {
        let descriptor = crate::class::loader::descriptor_of(name);
        let entries = self.classes.entry(descriptor.clone()).or_default();
        ClassNatives { entries, aside: &mut self.aside, shown: &mut self.shown, descriptor }
    }

    /// Compares every entry with the classes of the platform. Returns one line for each entry that has no method, or
    /// whose types differ. Tests of a crate with natives call this, so a typing error shows at once.
    pub fn check(env: &Env) -> Vec<String> {
        let mut wrong = Vec::new();
        for (descriptor, entries) in env.vm().natives().all() {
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
                    Some(m) => wrong.extend(e.code().check(m).err()),
                }
            }
        }
        wrong.sort();
        wrong
    }

    /// Native methods of `class` that nobody has written.
    pub fn missing(class: &Class) -> Vec<String> {
        let missing = |m: &&Method| m.is_native() && m.native().is_none();
        class.declared_methods().iter().filter(missing).map(Method::full_name).collect()
    }
}

/// The natives of a runtime that has started. A session seldom looks at them, so they lie together and can be packed.
pub struct Natives {
    /// The names of the classes, one after the other.
    names: Box<[u8]>,
    /// In the order of their names.
    classes: Box<[Row]>,
    entries: Box<[Entry]>,
    /// As in [`Registry`].
    aside: BTreeSet<Vec<u8>>,
    shown: Shown,
    /// See [`digest`](Self::digest).
    digest: u64,
}

/// Where the name of a class and its natives are.
struct Row {
    name: Range<u32>,
    entries: Range<u32>,
}

impl From<Registry> for Natives {
    fn from(registry: Registry) -> Natives {
        let mut lists: Vec<_> = registry.classes.into_iter().collect();
        lists.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut names = Vec::new();
        let mut entries = Vec::with_capacity(lists.iter().map(|(_, list)| list.len()).sum());
        let add = |(name, list): (Vec<u8>, Vec<Entry>)| {
            let (first, start) = (names.len() as u32, entries.len() as u32);
            names.extend(name);
            entries.extend(list);
            Row { name: first..names.len() as u32, entries: start..entries.len() as u32 }
        };
        let classes = lists.into_iter().map(add).collect();
        let (names, entries) = (names.into(), entries.into());
        let mut natives =
            Natives { names, classes, entries, aside: registry.aside, shown: registry.shown, digest: 0 };
        natives.digest = natives.sum();
        natives
    }
}

impl Natives {
    fn name(&self, row: &Row) -> &[u8] {
        &self.names[row.name.start as usize..row.name.end as usize]
    }

    fn list(&self, row: &Row) -> &[Entry] {
        &self.entries[row.entries.start as usize..row.entries.end as usize]
    }

    /// Each class with its natives.
    fn all(&self) -> impl Iterator<Item = (&[u8], &[Entry])> {
        self.classes.iter().map(|row| (self.name(row), self.list(row)))
    }

    pub(crate) fn find(&self, descriptor: &[u8]) -> Option<&[Entry]> {
        let found = self.classes.binary_search_by(|row| self.name(row).cmp(descriptor)).ok()?;
        Some(self.list(&self.classes[found]))
    }

    pub(crate) fn is_aside(&self, descriptor: &[u8]) -> bool {
        self.aside.contains(descriptor)
    }

    /// What to do before an app reads this field of the boot class path by reflection.
    pub(crate) fn show_of(&self, f: &Field) -> Option<Show> {
        let (name, show) = self.shown.get(f.class().desc())?;
        (f.class().loader().is_boot() && f.name() == *name).then_some(*show)
    }

    /// The entry for a method of the boot class path.
    pub(crate) fn entry_of(&self, m: &Method) -> Option<&Entry> {
        if !m.class().loader().is_boot() {
            return None;
        }
        self.find(m.class().desc())?.iter().rev().find(|e| e.is_for(m))
    }

    /// A number that changes with the names of the natives and their marks, but not with their order.
    pub(crate) fn digest(&self) -> u64 {
        self.digest
    }

    fn sum(&self) -> u64 {
        let mut sum = 0u64;
        for class in &self.aside {
            sum = sum.wrapping_add(u64::from(hash::add(hash::START, class)) << 32);
        }
        for (class, entries) in self.all() {
            let class = hash::add(hash::START, class);
            for e in entries {
                let name = hash::add(hash::add(class, e.name.as_bytes()), e.descriptor.as_bytes());
                let one = u64::from(name) << 2 | e.ahead.number();
                sum = sum.wrapping_add(one.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            }
        }
        sum
    }

    /// Start and length of the pages that have nothing but entries. Only threads in managed code and the compiler read them.
    pub(crate) fn pages(&self) -> Option<(usize, usize)> {
        let page = bareapk_mem::page_size();
        let bytes = self.entries.as_ptr_range();
        let (start, end) = ((bytes.start as usize).next_multiple_of(page), bytes.end as usize / page * page);
        (start < end).then(|| (start, end - start))
    }
}

impl ClassNatives<'_> {
    /// Later entries count, so nobody looks here for an earlier one with the same name.
    fn add(&mut self, name: &'static str, descriptor: &'static str, code: NativeCode) -> &mut Self {
        self.entries.push(Entry { name, descriptor, code, ahead: Ahead::No });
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

    /// Says that these natives, which were added before, may run while a start image is made. Their results stay in the image,
    /// so this is only for natives that give the same answer in each session, change nothing outside of the Java heap, and
    /// keep nothing. Without names it is true for all that the class has so far.
    ///
    /// # Panics
    /// If the class has no native with one of the names. That is a typing error.
    pub fn ahead(&mut self, names: &[&str]) -> &mut Self {
        self.mark(names, Ahead::Runs)
    }

    /// The same for natives that make an object of the host and return its number, or change such an object. Each session does
    /// the calls of the maker again, in the same order and before anything else, and must get the same results. So they need
    /// nothing that a session adds after its start.
    ///
    /// # Panics
    /// As [`ahead`](Self::ahead).
    pub fn ahead_again(&mut self, names: &[&str]) -> &mut Self {
        self.mark(names, Ahead::RunsAgain)
    }

    /// The same for natives that may run with some arguments only. `needs` looks at the raw arguments, `this` first.
    ///
    /// # Panics
    /// As [`ahead`](Self::ahead).
    pub fn ahead_if(&mut self, names: &[&str], needs: Needs) -> &mut Self {
        self.mark(names, Ahead::RunsIf(needs))
    }

    /// Says that the static initializer of the class has the same result in each session, although it asks for the language,
    /// files or other things of the session. So it runs while a start image is made, and may call all natives.
    pub fn starts_aside(&mut self) -> &mut Self {
        self.aside.insert(self.descriptor.clone());
        self
    }

    /// Says that libraries of apps use the number in this `long` field, which they read by reflection, as an address. Before such
    /// a read, `show` can change the number of the object. Nobody pays for it in the other objects.
    pub fn shown(&mut self, field: &'static str, show: Show) -> &mut Self {
        self.shown.insert(self.descriptor.clone(), (field, show));
        self
    }

    fn mark(&mut self, names: &[&str], ahead: Ahead) -> &mut Self {
        for name in names {
            assert!(self.entries.iter().any(|e| e.name == *name), "no native method {name} was added before");
        }
        for e in self.entries.iter_mut().filter(|e| names.is_empty() || names.contains(&e.name)) {
            e.ahead = ahead;
        }
        self
    }

    /// Adds code that takes the raw arguments, for methods whose types [`IntoNative`] cannot say.
    pub fn raw(&mut self, name: &'static str, descriptor: &'static str, code: NativeCode) -> &mut Self {
        self.add(name, descriptor, code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natives_are_found_by_class() {
        let make = |classes: &[&str]| {
            let mut registry = Registry::new();
            for class in classes {
                registry
                    .class(class)
                    .method("one", "()I", |_: &Env| 1i32)
                    .method("two", "()I", |_: &Env| 2i32);
            }
            // The list of a class can go on.
            registry.class("b/B").method("one", "()I", |_: &Env| 3i32);
            Natives::from(registry)
        };
        let natives = make(&["c/C", "a/A", "b/B"]);
        let names = |class: &[u8]| {
            let list = natives.find(class).unwrap_or_default();
            list.iter().map(|e| e.name).collect::<Vec<_>>()
        };
        assert_eq!(names(b"La/A;"), ["one", "two"]);
        assert_eq!(names(b"Lb/B;"), ["one", "two", "one"]);
        assert_eq!(names(b"Lc/C;"), ["one", "two"]);
        assert_eq!([names(b"La/B;"), names(b"")], [[""; 0]; 2]);
        assert_eq!(natives.all().map(|(name, _)| name).collect::<Vec<_>>(), [b"La/A;", b"Lb/B;", b"Lc/C;"]);
        assert_eq!(natives.digest(), make(&["b/B", "c/C", "a/A"]).digest());
        assert_ne!(natives.digest(), make(&["b/B", "a/A"]).digest());
        assert_eq!(natives.pages(), None, "the list is too short");
        let many: Vec<String> = (0..500).map(|n| format!("p/C{n}")).collect();
        let (start, len) = make(&many.iter().map(String::as_str).collect::<Vec<_>>()).pages().unwrap();
        let page = bareapk_mem::page_size();
        assert!(
            start.is_multiple_of(page)
                && len.is_multiple_of(page)
                && len > 1000 * size_of::<Entry>() - 2 * page
        );
    }
}
