//! Classes that extend a class of the platform with Rust code, and whose objects each have a Rust value.

use std::ops::Deref;
use std::sync::{Arc, Mutex};

use crate::class::synth::{ClassSpec, Dispatch, Invocation, PEER, StaticMethod};
use crate::object::{Ref, Value};
use crate::registry::NativeCode;
use crate::service::{Bound, ServiceFn, bind, by_name, fits, function_of, named};
use crate::{Args, Env, Peer, Thrown};

/// An object of a [`Kind`] in a call of one of its methods. It gives access to the Rust value of the object.
pub struct This<T: Send + Sync + 'static> {
    object: Ref,
    value: Peer<T>,
}

impl<T: Send + Sync + 'static> This<T> {
    /// The Java object.
    pub fn object(&self) -> Ref {
        self.object
    }
}

impl<T: Send + Sync + 'static> Deref for This<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

/// Describes a class that extends another one and implements interfaces, with methods in Rust.
///
/// In contrast to a [`Service`](crate::Service), a kind can have many objects, each with a value of its own, and its
/// superclass can be abstract. Methods bind by name as in a service. Those of the superclass are replaced when a Rust
/// function fits. An abstract method without a function answers zero, false or null, and is counted as missing.
pub struct Kind<T: Send + Sync + 'static> {
    name: &'static str,
    superclass: &'static str,
    interfaces: Vec<&'static str>,
    bound: Vec<Bound<This<T>>>,
    statics: Vec<StaticMethod>,
}

/// Kinds are made one after the other, because the class of each can be made only once.
#[derive(Default)]
struct Making(Mutex<()>);

impl<T: Send + Sync + 'static> Kind<T> {
    /// All names have slashes.
    pub fn new(name: &'static str, superclass: &'static str, interfaces: &[&'static str]) -> Self {
        Kind { name, superclass, interfaces: interfaces.to_vec(), bound: Vec::new(), statics: Vec::new() }
    }

    /// Gives a method its code. If there are several methods with the name, all whose types fit get it.
    pub fn method<Types>(mut self, name: &'static str, f: impl ServiceFn<This<T>, Types>) -> Self {
        self.bound.push(bind(name, f));
        self
    }

    /// Adds a static method, which only code that looks for it by name can call.
    pub fn static_method(
        mut self,
        name: &'static str,
        parameters: &[&'static str],
        result: &'static str,
        code: NativeCode,
    ) -> Self {
        self.statics.push((name, parameters.to_vec(), result, code));
        self
    }

    /// Makes the class.
    ///
    /// Throws `IllegalArgumentException` if a function has a name that no method has, or types that do not fit.
    pub fn build(mut self, env: &Env) -> Result<(), Thrown> {
        let spec = ClassSpec {
            name: self.name,
            superclass: self.superclass,
            interfaces: &self.interfaces,
            constructor_of: self.superclass,
            has_peer: true,
        };
        let mut have = Vec::new();
        for class in self.interfaces.iter().chain([&self.superclass]) {
            let mut class = Some(env.keep_class(env.find_class(class)?));
            while let Some(c) = class {
                have.extend(c.declared_methods());
                have.extend(c.rows().iter().flat_map(|i| i.interface().methods()));
                class = c.parent();
            }
        }
        let have = by_name(have.into_iter());
        // Functions with the same name stay in the order in which they were given.
        self.bound.sort_by_key(|b| b.name);
        for b in &self.bound {
            let named = named(&have, b.name);
            if !named.iter().any(|m| fits(b, m.shorty())) {
                let named: Vec<String> = named.iter().map(|m| m.full_name()).collect();
                let text = format!(
                    "the Rust function for {} of {} has the types {}({}), but there is: {}",
                    b.name,
                    self.name,
                    b.returns as char,
                    String::from_utf8_lossy(&b.takes),
                    if named.is_empty() { "no such method".into() } else { named.join(", ") }
                );
                return Err(env.throw_argument(&text));
            }
        }
        let table = Arc::new(Table { bound: self.bound });
        let find = table.clone();
        let replaces = move |m: &crate::Method| function_of(&find.bound, m).is_some();
        env.make_kind(&spec, self.statics, replaces, table).map(|_| ())
    }

    /// Makes the class with a name when it does not exist yet. `make` describes it.
    pub fn ensure(env: &Env, name: &str, make: impl FnOnce() -> Self) -> Result<(), Thrown> {
        let descriptor = crate::class::loader::descriptor_of(name);
        let is_known = || env.vm().boot_loader().known(&descriptor).is_some();
        if is_known() {
            return Ok(());
        }
        let making = env.vm().extension::<Making>();
        let _turn = env.blocking(|| making.0.lock().unwrap_or_else(|e| e.into_inner()));
        if is_known() { Ok(()) } else { make().build(env) }
    }
}

struct Table<T: Send + Sync + 'static> {
    /// In the order of the names.
    bound: Vec<Bound<This<T>>>,
}

impl<T: Send + Sync + 'static> Dispatch for Table<T> {
    fn call(&self, env: &Env, call: &Invocation<'_>) -> Result<Value, Thrown> {
        let method = call.method();
        let Some(bound) = function_of(&self.bound, method) else {
            // `IInterface` has this method, and an object in the same process is its own binder.
            if method.name_bytes() == b"asBinder" && call.is_empty() {
                return Ok(Value::Ref(call.this()));
            }
            env.vm().note_missing(&method.full_name());
            return Ok(Value::zero(method.shorty()[0]));
        };
        let object = call.this();
        let Some(value) = env.value_of::<T>(object)? else {
            return Err(env.throw_state(&format!("{} has no Rust value", env.class_of(object).name())));
        };
        let raw = (bound.code)(&This { object, value }, env, call)?;
        Ok(Value::from_raw(method.shorty()[0], raw))
    }
}

impl Env {
    /// Makes an object of a [`Kind`] with its Rust value, and calls a constructor of the superclass. The value is dropped
    /// after the object is dead.
    pub fn new_of_kind<T: Send + Sync + 'static>(
        &self,
        name: &str,
        descriptor: &str,
        args: impl Args,
        value: T,
    ) -> Result<Ref, Thrown> {
        const REGISTRY: &str = "libcore/util/NativeAllocationRegistry";
        let class = self.find_class(name)?;
        let object = self.alloc_object(class)?;
        let peer = Peer::new(self, value).raw();
        self.set_field(object, PEER, peer)?;
        let free = Peer::<T>::finalizer(self);
        let size = std::mem::size_of::<T>() as i64;
        let registry = self.new_object(REGISTRY, "(Ljava/lang/ClassLoader;JJ)V", (Ref::NULL, free, size))?;
        let text = "(Ljava/lang/Object;J)Ljava/lang/Runnable;";
        self.call::<Ref>(registry, "registerNativeAllocation", text, (object, peer))?;
        let init = self.method(class, "<init>", descriptor)?;
        self.invoke::<()>(init, object, args)?;
        Ok(object)
    }

    /// The Rust value of an object of a [`Kind`]. None for null, and for a value of another type.
    pub fn value_of<T: Send + Sync + 'static>(&self, object: Ref) -> Result<Option<Peer<T>>, Thrown> {
        if object.is_null() || !self.class_of(object).declared_fields().iter().any(|f| f.name() == PEER) {
            return Ok(None);
        }
        Ok(Peer::from_raw(self, self.field::<i64>(object, PEER)?))
    }
}
