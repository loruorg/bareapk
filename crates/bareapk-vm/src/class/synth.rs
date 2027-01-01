//! Classes that are made at run time: proxies, and system services whose methods are Rust code.

use std::borrow::Cow;
use std::sync::Arc;

use bareapk_dex::access;

use super::defaults::Signatures;
use super::{Class, Draft, Field, Implements, Method, link, mutf8_str};
use crate::hash;
use crate::object::{Ref, Value};
use crate::registry::{Arg, NativeCode};
use crate::{Env, Thrown};

/// A method of a runtime-made class. A session has more than a thousand, so most are only the name of another one.
pub(crate) enum Member {
    /// Stands for the method of an interface or superclass.
    Of(&'static Method),
    Own(Box<Signature>),
}

pub(crate) struct Signature {
    name: &'static [u8],
    params: Vec<&'static [u8]>,
    ret: &'static [u8],
}

/// What belongs to a runtime-made class.
#[derive(Default)]
pub(crate) struct Attached {
    pub members: Vec<Member>,
    /// Names and types of static fields.
    pub fields: Vec<(&'static str, &'static str)>,
    /// Exceptions that each method of a proxy declares.
    pub throws: std::sync::OnceLock<crate::Global>,
}

fn attached(class: &Class) -> &Attached {
    class.attached().expect("a class without a DEX file was made at run time")
}

fn member(m: &Method) -> &Member {
    &attached(m.class_static()).members[m.index as usize]
}

/// Rust code gives fields plain names, whose bytes are the same in modified UTF-8.
pub(super) fn field_name(f: &Field) -> &str {
    attached(f.class()).fields[f.index as usize].0
}

pub(super) fn field_type(f: &Field) -> &[u8] {
    attached(f.class()).fields[f.index as usize].1.as_bytes()
}

pub(super) fn method_name(m: &Method) -> Cow<'_, str> {
    mutf8_str(member(m).name())
}

pub(super) fn method_name_bytes(m: &Method) -> &'static [u8] {
    member(m).name()
}

pub(super) fn method_descriptor(m: &Method) -> String {
    member(m).descriptor()
}

pub(super) fn method_types(m: &Method) -> (Vec<&'static [u8]>, &'static [u8]) {
    member(m).types()
}

/// The method that a member stands for.
pub(crate) fn origin(m: &Method) -> Option<&'static Method> {
    match member(m) {
        Member::Of(origin) => Some(origin),
        Member::Own(_) => None,
    }
}

impl Member {
    fn own(name: &'static [u8], params: Vec<&'static [u8]>, ret: &'static [u8]) -> Member {
        Member::Own(Box::new(Signature { name, params, ret }))
    }

    /// A constructor like that of the superclass.
    pub fn like(init: &'static Method) -> Member {
        let (params, ret) = init.types();
        Member::own(init.name_bytes(), params, ret)
    }

    fn name(&self) -> &'static [u8] {
        match self {
            Member::Of(origin) => origin.name_bytes(),
            Member::Own(own) => own.name,
        }
    }

    fn types(&self) -> (Vec<&'static [u8]>, &'static [u8]) {
        match self {
            Member::Of(origin) => origin.types(),
            Member::Own(own) => (own.params.clone(), own.ret),
        }
    }

    fn descriptor(&self) -> String {
        let (params, ret) = self.types();
        let params: String = params.iter().map(|p| mutf8_str(p)).collect();
        format!("({params}){}", mutf8_str(ret))
    }
}

/// A call of a method that Rust code implements.
pub struct Invocation<'a> {
    this: Ref,
    method: &'a Method,
    args: &'a [u32],
}

impl<'a> Invocation<'a> {
    /// The object on which the method was called.
    pub fn this(&self) -> Ref {
        self.this
    }

    /// The method of the interface.
    pub fn method(&self) -> &'a Method {
        self.method
    }

    /// Runs the code that the superclass has for this method, with the same arguments, as `super.method(...)` does.
    pub fn inherited(&self, env: &Env) -> Result<Value, Thrown> {
        let words = [&[self.this.offset()], self.args].concat();
        let raw = env.invoke_raw(env.keep_method(self.method), &words)?;
        Ok(Value::from_raw(self.method.letters()[0], raw))
    }

    /// Calls the same method of another object with the same arguments.
    pub fn on(&self, env: &Env, object: Ref) -> Result<Value, Thrown> {
        let (name, descriptor) = (self.method.name(), self.method.descriptor());
        let found = object.non_null().and_then(|o| env.class_of_static(o).find_method(&name, &descriptor));
        let Some(method) = found else {
            return Err(env.throw("java/lang/AbstractMethodError", &self.method.full_name()));
        };
        let words = [&[object.offset()], self.args].concat();
        let raw = env.invoke_raw(env.keep_method(method), &words)?;
        Ok(Value::from_raw(self.method.letters()[0], raw))
    }

    /// Number of arguments without `this`.
    pub fn len(&self) -> usize {
        self.method.letters().len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn raw(&self, i: usize) -> Option<(u8, u64)> {
        let letters = &self.method.letters()[1..];
        let letter = *letters.get(i)?;
        let at = link::words_of(&letters[..i]) as usize;
        let low = u64::from(self.args[at]);
        let wide = matches!(letter, b'J' | b'D');
        Some((letter, if wide { low | u64::from(self.args[at + 1]) << 32 } else { low }))
    }

    /// The value of an argument, or None if the method has fewer.
    pub fn arg(&self, i: usize) -> Option<Value> {
        self.raw(i).map(|(letter, raw)| Value::from_raw(letter, raw))
    }

    /// An argument as a Rust type. Throws if the method has another type there.
    pub fn get<T: Arg>(&self, env: &Env, i: usize) -> Result<T, Thrown> {
        match self.raw(i) {
            Some((letter, raw)) if letter == T::LETTER => T::from_arg(env, raw),
            _ => {
                let text =
                    format!("argument {i} of {} is not a {}", self.method.full_name(), T::LETTER as char);
                Err(env.throw("java/lang/InternalError", &text))
            }
        }
    }
}

/// Rust code behind the methods of interfaces. One value serves all objects of its class.
pub trait Dispatch: Send + Sync + 'static {
    /// Runs a method. The kind of the result must be that of the method.
    fn call(&self, env: &Env, call: &Invocation<'_>) -> Result<Value, Thrown>;
}

impl<F> Dispatch for F
where
    F: Fn(&Env, &Invocation<'_>) -> Result<Value, Thrown> + Send + Sync + 'static,
{
    fn call(&self, env: &Env, call: &Invocation<'_>) -> Result<Value, Thrown> {
        self(env, call)
    }
}

fn shorty_of(params: &[&'static [u8]], ret: &[u8]) -> Vec<u8> {
    let letter = |d: &[u8]| if d[0] == b'[' { b'L' } else { d[0] };
    std::iter::once(letter(ret)).chain(params.iter().map(|p| letter(p))).collect()
}

/// Finishes a class whose members are `members` with the code in `codes`. The first `direct` ones are constructors. All
/// fields are static.
pub(crate) fn finish(
    env: &Env,
    class: Draft,
    members: Vec<Member>,
    codes: Vec<&'static NativeCode>,
    direct: u32,
    fields: Vec<(&'static str, &'static str)>,
) -> Result<&'static Class, Thrown> {
    let statics = fields.len();
    finish_parts(env, class, members, codes, Direct { constructors: direct, statics: 0 }, fields, statics)
}

/// How many of the first members are constructors, and how many after them are static methods.
struct Direct {
    constructors: u32,
    statics: u32,
}

/// Finishes a class. The first `static_fields` fields are static, and the others belong to each object.
fn finish_parts(
    env: &Env,
    mut class: Draft,
    members: Vec<Member>,
    codes: Vec<&'static NativeCode>,
    direct: Direct,
    fields: Vec<(&'static str, &'static str)>,
    static_fields: usize,
) -> Result<&'static Class, Thrown> {
    let vm = env.vm();
    let row = |(i, (_, ty)): (usize, &(&str, &str))| {
        let kind = if i < static_fields { access::STATIC } else { 0 };
        let letter = if ty.len() == 1 { ty.as_bytes()[0] } else { b'L' };
        (i as u32, access::PRIVATE | kind, letter)
    };
    let rows: Vec<link::FieldRow> = fields.iter().enumerate().map(row).collect();
    link::set_fields(vm, &mut class, &rows, static_fields);
    let mut methods = Vec::with_capacity(members.len());
    // Many methods in a row can have the same code.
    let mut last: Option<(&NativeCode, u32)> = None;
    for (i, (m, code)) in members.iter().zip(codes).enumerate() {
        let flags = if (i as u32) < direct.constructors {
            access::PUBLIC | access::CONSTRUCTOR
        } else if (i as u32) < direct.constructors + direct.statics {
            access::PUBLIC | access::STATIC
        } else {
            let keep = access::PUBLIC | access::PROTECTED | access::VARARGS;
            let Member::Of(origin) = m else {
                return Err(env.throw("java/lang/InternalError", "a method of nobody"));
            };
            origin.access & keep | access::FINAL
        };
        let (letters, hash) = match m {
            Member::Of(origin) => (origin.letters(), origin.hash),
            Member::Own(own) => {
                let descriptor = hash::add(hash::START, m.descriptor().as_bytes());
                (vm.keep_slice(&shorty_of(&own.params, own.ret)), hash::method(own.name, descriptor))
            }
        };
        let mut method = link::new_method(letters, flags, i as u32, hash);
        method.access |= super::mflag::REPLACED;
        let known = last.filter(|(same, _)| std::ptr::eq(*same, code)).map(|(_, at)| at);
        let Some(at) = known.or_else(|| vm.space().add_native(code)) else {
            return Err(env.throw("java/lang/OutOfMemoryError", "too many native methods"));
        };
        last = Some((code, at));
        method.native = std::sync::atomic::AtomicU32::new(at);
        methods.push(method);
    }
    class.direct_count = direct.constructors + direct.statics;
    class.attached = Some(Attached { members, fields, throws: std::sync::OnceLock::new() });
    link::finish(env, class, methods)
}

/// A class to make with [`Env::make_class`].
pub struct ClassSpec<'a> {
    /// With slashes: `bareapk/service/Clipboard`.
    pub name: &'a str,
    pub superclass: &'a str,
    pub interfaces: &'a [&'a str],
    /// The class whose constructor without parameters runs for a new object: the superclass, or one above it.
    pub constructor_of: &'a str,
    /// Each object has the field `peer`, a `long` for the number of a Rust value.
    pub has_peer: bool,
}

impl Env {
    /// Makes a class that implements interfaces with Rust code, for example a system service:
    /// `extends android.os.Binder implements android.content.IClipboard`.
    ///
    /// Each abstract method of the superclass, and of the interfaces that it does not have, goes to `dispatch`. The class has one
    /// constructor without parameters. It belongs to the boot class loader.
    pub fn make_class(&self, spec: &ClassSpec<'_>, dispatch: Arc<dyn Dispatch>) -> Result<&Class, Thrown> {
        self.make_subclass(spec, &[], dispatch)
    }

    /// Like [`Env::make_class`], and the methods `overrides` of the superclass go to `dispatch` too, for example
    /// `("onCreate", "(Landroid/os/Bundle;)V")`. They can be abstract. [`Invocation::inherited`] runs what they replace.
    pub fn make_subclass(
        &self,
        spec: &ClassSpec<'_>,
        overrides: &[(&str, &str)],
        dispatch: Arc<dyn Dispatch>,
    ) -> Result<&Class, Thrown> {
        let superclass = self.find_class_static(spec.superclass)?;
        let interfaces: Vec<&'static Class> =
            spec.interfaces.iter().map(|i| self.find_class_static(i)).collect::<Result<_, _>>()?;
        let descriptor = super::loader::descriptor_of(spec.name);
        let loader = self.vm().boot_loader();
        if loader.known(&descriptor).is_some() {
            return Err(self.throw("java/lang/LinkageError", &format!("{} exists already", spec.name)));
        }
        let mut wanted = Signatures::with_room(MANY);
        for (name, types) in overrides {
            let found = superclass.find_method(name, types);
            let found = found.filter(|m| !m.is_static() && m.access & (access::FINAL | access::PRIVATE) == 0);
            wanted.add(found.ok_or_else(|| {
                let text = format!("{} has no method {name}{types} to replace", superclass.name());
                self.throw("java/lang/NoSuchMethodError", &text)
            })?);
        }
        superclass
            .without_code()
            .chain(abstract_methods(superclass, &interfaces))
            .for_each(|m| wanted.add(m));
        let class = link::made_class(self, loader, &descriptor, superclass, &interfaces)?;
        let born = self.find_class_static(spec.constructor_of)?;
        let Some(init) = born.find_own_method("<init>", "()V") else {
            let text = format!("{} has no constructor without parameters", born.name());
            return Err(self.throw("java/lang/NoSuchMethodError", &text));
        };
        let wanted = wanted.into_methods();
        let mut members = vec![Member::own(b"<init>", vec![], b"V")];
        let mut codes = vec![self.vm().keep(NativeCode::raw(move |env, _, args| env.invoke_raw(init, args)))];
        codes.resize(1 + wanted.len(), self.vm().keep(dispatched(dispatch)));
        members.extend(wanted.into_iter().map(Member::Of));
        let fields = if spec.has_peer { vec![(PEER, "J")] } else { Vec::new() };
        let direct = Direct { constructors: 1, statics: 0 };
        Ok(loader.note(finish_parts(self, class, members, codes, direct, fields, 0)?))
    }
}

/// A static method of a runtime-made class: its name, its parameter types, its result and its code.
pub(crate) type StaticMethod = (&'static str, Vec<&'static str>, &'static str, NativeCode);

/// A usual size of a service of the system, for tables that can hold more.
const MANY: usize = 256;

/// The field of a class made with [`Env::make_kind`] that names the Rust value of an object.
pub(crate) const PEER: &str = "peer";

impl Env {
    /// Makes a class like [`Env::make_class`] that can also extend an abstract class and replace methods of it. It has all
    /// constructors of its superclass, and a field for a Rust value. `replaces` picks the methods of the superclass that
    /// have code and go to `dispatch` all the same.
    pub(crate) fn make_kind(
        &self,
        spec: &ClassSpec<'_>,
        statics: Vec<StaticMethod>,
        replaces: impl Fn(&Method) -> bool,
        dispatch: Arc<dyn Dispatch>,
    ) -> Result<&'static Class, Thrown> {
        let superclass = self.find_class_static(spec.superclass)?;
        let interfaces: Vec<&'static Class> =
            spec.interfaces.iter().map(|i| self.find_class_static(i)).collect::<Result<_, _>>()?;
        let descriptor = super::loader::descriptor_of(spec.name);
        let loader = self.vm().boot_loader();
        let class = link::made_class(self, loader, &descriptor, superclass, &interfaces)?;
        let (mut members, mut codes) = (Vec::new(), Vec::new());
        for init in superclass.direct_methods().iter().filter(|m| m.is_constructor() && !m.is_static()) {
            members.push(Member::like(init));
            codes.push(self.vm().keep(NativeCode::raw(move |env, _, args| env.invoke_raw(init, args))));
        }
        let direct = Direct { constructors: members.len() as u32, statics: statics.len() as u32 };
        for (name, params, ret, code) in statics {
            let params = params.into_iter().map(str::as_bytes).collect();
            members.push(Member::own(name.as_bytes(), params, ret.as_bytes()));
            codes.push(self.vm().keep(code));
        }
        let mut wanted = Signatures::with_room(MANY);
        let inherited = (0..superclass.vtable_len).map(|s| superclass.vtable_method(s));
        let inherited = inherited.filter(|m| m.is_abstract() || m.access & access::FINAL == 0 && replaces(m));
        inherited.for_each(|m| wanted.add(m));
        // Methods of interfaces that have code of their own already are replaced too, if somebody wants to.
        let with_code = every_interface(&interfaces).flat_map(Class::virtual_methods);
        let with_code = with_code.filter(|m| !m.is_abstract() && replaces(m));
        abstract_methods(superclass, &interfaces).chain(with_code).for_each(|m| wanted.add(m));
        let wanted = wanted.into_methods();
        codes.resize(members.len() + wanted.len(), self.vm().keep(dispatched(dispatch)));
        members.extend(wanted.into_iter().map(Member::Of));
        let fields = vec![(PEER, "J")];
        Ok(loader.note(finish_parts(self, class, members, codes, direct, fields, 0)?))
    }
}

/// Code for all methods that hand their calls to `dispatch`.
fn dispatched(dispatch: Arc<dyn Dispatch>) -> NativeCode {
    NativeCode::raw(move |env, me, args| {
        let Some(m) = origin(me) else {
            return Err(
                env.throw("java/lang/InternalError", &format!("{} stands for no method", me.full_name()))
            );
        };
        let call = Invocation { this: Ref::from_offset(args[0]), method: m, args: &args[1..] };
        let value = dispatch.call(env, &call)?;
        if value.letter() != m.letters()[0] {
            let text = format!("Rust code returned {value:?} for {}", m.full_name());
            return Err(env.throw("java/lang/InternalError", &text));
        }
        Ok(value.to_raw())
    })
}

/// The interfaces and those that they extend.
fn every_interface(interfaces: &[&'static Class]) -> impl Iterator<Item = &'static Class> {
    interfaces.iter().flat_map(|i| i.rows().iter().map(Implements::interface).chain(std::iter::once(*i)))
}

/// The methods of the interfaces that need code. Those of several interfaces can be alike.
fn abstract_methods(
    superclass: &'static Class,
    interfaces: &[&'static Class],
) -> impl Iterator<Item = &'static Method> {
    let has_code = |m: &Method| {
        let mut inherited = superclass.slots_with(m.hash).map(|s| superclass.vtable_method(s));
        inherited.any(|s| !s.is_abstract() && s.access & access::PUBLIC != 0 && s.same_signature(m))
    };
    let all = every_interface(interfaces).flat_map(Class::virtual_methods);
    all.filter(move |m| m.is_abstract() && !has_code(m))
}
