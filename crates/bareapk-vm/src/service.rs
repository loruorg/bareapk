//! System services as Rust types: each method of an interface goes to a Rust function with typed arguments.

use std::sync::Arc;

use crate::class::synth::{ClassSpec, Dispatch, Invocation};
use crate::object::{Ref, Value};
use crate::registry::{Arg, Ret};
use crate::{Class, Env, Method, Thrown};

pub(crate) type Code<T> = Box<dyn Fn(&T, &Env, &Invocation<'_>) -> Result<u64, Thrown> + Send + Sync>;

pub(crate) struct Bound<T> {
    pub name: &'static str,
    pub returns: u8,
    pub takes: Vec<u8>,
    pub code: Code<T>,
}

/// Functions that can serve a method: `Fn(&T, &Env, A, B, ...) -> R` with up to 16 arguments.
pub trait ServiceFn<T, Types> {
    #[doc(hidden)]
    fn letters() -> (u8, Vec<u8>);
    #[doc(hidden)]
    fn into_code(self) -> Code<T>;
}

macro_rules! service_fn {
    ($($a:ident $i:tt)*) => {
        impl<T, F, R, $($a,)*> ServiceFn<T, fn($($a,)*) -> R> for F
        where
            F: Fn(&T, &Env, $($a,)*) -> R + Send + Sync + 'static,
            R: Ret,
            $($a: Arg,)*
        {
            fn letters() -> (u8, Vec<u8>) {
                (R::LETTER, vec![$($a::LETTER,)*])
            }
            fn into_code(self) -> Code<T> {
                #[allow(unused_variables)]
                Box::new(move |service, env, call| self(service, env, $(call.get::<$a>(env, $i)?,)*).into_raw(env))
            }
        }
    };
}
service_fn!();
service_fn!(A 0);
service_fn!(A 0 B 1);
service_fn!(A 0 B 1 C 2);
service_fn!(A 0 B 1 C 2 D 3);
service_fn!(A 0 B 1 C 2 D 3 E 4);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8 K 9);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8 K 9 L 10);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8 K 9 L 10 M 11);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8 K 9 L 10 M 11 N 12);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8 K 9 L 10 M 11 N 12 O 13);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8 K 9 L 10 M 11 N 12 O 13 P 14);
service_fn!(A 0 B 1 C 2 D 3 E 4 G 5 H 6 I 7 J 8 K 9 L 10 M 11 N 12 O 13 P 14 Q 15);

/// Builds an object that implements interfaces with a Rust value behind it.
///
/// Methods bind by name. A Rust function can take fewer arguments than the Java method, but those that it takes must
/// have the types of the first ones, so one function serves several versions of an interface. A method without a function
/// returns zero, false, null or nothing, and is counted in [`Vm::missing`](crate::Vm::missing).
///
/// ```no_run
/// use std::sync::Mutex;
/// use bareapk_vm::{Env, Ref, Service, Thrown};
///
/// #[derive(Default)]
/// struct Clipboard { text: Mutex<String> }
///
/// impl Clipboard {
///     fn has_text(&self, _env: &Env) -> bool { !self.text.lock().unwrap().is_empty() }
/// }
///
/// fn make(env: &Env) -> Result<Ref, Thrown> {
///     Service::new("bareapk/Clipboard", "android/os/Binder", &["android/content/IClipboard"], Clipboard::default())
///         .method("hasClipboardText", Clipboard::has_text)
///         .build(env)
/// }
/// ```
pub struct Service<T> {
    name: String,
    superclass: String,
    interfaces: Vec<String>,
    constructor_of: Option<String>,
    value: T,
    bound: Vec<Bound<T>>,
    otherwise: Otherwise,
    guard: Option<Guard>,
    handed: Option<Handed>,
}

/// The names of methods that another object answers, and where that one comes from.
type Handed = (&'static [&'static str], fn(&Env) -> Result<Ref, Thrown>);

/// The answer for methods without a function.
type Otherwise = fn(&Env, &Invocation<'_>) -> Result<Value, Thrown>;

/// Looks at each call before its method, by the name of the method.
type Guard = Box<dyn Fn(&Env, &[u8]) -> Result<(), Thrown> + Send + Sync>;

impl<T: Send + Sync + 'static> Service<T> {
    /// `name` is the name of the new class. All names have slashes.
    pub fn new(name: &str, superclass: &str, interfaces: &[&str], value: T) -> Self {
        Service {
            name: name.into(),
            superclass: superclass.into(),
            interfaces: interfaces.iter().map(|s| s.to_string()).collect(),
            constructor_of: None,
            value,
            bound: Vec::new(),
            otherwise: |_, call| Ok(Value::zero(call.method().shorty()[0])),
            guard: None,
            handed: None,
        }
    }

    /// Runs the constructor without parameters of this class for the object. It is one above the superclass, whose own constructor
    /// then never runs.
    pub fn constructor_of(mut self, class: &str) -> Self {
        self.constructor_of = Some(class.into());
        self
    }

    /// Asks `look` before each call. What it throws goes to the caller, and the method does not run.
    pub fn guard(mut self, look: impl Fn(&Env, &[u8]) -> Result<(), Thrown> + Send + Sync + 'static) -> Self {
        self.guard = Some(Box::new(look));
        self
    }

    /// Lets another object answer the methods with these names. It gets the same arguments.
    pub fn hand_on(mut self, names: &'static [&'static str], to: fn(&Env) -> Result<Ref, Thrown>) -> Self {
        self.handed = Some((names, to));
        self
    }

    /// Sets what methods without a function answer, in place of zero. They count as missing all the same.
    pub fn otherwise(mut self, answer: fn(&Env, &Invocation<'_>) -> Result<Value, Thrown>) -> Self {
        self.otherwise = answer;
        self
    }

    /// Gives a method its code. If the interface has several methods with the name, all whose types fit get it.
    pub fn method<Types>(mut self, name: &'static str, f: impl ServiceFn<T, Types>) -> Self {
        self.bound.push(bind(name, f));
        self
    }

    /// Makes the class and one object of it.
    ///
    /// Throws `IllegalArgumentException` if a function has a name that the interfaces lack, or types that do not fit. A session
    /// with a start image does not look for that: the same program would have the fault without the image too, and each start
    /// makes many services. A method whose function does not fit counts as missing.
    pub fn build(mut self, env: &Env) -> Result<Ref, Thrown> {
        // Functions with the same name stay in the order in which they were given.
        self.bound.sort_by_key(|b| b.name);
        if !env.vm().has_start_image() {
            self.check(env)?;
        }
        let interfaces: Vec<&str> = self.interfaces.iter().map(String::as_str).collect();
        let spec = ClassSpec {
            name: &self.name,
            superclass: &self.superclass,
            interfaces: &interfaces,
            constructor_of: self.constructor_of.as_ref().unwrap_or(&self.superclass),
            has_peer: false,
        };
        let class = env.make_class(
            &spec,
            Arc::new(Table {
                value: self.value,
                bound: self.bound,
                otherwise: self.otherwise,
                guard: self.guard,
                handed: self.handed,
            }),
        )?;
        env.new_object_of(class, "()V", ())
    }

    /// Throws if a function fits no method of the interfaces, and none that the superclass leaves without code.
    fn check(&self, env: &Env) -> Result<(), Thrown> {
        let classes: Vec<&Class> =
            self.interfaces.iter().map(|i| env.find_class(i)).collect::<Result<_, _>>()?;
        let of_interfaces = classes.iter().flat_map(|c| {
            c.declared_methods().iter().chain(c.rows().iter().flat_map(|i| i.interface().methods()))
        });
        let above = env.find_class(&self.superclass)?.without_code().map(|m| -> &Method { m });
        let methods = by_name(of_interfaces.chain(above));
        for b in &self.bound {
            let named = named(&methods, b.name);
            if !named.iter().any(|m| fits(b, m.shorty())) {
                let have: Vec<String> = named.iter().map(|m| m.full_name()).collect();
                let text = format!(
                    "the Rust function for {} of {} has the types {}({}), but the interface has: {}",
                    b.name,
                    self.name,
                    b.returns as char,
                    String::from_utf8_lossy(&b.takes),
                    if have.is_empty() { "no such method".into() } else { have.join(", ") }
                );
                return Err(env.throw_argument(&text));
            }
        }
        Ok(())
    }
}

pub(crate) fn bind<T, Types, F: ServiceFn<T, Types>>(name: &'static str, f: F) -> Bound<T> {
    let (returns, takes) = F::letters();
    Bound { name, returns, takes, code: f.into_code() }
}

pub(crate) fn fits<T>(b: &Bound<T>, shorty: &[u8]) -> bool {
    b.returns == shorty[0] && shorty[1..].starts_with(&b.takes)
}

/// Methods with their names, in the order of the names. An interface can have hundreds.
pub(crate) fn by_name<'a>(methods: impl Iterator<Item = &'a Method>) -> Vec<(&'a [u8], &'a Method)> {
    let mut all: Vec<(&[u8], &Method)> = methods.map(|m| (m.name_bytes(), m)).collect();
    all.sort_by_key(|m| m.0);
    all
}

/// Those with one name.
pub(crate) fn named<'a>(methods: &[(&'a [u8], &'a Method)], name: &str) -> Vec<&'a Method> {
    let first = methods.partition_point(|m| m.0 < name.as_bytes());
    methods[first..].iter().take_while(|m| m.0 == name.as_bytes()).map(|m| m.1).collect()
}

/// The function for a method, out of a list in the order of the names.
pub(crate) fn function_of<'a, T>(bound: &'a [Bound<T>], method: &Method) -> Option<&'a Bound<T>> {
    let name = method.name_bytes();
    let first = bound.partition_point(|b| b.name.as_bytes() < name);
    bound[first..].iter().take_while(|b| b.name.as_bytes() == name).find(|b| fits(b, method.shorty()))
}

struct Table<T> {
    value: T,
    /// In the order of the names.
    bound: Vec<Bound<T>>,
    otherwise: Otherwise,
    guard: Option<Guard>,
    handed: Option<Handed>,
}

impl<T: Send + Sync + 'static> Dispatch for Table<T> {
    fn call(&self, env: &Env, call: &Invocation<'_>) -> Result<Value, Thrown> {
        let method = call.method();
        if let Some(guard) = &self.guard {
            guard(env, method.name_bytes())?;
        }
        if let Some((names, to)) = self.handed
            && names.iter().any(|name| name.as_bytes() == method.name_bytes())
        {
            return call.on(env, to(env)?);
        }
        match function_of(&self.bound, method) {
            Some(b) => {
                let raw = env.shielded(|| (b.code)(&self.value, env, call));
                raw.map(|raw| Value::from_raw(method.shorty()[0], raw))
            }
            // `IInterface` has this method, and a service in the same process is its own binder.
            None if method.name_bytes() == b"asBinder" && call.is_empty() => Ok(Value::Ref(call.this())),
            None => {
                env.vm().note_missing(&method.full_name());
                (self.otherwise)(env, call)
            }
        }
    }
}
