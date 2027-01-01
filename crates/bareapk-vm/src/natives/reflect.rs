//! `java.lang.Class` and `java.lang.reflect`.

use std::sync::atomic::Ordering::*;

use bareapk_dex::access;

use crate::api::{order, store_order};
use crate::class::{Class, Field, Method, flag, source_name, synth};
use crate::object::{Ref, Value};
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/Class")
        .method(
            "classForName",
            "(Ljava/lang/String;ZLjava/lang/ClassLoader;)Ljava/lang/Class;",
            class_for_name,
        )
        .method("getPrimitiveClass", "(Ljava/lang/String;)Ljava/lang/Class;", primitive_class)
        .method("getNameNative", "()Ljava/lang/String;", |env: &Env, this: Ref| {
            env.class_name(env.class_static(this))
        })
        .method("getInterfacesInternal", "()[Ljava/lang/Class;", |env: &Env, this: Ref| {
            env.class_array(&env.class_static(this).own_interfaces().collect::<Vec<_>>())
        })
        .replace("isAssignableFrom", "(Ljava/lang/Class;)Z", |env: &Env, this: Ref, other: Ref| {
            if other.is_null() {
                return Err(env.throw_null("cls == null"));
            }
            Ok(env.class_static(other).is_subclass_of(env.class_static(this)))
        })
        .replace("isInstance", "(Ljava/lang/Object;)Z", |env: &Env, this: Ref, o: Ref| {
            env.is_instance(o, env.class_static(this))
        })
        .replace("isProxy", "()Z", |env: &Env, this: Ref| env.class_static(this).flags & flag::PROXY != 0)
        .replace("isFinalizable", "()Z", |env: &Env, this: Ref| {
            env.class_static(this).flags & flag::FINALIZABLE != 0
        })
        .method("ensureExtDataPresent", "()Ldalvik/system/ClassExt;", |env: &Env, this: Ref| {
            env.monitor_enter(this);
            let made = (|| {
                let known: Ref = env.field(this, "extData")?;
                if !known.is_null() {
                    return Ok(known);
                }
                let ext = env.new_object("dalvik/system/ClassExt", "()V", ())?;
                env.set_field(this, "extData", ext)?;
                Ok(ext)
            })();
            env.monitor_exit(this)?;
            made
        })
        .method(
            "getDeclaredFieldsUnchecked",
            "(Z)[Ljava/lang/reflect/Field;",
            |env: &Env, this: Ref, public: bool| fields(env, this, public),
        )
        .method("getDeclaredFields", "()[Ljava/lang/reflect/Field;", |env: &Env, this: Ref| {
            fields(env, this, false)
        })
        .method("getPublicDeclaredFields", "()[Ljava/lang/reflect/Field;", |env: &Env, this: Ref| {
            with_interfaces(env, this)?;
            fields(env, this, true)
        })
        .method(
            "getDeclaredField",
            "(Ljava/lang/String;)Ljava/lang/reflect/Field;",
            |env: &Env, this: Ref, name: String| {
                let class = env.class_static(this);
                match class.fields().iter().find(|f| f.name() == name) {
                    Some(f) => env.field_object(f),
                    None => {
                        let text = format!(
                            "No field {name} in class L{}; (declaration of '{}' appears in {})",
                            class.name().replace('.', "/"),
                            class.name(),
                            location(class)
                        );
                        Err(env.throw("java/lang/NoSuchFieldException", &text))
                    }
                }
            },
        )
        .method(
            "getPublicFieldRecursive",
            "(Ljava/lang/String;)Ljava/lang/reflect/Field;",
            |env: &Env, this: Ref, name: String| {
                let found = env
                    .class_static(this)
                    .find_field_named(&name, &|f| f.access_flags() & access::PUBLIC != 0);
                found.map_or(Ok(Ref::NULL), |f| env.field_object(f))
            },
        )
        .method(
            "getDeclaredMethodsUnchecked",
            "(Z)[Ljava/lang/reflect/Method;",
            |env: &Env, this: Ref, public: bool| {
                let class = with_interfaces(env, this)?;
                let wanted = class
                    .methods()
                    .iter()
                    .filter(|m| !m.is_constructor() && (!public || m.access & access::PUBLIC != 0));
                executables(env, env.vm().known().method, wanted)
            },
        )
        .method(
            "getDeclaredConstructorsInternal",
            "(Z)[Ljava/lang/reflect/Constructor;",
            |env: &Env, this: Ref, public: bool| {
                let class = env.class_static(this);
                let wanted = class
                    .methods()
                    .iter()
                    .filter(|m| is_init(m) && (!public || m.access & access::PUBLIC != 0));
                executables(env, env.vm().known().constructor, wanted)
            },
        )
        .method(
            "getDeclaredMethodInternal",
            "(Ljava/lang/String;[Ljava/lang/Class;)Ljava/lang/reflect/Method;",
            |env: &Env, this: Ref, name: Ref, params: Ref| {
                if name.is_null() {
                    return Err(env.throw_null("name == null"));
                }
                let name = bareapk_dex::mutf8::encode(env.text(name).units());
                let params = parameter_names(env, params)?;
                let class = with_interfaces(env, this)?;
                let all = || {
                    class
                        .methods()
                        .iter()
                        .filter(|m| !m.is_constructor() && m.name_bytes() == name && takes(m, &params))
                };
                // A bridge has the same parameters as the method that a programmer wrote.
                let found = all().find(|m| m.access & access::SYNTHETIC == 0).or_else(|| all().next());
                found.map_or(Ok(Ref::NULL), |m| env.method_object(m))
            },
        )
        .method(
            "getDeclaredConstructorInternal",
            "([Ljava/lang/Class;)Ljava/lang/reflect/Constructor;",
            |env: &Env, this: Ref, params: Ref| {
                let params = parameter_names(env, params)?;
                let found = env.class_static(this).methods().iter().find(|m| is_init(m) && takes(m, &params));
                found.map_or(Ok(Ref::NULL), |m| env.method_object(m))
            },
        )
        .method("newInstance", "()Ljava/lang/Object;", |env: &Env, this: Ref| {
            let class = env.class_static(this);
            let Some(init) = class.find_own_method("<init>", "()V").filter(|_| can_make(class)) else {
                let text = if can_make(class) {
                    format!("{} has no zero argument constructor", class.name())
                } else {
                    format!("{} cannot be instantiated", class.name())
                };
                return Err(env.throw("java/lang/InstantiationException", &text));
            };
            check_access(env, init.class(), init.access, class)?;
            make(env, class, init, &[])
        });
    reg.class("java/lang/reflect/Executable")
        .method("getMethodNameInternal", "()Ljava/lang/String;", |env: &Env, this: Ref| {
            env.intern_literal(env.method_of_object(this).name_bytes())
        })
        .method("getMethodReturnTypeInternal", "()Ljava/lang/Class;", |env: &Env, this: Ref| {
            let m = env.method_of_object(this);
            env.type_object(m.class_static(), m.types().1)
        })
        .method("getParameterCountInternal", "()I", |env: &Env, this: Ref| {
            env.method_of_object(this).letters().len() as i32 - 1
        })
        .method("getParameterTypesInternal", "()[Ljava/lang/Class;", |env: &Env, this: Ref| {
            let m = env.method_of_object(this);
            // Java code expects null when there are none.
            if m.letters().len() == 1 {
                Ok(Ref::NULL)
            } else {
                env.type_array(m.class_static(), &m.types().0)
            }
        })
        .method(
            "compareMethodParametersInternal",
            "(Ljava/lang/reflect/Method;)I",
            |env: &Env, this: Ref, other: Ref| {
                let (a, b) = (env.method_of_object(this).types().0, env.method_of_object(other).types().0);
                a.len().cmp(&b.len()).then_with(|| a.cmp(&b)) as i32
            },
        );
    reg.class("java/lang/reflect/Method").method(
        "invoke",
        "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;",
        invoke,
    );
    reg.class("java/lang/reflect/Constructor")
        .method("newInstance0", "([Ljava/lang/Object;)Ljava/lang/Object;", new_instance)
        .method(
            "newInstanceFromSerialization",
            "(Ljava/lang/Class;Ljava/lang/Class;)Ljava/lang/Object;",
            |env: &Env, constructor: Ref, class: Ref| {
                let (from, class) = (env.class_static(constructor), env.class_static(class));
                let Some(init) = from.find_own_method("<init>", "()V") else {
                    return Err(
                        env.throw("java/lang/NoSuchMethodError", &format!("{}.<init>()V", from.name()))
                    );
                };
                make(env, class, init, &[])
            },
        );
    fields_natives(reg);
    reg.class("java/lang/reflect/Array")
        .method(
            "createObjectArray",
            "(Ljava/lang/Class;I)Ljava/lang/Object;",
            |env: &Env, class: Ref, len: i32| env.alloc_array(env.array_of(env.class_static(class))?, len),
        )
        .method("createMultiArray", "(Ljava/lang/Class;[I)Ljava/lang/Object;", multi_array);
}

/// The class, after its object has the list of all interfaces, each with an empty place behind it. Java code looks there for
/// members that a class has from its interfaces. Few classes are asked for them.
fn with_interfaces(env: &Env, this: Ref) -> Result<&'static Class, Thrown> {
    let class = env.class_static(this);
    if !class.rows().is_empty() && env.field::<Ref>(this, "ifTable")?.is_null() {
        let list = env.ref_vec();
        for row in class.rows() {
            list.push(row.interface().object());
            list.push(Ref::NULL);
        }
        env.set_field(this, "ifTable", list.to_array(env.find_class_static("java/lang/Object")?)?)?;
    }
    Ok(class)
}

fn is_init(m: &Method) -> bool {
    m.is_constructor() && !m.is_static()
}

/// The flags of a method, and `Modifier.DEFAULT` for one with code in an interface.
fn flags_of(m: &Method) -> u32 {
    const DEFAULT: u32 = 0x40_0000;
    let is_default = m.class().is_interface()
        && m.access & (access::PUBLIC | access::STATIC | access::ABSTRACT) == access::PUBLIC;
    m.access_flags() | if is_default { DEFAULT } else { 0 }
}

fn can_make(class: &Class) -> bool {
    !class.is_abstract() && !class.is_array() && !class.is_primitive()
}

fn location(class: &Class) -> &str {
    class.file().map_or("the runtime", |d| &d.location)
}

fn class_for_name(env: &Env, name: String, init: bool, loader: Ref) -> Result<Ref, Thrown> {
    let missing = |cause: Ref| {
        let text = env.new_string(&name)?;
        let args = (text, cause);
        env.new_object("java/lang/ClassNotFoundException", "(Ljava/lang/String;Ljava/lang/Throwable;)V", args)
    };
    let refuse = |cause: Ref| match missing(cause) {
        Ok(e) => env.throw_object(e),
        Err(t) => t,
    };
    let array = name.trim_start_matches('[');
    if name.is_empty()
        || name.contains('/')
        || name.len() != array.len() && array.len() != 1 && !array.ends_with(';')
    {
        return Err(refuse(Ref::NULL));
    }
    let loader = env.loader_of_object(loader)?;
    let descriptor = crate::class::loader::descriptor_of(&name.replace('.', "/"));
    let class = match env.load(loader, &descriptor) {
        Ok(Some(c)) => c,
        Ok(None) => return Err(refuse(Ref::NULL)),
        Err(t) => {
            let e = env.catch(t);
            if env.class_of(e).descriptor() == b"Ljava/lang/ClassNotFoundException;" {
                return Err(env.throw_object(e));
            }
            return Err(refuse(e));
        }
    };
    if init {
        env.initialize(class)?;
    }
    Ok(class.object())
}

fn primitive_class(env: &Env, text: Ref) -> Result<Ref, Thrown> {
    if text.is_null() {
        return Err(env.throw_null(""));
    }
    let name = env.string(text)?;
    let found = b"VZBCSIJFD".iter().find(|l| crate::class::primitive_name(**l) == name);
    match found.and_then(|l| env.vm().primitive(*l)) {
        Some(c) => Ok(c.object()),
        None => {
            let e = env.new_object("java/lang/ClassNotFoundException", "(Ljava/lang/String;)V", (text,))?;
            Err(env.throw_object(e))
        }
    }
}

/// Descriptors of the classes in a `Class[]`, which can be null.
fn parameter_names(env: &Env, params: Ref) -> Result<Vec<Vec<u8>>, Thrown> {
    if params.is_null() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for c in env.elements::<Ref>(params)?.iter() {
        // No method takes a null type, so this name fits none.
        names.push(if c.is_null() { b"?".to_vec() } else { env.class_static(c).desc().to_vec() });
    }
    Ok(names)
}

fn takes(m: &Method, params: &[Vec<u8>]) -> bool {
    m.letters().len() == params.len() + 1 && m.types().0.iter().zip(params).all(|(a, b)| *a == &b[..])
}

fn fields(env: &Env, class: Ref, public: bool) -> Result<Ref, Thrown> {
    let class = env.class_static(class);
    let list = env.ref_vec();
    for f in class.fields().iter().filter(|f| !public || f.access_flags() & access::PUBLIC != 0) {
        list.push(env.field_object(f)?);
    }
    list.to_array(env.vm().known().field)
}

fn executables<'a>(env: &Env, of: &Class, methods: impl Iterator<Item = &'a Method>) -> Result<Ref, Thrown> {
    let list = env.ref_vec();
    for m in methods {
        list.push(env.method_object(m)?);
    }
    list.to_array(of)
}

impl Env {
    pub(super) fn class_array(&self, classes: &[&'static Class]) -> Result<Ref, Thrown> {
        let list = self.ref_vec();
        classes.iter().for_each(|c| list.push(c.object()));
        list.to_array(self.vm().known().class)
    }

    /// The `Class` object for a descriptor in the file of `from`.
    pub(super) fn type_object(&self, from: &'static Class, descriptor: &[u8]) -> Result<Ref, Thrown> {
        Ok(self.type_class(from, descriptor)?.object())
    }

    pub(crate) fn type_class(
        &self,
        from: &'static Class,
        descriptor: &[u8],
    ) -> Result<&'static Class, Thrown> {
        let class = match descriptor {
            [letter] => self.vm().primitive(*letter),
            _ => self.load(from.loader(), descriptor)?,
        };
        class.ok_or_else(|| self.no_class(descriptor, Some(from)))
    }

    pub(super) fn type_array(&self, from: &'static Class, descriptors: &[&[u8]]) -> Result<Ref, Thrown> {
        let classes: Vec<_> =
            descriptors.iter().map(|d| self.type_class(from, d)).collect::<Result<_, _>>()?;
        self.class_array(&classes)
    }

    /// The `java.lang.reflect.Method` or `Constructor` for a method.
    pub fn method_object(&self, m: &Method) -> Result<Ref, Thrown> {
        let known = self.vm().known();
        let o = self.alloc_object(if is_init(m) { known.constructor } else { known.method })?;
        let class = m.class().object();
        self.store_at(o, known.executable_class, class, Relaxed);
        self.store_at(o, known.executable_overridden, class, Relaxed);
        self.store_at(o, known.executable_method, i64::from(m.id), Relaxed);
        self.store_at(o, known.executable_access, flags_of(m) as i32, Relaxed);
        self.store_at(o, known.executable_index, m.index as i32, Relaxed);
        Ok(o)
    }

    /// The method that a `java.lang.reflect.Method` or `Constructor` stands for.
    pub fn method_from_object(&self, object: Ref) -> &Method {
        self.method_of_object(object)
    }

    pub(super) fn method_of_object(&self, object: Ref) -> &'static Method {
        let known = self.vm().known();
        assert!(self.is_instance(object, known.executable), "{object:?} is no method");
        let id: i64 = self.load_at(object, known.executable_method, Relaxed);
        // SAFETY: only `method_object` writes this field, and it stores the place of a method.
        unsafe { &*self.at(id as u32).cast::<Method>() }
    }

    /// The `java.lang.reflect.Field` for a field.
    pub fn field_object(&self, f: &Field) -> Result<Ref, Thrown> {
        let known = self.vm().known();
        let class = self.keep_class(f.class());
        let ty = self.type_object(class, f.descriptor())?;
        let o = self.alloc_object(known.field)?;
        let index = (std::ptr::from_ref(f) as usize - class.fields().as_ptr() as usize) / size_of::<Field>();
        self.store_at(o, known.field_class, class.object(), Relaxed);
        self.store_at(o, known.field_type, ty, Relaxed);
        self.store_at(o, known.field_access, f.access_flags() as i32, Relaxed);
        self.store_at(o, known.field_offset, f.offset as i32, Relaxed);
        self.store_at(o, known.field_index, index as i32, Relaxed);
        Ok(o)
    }

    /// The field that a `java.lang.reflect.Field` stands for.
    pub fn field_from_object(&self, object: Ref) -> &Field {
        self.field_of_object(object)
    }

    pub(crate) fn field_of_object(&self, object: Ref) -> &'static Field {
        let known = self.vm().known();
        assert!(self.is_instance(object, known.field), "{object:?} is no field");
        let class = self.class_static(self.load_at(object, known.field_class, Relaxed));
        &class.fields()[self.load_at::<i32>(object, known.field_index, Relaxed) as usize]
    }

    fn is_accessible(&self, member: Ref) -> Result<bool, Thrown> {
        self.field::<bool>(member, "override")
    }

    /// Converts a value for a parameter or field as reflection does: it opens boxes and widens numbers.
    /// None if the value does not fit.
    pub(super) fn convert(&self, value: Ref, to: &'static Class) -> Option<Value> {
        if !to.is_primitive() {
            return (value.is_null() || self.is_instance(value, to)).then_some(Value::Ref(value));
        }
        widen(self.unbox(value)?, to.letter)
    }
}

/// The conversions between primitive types that lose nothing in the sense of the language.
pub(crate) fn widen(value: Value, to: u8) -> Option<Value> {
    if value.letter() == to {
        return Some(value);
    }
    let whole = match value {
        Value::Byte(v) => i64::from(v),
        Value::Short(v) if to != b'B' => i64::from(v),
        Value::Char(v) if !matches!(to, b'B' | b'S') => i64::from(v),
        Value::Int(v) if !matches!(to, b'B' | b'S' | b'C') => i64::from(v),
        Value::Long(v) if matches!(to, b'F' | b'D') => v,
        Value::Float(v) if to == b'D' => return Some(Value::Double(v.into())),
        _ => return None,
    };
    Some(match to {
        b'S' => Value::Short(whole as i16),
        b'I' => Value::Int(whole as i32),
        b'J' => Value::Long(whole),
        b'F' => Value::Float(whole as f32),
        b'D' => Value::Double(whole as f64),
        _ => return None,
    })
}

fn modifiers(flags: u32) -> &'static str {
    match () {
        () if flags & access::PRIVATE != 0 => "private ",
        () if flags & access::PROTECTED != 0 => "protected ",
        () if flags & access::PUBLIC != 0 => "public ",
        () => "",
    }
}

/// The class that asks for something through a native of reflection.
fn asking(env: &Env) -> Option<&'static Class> {
    // `Constructor.newInstance` is written in Java, and its caller is meant.
    let is_reflection = |m: &Method| m.class().name() == "java.lang.reflect.Constructor";
    let caller = env.caller(1).and_then(|m| if is_reflection(m) { env.caller(2) } else { Some(m) });
    caller.map(Method::class_static)
}

/// The rules of the language for the method that called reflection.
fn check_access(env: &Env, owner: &Class, flags: u32, of: &Class) -> Result<(), Thrown> {
    let Some(caller) = asking(env) else { return Ok(()) };
    // Classes of one source file can use the private members of each other in code. Reflection does not know that.
    let is_private = flags & access::PRIVATE != 0 && !std::ptr::eq(caller, owner);
    // The platform does not look at the class of a public member.
    if !is_private && caller.may_use(owner, flags) {
        return Ok(());
    }
    let text = format!(
        "class {} cannot access a member of class {} with modifiers \"{}\"",
        caller.name(),
        of.name(),
        modifiers(flags).trim()
    );
    Err(env.throw("java/lang/IllegalAccessException", &text))
}

/// The raw words of the arguments in an `Object[]`.
fn arguments(env: &Env, m: &'static Method, args: Ref, words: &mut Vec<u32>) -> Result<(), Thrown> {
    let (params, _) = m.types();
    let given = if args.is_null() { Vec::new() } else { env.read_array::<Ref>(args)? };
    if given.len() != params.len() {
        let text = format!("Wrong number of arguments; expected {}, got {}", params.len(), given.len());
        return Err(env.throw_argument(&text));
    }
    for (i, (p, v)) in params.iter().zip(given).enumerate() {
        let ty = env.type_class(m.class_static(), p)?;
        let Some(value) = env.convert(v, ty) else {
            let got = v.non_null().map_or("null".to_string(), |v| env.class_of(v).name());
            let text = format!(
                "method {}.{} argument {} has type {}, got {got}",
                m.class().name(),
                m.name(),
                i + 1,
                source_name(p)
            );
            return Err(env.throw_argument(&text));
        };
        let raw = value.to_raw();
        words.push(raw as u32);
        if matches!(value, Value::Long(_) | Value::Double(_)) {
            words.push((raw >> 32) as u32);
        }
    }
    Ok(())
}

/// Puts the pending exception into an `InvocationTargetException`.
fn wrap(env: &Env, thrown: Thrown) -> Thrown {
    let e = env.catch(thrown);
    let made =
        env.new_object("java/lang/reflect/InvocationTargetException", "(Ljava/lang/Throwable;)V", (e,));
    match made {
        Ok(w) => env.throw_object(w),
        Err(t) => t,
    }
}

fn invoke(env: &Env, this: Ref, object: Ref, args: Ref) -> Result<Ref, Thrown> {
    let m = env.method_of_object(this);
    let class = m.class_static();
    env.initialize(class)?;
    let mut words = Vec::with_capacity(m.ins.into());
    let target = if m.is_static() {
        m
    } else {
        if object.is_null() {
            return Err(env.throw_null("null receiver"));
        }
        let is = env.class_of_static(object);
        if !is.is_subclass_of(class) {
            let text = format!("Expected receiver of type {}, but got {}", class.name(), is.name());
            return Err(env.throw_argument(&text));
        }
        words.push(object.offset());
        is.select(m)
    };
    if !env.is_accessible(this)? {
        check_access(env, class, m.access, class)?;
    }
    arguments(env, m, args, &mut words)?;
    match env.invoke_raw(target, &words) {
        Ok(raw) => env.box_value(Value::from_raw(m.letters()[0], raw)),
        Err(t) => Err(wrap(env, t)),
    }
}

/// Makes an object with a constructor of its class or, for serialization, of a superclass.
fn make(env: &Env, class: &'static Class, init: &'static Method, words: &[u32]) -> Result<Ref, Thrown> {
    if class.is_string() {
        let factory = env.string_factory(init)?;
        return env.invoke_raw(factory, words).map(|raw| Ref::from_offset(raw as u32));
    }
    let object = env.alloc_object(class)?;
    env.invoke_raw(init, &[&[object.offset()], words].concat())?;
    Ok(object)
}

fn new_instance(env: &Env, this: Ref, args: Ref) -> Result<Ref, Thrown> {
    let m = env.method_of_object(this);
    let class = m.class_static();
    if !can_make(class) {
        let text = format!("Can't instantiate abstract class {}", class.name());
        return Err(env.throw("java/lang/InstantiationException", &text));
    }
    // Android looks only at the class, and lets everybody use a constructor that is not public.
    if !env.is_accessible(this)?
        && let Some(caller) = asking(env)
        && !caller.may_touch(class)
    {
        let text = format!(
            "java.lang.Class<{}> is not accessible from java.lang.Class<{}>",
            class.name(),
            caller.name()
        );
        return Err(env.throw("java/lang/IllegalAccessException", &text));
    }
    env.initialize(class)?;
    let mut words = Vec::with_capacity(m.ins.into());
    arguments(env, m, args, &mut words)?;
    make(env, class, m, &words).map_err(|t| wrap(env, t))
}

fn multi_array(env: &Env, class: Ref, sizes: Ref) -> Result<Ref, Thrown> {
    fn fill(env: &Env, class: &'static Class, sizes: &[i32]) -> Result<Ref, Thrown> {
        let array = env.alloc_array(class, sizes[0])?;
        if let (Some(element), [_, rest @ ..]) = (class.element(), sizes)
            && !rest.is_empty()
        {
            let elements = env.elements::<Ref>(array)?;
            for i in 0..elements.len() {
                elements.set(i, fill(env, element, rest)?);
            }
        }
        Ok(array)
    }
    let sizes = env.read_array::<i32>(sizes)?;
    if let Some(bad) = sizes.iter().find(|s| **s < 0) {
        return Err(env.throw("java/lang/NegativeArraySizeException", &bad.to_string()));
    }
    let mut class = env.class_static(class);
    for _ in &sizes {
        class = env.array_of(class)?;
    }
    fill(env, class, &sizes)
}

/// The field and the object that has it, after all checks for an access by reflection.
fn field_place(env: &Env, this: Ref, object: Ref, write: bool) -> Result<(&'static Field, Ref), Thrown> {
    let f = env.field_of_object(this);
    let class = f.class_static();
    let holder = if f.is_static() {
        env.initialize(class)?;
        class.object()
    } else {
        if object.is_null() {
            return Err(env.throw_null("null receiver"));
        }
        let is = env.class_of_static(object);
        if !is.is_subclass_of(class) {
            let text = format!("Expected receiver of type {}, but got {}", class.name(), is.name());
            return Err(env.throw_argument(&text));
        }
        object
    };
    let accessible = env.is_accessible(this)?;
    if !accessible {
        check_access(env, class, f.access_flags(), class)?;
    }
    if write && f.is_final() && (f.is_static() || !accessible) {
        let kind = if f.is_static() { "static final" } else { "final" };
        let text = format!("Cannot set {kind} field {} of class {}", f.name(), class.name());
        return Err(env.throw("java/lang/IllegalAccessException", &text));
    }
    Ok((f, holder))
}

fn read_field(env: &Env, this: Ref, object: Ref) -> Result<Value, Thrown> {
    let (f, holder) = field_place(env, this, object, false)?;
    if f.letter() == b'J'
        && let Some(show) = env.vm().natives().show_of(f)
    {
        show(env, holder)?;
    }
    Ok(env.load_value(holder, f.offset, f.letter(), order(f)))
}

fn read_as(env: &Env, this: Ref, object: Ref, to: u8) -> Result<Value, Thrown> {
    let value = read_field(env, this, object)?;
    widen(value, to).filter(|_| value.letter() != b'L').ok_or_else(|| {
        let f = env.field_of_object(this);
        let text = format!(
            "Not a primitive field, or a wrong type: {}.{} is {}, not {}",
            f.class().name(),
            f.name(),
            source_name(f.descriptor()),
            crate::class::primitive_name(to)
        );
        env.throw_argument(&text)
    })
}

fn write_as(env: &Env, this: Ref, object: Ref, value: Value) -> Result<(), Thrown> {
    let (f, holder) = field_place(env, this, object, true)?;
    let Some(value) = widen(value, f.letter()).filter(|_| f.letter() != b'L') else {
        let text = format!(
            "field {}.{} has type {}, got {}",
            f.class().name(),
            f.name(),
            source_name(f.descriptor()),
            crate::class::primitive_name(value.letter())
        );
        return Err(env.throw_argument(&text));
    };
    env.store_value(holder, f.offset, value, store_order(f));
    Ok(())
}

fn write_field(env: &Env, this: Ref, object: Ref, value: Ref) -> Result<(), Thrown> {
    let (f, holder) = field_place(env, this, object, true)?;
    let ty = env.class_static(env.load_at(this, env.vm().known().field_type, Relaxed));
    let Some(v) = env.convert(value, ty) else {
        let got = value.non_null().map_or("null".to_string(), |v| env.class_of(v).name());
        let text = format!(
            "field {}.{} has type {}, got {got}",
            f.class().name(),
            f.name(),
            source_name(f.descriptor())
        );
        return Err(env.throw_argument(&text));
    };
    env.store_value(holder, f.offset, v, store_order(f));
    Ok(())
}

fn fields_natives(reg: &mut Registry) {
    macro_rules! typed {
        ($c:ident, $($get:literal $set:literal $t:ty, $letter:literal, $v:ident;)*) => {
            $($c.method($get, concat!("(Ljava/lang/Object;)", $letter), |env: &Env, this: Ref, o: Ref| {
                match read_as(env, this, o, $letter.as_bytes()[0])? {
                    Value::$v(v) => Ok::<$t, Thrown>(v),
                    _ => unreachable!("`widen` gives the type that was asked for"),
                }
            })
            .method($set, concat!("(Ljava/lang/Object;", $letter, ")V"), |env: &Env, this: Ref, o: Ref, v: $t| {
                write_as(env, this, o, Value::$v(v))
            });)*
        };
    }
    let mut c = reg.class("java/lang/reflect/Field");
    c.method("get", "(Ljava/lang/Object;)Ljava/lang/Object;", |env: &Env, this: Ref, o: Ref| {
        env.box_value(read_field(env, this, o)?)
    })
    .method("set", "(Ljava/lang/Object;Ljava/lang/Object;)V", write_field)
    .method("getNameInternal", "()Ljava/lang/String;", |env: &Env, this: Ref| {
        let name = env.new_string(&env.field_of_object(this).name())?;
        Ok(env.intern(name))
    })
    .method("getArtField", "()J", |env: &Env, this: Ref| env.number_of_field(env.field_of_object(this)));
    typed! { c,
        "getBoolean" "setBoolean" bool, "Z", Boolean;
        "getByte" "setByte" i8, "B", Byte;
        "getChar" "setChar" u16, "C", Char;
        "getShort" "setShort" i16, "S", Short;
        "getInt" "setInt" i32, "I", Int;
        "getLong" "setLong" i64, "J", Long;
        "getFloat" "setFloat" f32, "F", Float;
        "getDouble" "setDouble" f64, "D", Double;
    }
}

/// The interface method that a method of a proxy stands for.
pub(super) fn proxy_origin(m: &'static Method) -> Option<&'static Method> {
    (m.class().flags & flag::PROXY != 0).then(|| synth::origin(m)).flatten()
}
