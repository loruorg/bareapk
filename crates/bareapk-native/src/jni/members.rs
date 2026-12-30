//! Classes, methods, fields, references and exceptions.

use bareapk_vm::{Env, Field, JavaType, Method, Ref};

use super::call::{self, Source, Words};
use super::{Answer, Call, Trouble, refs};
use crate::user;

pub fn define_class(c: &mut Call<'_>) -> Answer {
    // Android has no class files, so its runtime does not support this either.
    let text = "DefineClass is not supported on Android";
    Err(c.env.throw("java/lang/UnsupportedOperationException", text).into())
}

pub fn find_class(c: &mut Call<'_>) -> Answer {
    let name = c.name(1)?;
    let env = c.env;
    if name.contains('.') || name.is_empty() {
        let text = format!("illegal class name '{name}' (should be of the form 'package/Class')");
        return Err(env.throw("java/lang/NoClassDefFoundError", &text).into());
    }
    // `L...;` is for descriptors, but Android accepts it.
    let name = name.strip_prefix('L').and_then(|n| n.strip_suffix(';')).unwrap_or(&name);
    let class = match c.t().jni.loader.clone() {
        Some(loader) => env.find_class_in(loader.get(env), name)?,
        None => env.find_class_like(env.running_class(), name)?,
    };
    Ok(c.local(class.object()))
}

pub fn superclass(c: &mut Call<'_>) -> Answer {
    let class = c.class(1)?;
    let up = class.superclass().filter(|_| !class.is_interface());
    Ok(up.map_or(0, |s| c.local(s.object())))
}

pub fn is_assignable(c: &mut Call<'_>) -> Answer {
    Ok(c.class(1)?.is_subclass_of(c.class(2)?) as u64)
}

pub fn object_class(c: &mut Call<'_>) -> Answer {
    let r = c.object(1)?;
    Ok(c.local(c.env.class_of(r).object()))
}

pub fn is_instance(c: &mut Call<'_>) -> Answer {
    // Null can be cast to every class.
    let r = c.get(c.arg(1))?;
    Ok((r.is_null() || c.env.is_instance(r, c.class(2)?)) as u64)
}

pub fn alloc_object(c: &mut Call<'_>) -> Answer {
    let class = c.class(1)?;
    Ok(c.local(c.env.alloc_object(class)?))
}

// Reflection.

pub fn from_reflected_method(c: &mut Call<'_>) -> Answer {
    Ok(c.env.method_from_object(c.object(1)?).address())
}

pub fn from_reflected_field(c: &mut Call<'_>) -> Answer {
    Ok(c.env.field_from_object(c.object(1)?).address())
}

pub fn to_reflected_method(c: &mut Call<'_>) -> Answer {
    let m = method(c, c.arg(2))?;
    Ok(c.local(c.env.method_object(m)?))
}

pub fn to_reflected_field(c: &mut Call<'_>) -> Answer {
    let f = field(c, c.arg(2))?;
    Ok(c.local(c.env.field_object(f)?))
}

// Exceptions.

pub fn throw(c: &mut Call<'_>) -> Answer {
    let r = c.object(1)?;
    let throwable = c.env.find_class("java/lang/Throwable")?;
    if !c.env.is_instance(r, throwable) {
        return Err(Trouble::Fatal(format!("{} is not a Throwable", c.env.class_of(r).name())));
    }
    // The exception is pending from now on. That is no failure of this function.
    let _ = c.env.throw_object(r);
    Ok(0)
}

pub fn throw_new(c: &mut Call<'_>) -> Answer {
    let env = c.env;
    let class = c.class(1)?;
    let message = if c.arg(2) == 0 { None } else { Some(c.text(c.arg(2))?) };
    let (descriptor, text) = match message {
        Some(m) => ("(Ljava/lang/String;)V", Some(env.new_string_mutf8(&m)?)),
        None => ("()V", None),
    };
    let made = match text {
        Some(t) => env.new_object_of(class, descriptor, (t,)),
        None => env.new_object_of(class, descriptor, ()),
    };
    if let Ok(e) = made {
        let _ = env.throw_object(e);
    }
    Ok(0)
}

pub fn exception_occurred(c: &mut Call<'_>) -> Answer {
    Ok(c.local(c.env.exception()))
}

pub fn exception_describe(c: &mut Call<'_>) -> Answer {
    if let Some(e) = c.env.pending_exception() {
        let e = c.env.catch(e);
        // On a phone this goes to the log.
        eprintln!("{}", c.env.describe(e));
    }
    Ok(0)
}

pub fn exception_clear(c: &mut Call<'_>) -> Answer {
    if let Some(e) = c.env.pending_exception() {
        c.env.catch(e);
    }
    Ok(0)
}

pub fn fatal_error(c: &mut Call<'_>) -> Answer {
    Err(Trouble::Fatal(format!("JNI FatalError called: {}", c.name(1)?)))
}

// References.

pub fn push_frame(c: &mut Call<'_>) -> Answer {
    let n = c.env.locals().len();
    c.t().jni.frames.push(n);
    Ok(0)
}

pub fn pop_frame(c: &mut Call<'_>) -> Answer {
    let result = c.get(c.arg(1))?;
    if let Some(n) = c.t().jni.frames.pop() {
        c.env.locals().truncate(n);
    }
    Ok(c.local(result))
}

pub fn new_global(c: &mut Call<'_>) -> Answer {
    Ok(c.rt.refs.add_global(c.env, c.get(c.arg(1))?))
}

pub fn delete_global(c: &mut Call<'_>) -> Answer {
    c.rt.refs.drop_global(c.arg(1));
    Ok(0)
}

pub fn new_weak(c: &mut Call<'_>) -> Answer {
    Ok(c.rt.refs.add_weak(c.env, c.get(c.arg(1))?))
}

pub fn delete_weak(c: &mut Call<'_>) -> Answer {
    c.rt.refs.drop_weak(c.arg(1));
    Ok(0)
}

pub fn new_local(c: &mut Call<'_>) -> Answer {
    Ok(c.local(c.get(c.arg(1))?))
}

pub fn delete_local(c: &mut Call<'_>) -> Answer {
    let h = c.arg(1);
    if refs::is_local(h) {
        let floor = c.t().jni.floor;
        c.env.locals().remove(refs::place(h), floor);
    }
    Ok(0)
}

pub fn is_same(c: &mut Call<'_>) -> Answer {
    Ok((c.get(c.arg(1))? == c.get(c.arg(2))?) as u64)
}

pub fn reference_kind(c: &mut Call<'_>) -> Answer {
    Ok(c.rt.refs.kind(c.env, c.arg(1)))
}

pub fn monitor_enter(c: &mut Call<'_>) -> Answer {
    c.env.monitor_enter(c.object(1)?);
    Ok(0)
}

pub fn monitor_exit(c: &mut Call<'_>) -> Answer {
    let r = c.object(1)?;
    Ok(if c.env.monitor_exit(r).is_ok() { 0 } else { -1i64 as u64 })
}

pub fn java_vm(c: &mut Call<'_>) -> Answer {
    let (at, vm) = (c.arg(1), c.rt.java_vm.get().copied().unwrap_or(0));
    c.t().write_address(at, vm).map_err(|_| Trouble::from(call::Bad::Memory(at)))?;
    Ok(0)
}

// Methods.

fn method<'a>(c: &Call<'a>, id: u64) -> Result<&'a Method, Trouble> {
    c.env.method_at(user::host(id)).ok_or_else(|| Trouble::Fatal(format!("invalid jmethodID {id:#x}")))
}

pub fn method_id(c: &mut Call<'_>, is_static: bool) -> Answer {
    let (class, name, descriptor) = (c.class(1)?, c.name(2)?, c.name(3)?);
    c.env.initialize_class(class)?;
    // A name of null stands for the constructor.
    match c.env.find_method(class, &name, &descriptor).filter(|m| m.is_static() == is_static) {
        Some(m) => Ok(m.address()),
        None => {
            let kind = if is_static { "static" } else { "non-static" };
            let class = class.name();
            let text = format!("no {kind} method \"L{};.{name}{descriptor}\"", class.replace('.', "/"));
            Err(c.env.throw("java/lang/NoSuchMethodError", &text).into())
        }
    }
}

/// What decides about the code of a call.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The class of the object.
    Virtual,
    /// The method itself.
    Exact,
    Static,
}

pub fn call(c: &mut Call<'_>, target: Target, source: Source) -> Answer {
    let env = c.env;
    // While an exception waits, no Java code may run. Phones do something undefined here.
    if !env.exception().is_null() {
        return Err(Trouble::Thrown);
    }
    let m = method(c, c.arg(if target == Target::Exact { 3 } else { 2 }))?;
    let mut words = Words::new();
    if target != Target::Static {
        words.push(c.object(1)?.offset());
    }
    if m.is_static() != (target == Target::Static) {
        let kind = if m.is_static() { "static" } else { "non-static" };
        return Err(Trouble::Fatal(format!("call of the {kind} method {} as another kind", m.full_name())));
    }
    call::collect(c.abi(), c.cpu(), source, &m.shorty()[1..], &mut words, |h| c.rt.refs.get(env, h))?;
    let raw = env.invoke_words(m, words.as_slice(), target != Target::Virtual)?;
    c.give(m.shorty()[0], raw)
}

pub fn new_object(c: &mut Call<'_>, source: Source) -> Answer {
    let env = c.env;
    if !env.exception().is_null() {
        return Err(Trouble::Thrown);
    }
    let (class, m) = (c.class(1)?, method(c, c.arg(2))?);
    if !m.is_constructor() {
        return Err(Trouble::Fatal(format!("NewObject with {}, which is no constructor", m.full_name())));
    }
    let mut words = Words::new();
    call::collect(c.abi(), c.cpu(), source, &m.shorty()[1..], &mut words, |h| c.rt.refs.get(env, h))?;
    let made = env.construct(class, m, words.as_slice())?;
    Ok(c.local(made))
}

pub fn register_natives(c: &mut Call<'_>) -> Answer {
    let env = c.env;
    let (class, at, count) = (c.class(1)?, c.arg(2), c.int(3).max(0));
    for i in 0..count as u64 {
        let word = c.abi().word();
        let part = |k: u64| {
            c.t_ref()
                .read_address(at + word * (3 * i + k))
                .map_err(|_| Trouble::Fatal(format!("RegisterNatives with the invalid address {at:#x}")))
        };
        let (name, descriptor, function) = (part(0)?, part(1)?, part(2)?);
        let text = |at| c.text(at).map(|t| String::from_utf8_lossy(&t).into_owned());
        let (name, descriptor) = (text(name)?, text(descriptor)?);
        // Old libraries mark functions that are fast with this.
        let descriptor = descriptor.strip_prefix('!').unwrap_or(&descriptor);
        let Some(m) = env.find_method(class, &name, descriptor).filter(|m| m.is_native()) else {
            let text =
                format!("no native method \"L{};.{name}{descriptor}\"", class.name().replace('.', "/"));
            // The exception is pending, and the result says so too.
            let _ = env.throw("java/lang/NoSuchMethodError", &text);
            return Ok(-1i64 as u64);
        };
        let process = c.t().process().clone();
        env.set_native(m, super::code(process, c.rt.clone(), m, function))?;
    }
    Ok(0)
}

pub fn unregister_natives(c: &mut Call<'_>) -> Answer {
    // The methods keep their code. A library that replaces it registers again.
    c.t().process().note_missing("JNI: UnregisterNatives");
    Ok(0)
}

// Fields.

fn field<'a>(c: &Call<'a>, id: u64) -> Result<&'a Field, Trouble> {
    c.env.field_at(user::host(id)).ok_or_else(|| Trouble::Fatal(format!("invalid jfieldID {id:#x}")))
}

pub fn field_id(c: &mut Call<'_>, is_static: bool) -> Answer {
    let (class, name, descriptor) = (c.class(1)?, c.name(2)?, c.name(3)?);
    c.env.initialize_class(class)?;
    match c.env.find_field(class, &name, &descriptor, is_static) {
        Some(f) => {
            if is_static {
                c.env.initialize_class(f.class())?;
            }
            Ok(f.address())
        }
        None => {
            let kind = if is_static { "static " } else { "" };
            let class = class.name().replace('.', "/");
            let text = format!(
                "no \"{descriptor}\" {kind}field \"{name}\" in class \"L{class};\" or its superclasses"
            );
            Err(c.env.throw("java/lang/NoSuchFieldError", &text).into())
        }
    }
}

/// The object that has the field, checked so that a wrong one cannot reach other memory.
fn holder(c: &Call<'_>, f: &Field, is_static: bool) -> Result<Ref, Trouble> {
    if f.is_static() != is_static {
        return Err(Trouble::Fatal(format!("access to {f:?} with the wrong kind of function")));
    }
    if is_static {
        return Ok(Ref::NULL);
    }
    let r = c.object(1)?;
    if !c.env.class_of(r).is_subclass_of(f.class()) {
        return Err(Trouble::Fatal(format!("{} has no {f:?}", c.env.class_of(r).name())));
    }
    Ok(r)
}

pub fn get_field(c: &mut Call<'_>, is_static: bool) -> Answer {
    let f = field(c, c.arg(2))?;
    let raw = c.env.read_field(holder(c, f, is_static)?, f);
    c.give(f.letter(), raw)
}

pub fn set_field(c: &mut Call<'_>, letter: u8, is_static: bool) -> Answer {
    let f = field(c, c.arg(2))?;
    if f.letter() != letter {
        return Err(Trouble::Fatal(format!("{f:?} set as a {}", letter as char)));
    }
    let object = holder(c, f, is_static)?;
    let raw = match letter {
        b'L' => {
            let r = c.get(c.arg(3))?;
            check_type(c.env, f, r)?;
            r.to_raw()
        }
        b'F' => c.value(letter)? as u32 as u64,
        _ => call::normalize(letter, c.value(letter)?),
    };
    c.env.write_field(object, f, raw);
    Ok(0)
}

fn check_type(env: &Env, f: &Field, r: Ref) -> Result<(), Trouble> {
    if r.is_null() || env.fits_field(f, r)? {
        return Ok(());
    }
    Err(Trouble::Fatal(format!("{f:?} set to a {}", env.class_of(r).name())))
}
