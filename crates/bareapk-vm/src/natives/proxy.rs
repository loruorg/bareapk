//! `java.lang.reflect.Proxy`: classes that hand each call to an `InvocationHandler`.

use std::sync::atomic::Ordering::Relaxed;

use crate::class::at::At;
use crate::class::synth::{self, Member};
use crate::class::{Class, Method, flag, link};
use crate::object::{Ref, Value};
use crate::registry::NativeCode;
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/reflect/Proxy").method(
        "generateProxy",
        "(Ljava/lang/String;[Ljava/lang/Class;Ljava/lang/ClassLoader;[Ljava/lang/reflect/Method;[[Ljava/lang/Class;)Ljava/lang/Class;",
        generate,
    );
}

fn generate(
    env: &Env,
    name: String,
    interfaces: Ref,
    loader: Ref,
    methods: Ref,
    throws: Ref,
) -> Result<Ref, Thrown> {
    let known = env.vm().known();
    let loader = env.loader_of_object(loader)?;
    let interfaces: Vec<&'static Class> =
        env.elements::<Ref>(interfaces)?.iter().map(|c| env.class_static(c)).collect();
    let descriptor = crate::class::loader::descriptor_of(&name.replace('.', "/"));
    let mut class = link::made_class(env, loader, &descriptor, known.proxy, &interfaces)?;
    class.flags |= flag::PROXY;
    let Some(init) = known.proxy.find_own_method("<init>", "(Ljava/lang/reflect/InvocationHandler;)V") else {
        return Err(env.throw("java/lang/NoSuchMethodError", "constructor of java.lang.reflect.Proxy"));
    };
    let (members, codes) = parts(env, init, methods)?;
    let class = synth::finish(env, class, members, codes, 1, Vec::new())?;
    if let Some(a) = class.attached() {
        let _ = a.throws.set(env.global(throws));
    }
    if let Some(maker) = &env.vm().maker {
        maker.note_proxy(Proxy { class: At::of(Some(class)), methods, throws });
    }
    Ok(loader.note(class).object())
}

type Parts = (Vec<Member>, Vec<&'static NativeCode>);

/// The constructor, and a method for each `java.lang.reflect.Method` in an array.
fn parts(env: &Env, init: &'static Method, methods: Ref) -> Result<Parts, Thrown> {
    let mut members = vec![Member::like(init)];
    let mut codes = vec![env.vm().keep(NativeCode::raw(move |env, _, args| env.invoke_raw(init, args)))];
    for (i, m) in env.elements::<Ref>(methods)?.iter().enumerate() {
        let origin = env.method_of_object(m);
        members.push(Member::Of(origin));
        // The same `Method` object for each call, as handlers can expect.
        let object = env.global(m);
        let code = NativeCode::raw(move |env, me, args| call(env, me, origin, object.get(env), i, args));
        codes.push(env.vm().keep(code));
    }
    Ok((members, codes))
}

/// A proxy class in a start image, with the arrays that it was made from.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Proxy {
    pub class: At<Class>,
    pub methods: Ref,
    pub throws: Ref,
}

impl Env {
    /// Gives a proxy class of a start image its Rust code, which an image cannot have.
    pub(crate) fn connect_proxy(&self, proxy: &'static Proxy) -> Result<(), Thrown> {
        let Some(class) = proxy.class.get() else { return Ok(()) };
        let Some(init) = class.parent().and_then(|p| p.direct_methods().iter().find(|m| is_proxy_init(m)))
        else {
            return Err(self.throw("java/lang/NoSuchMethodError", "constructor of java.lang.reflect.Proxy"));
        };
        let (members, codes) = parts(self, init, proxy.methods)?;
        for (method, code) in class.methods().iter().zip(codes) {
            self.vm().space().set_native(method.native.load(Relaxed), code);
        }
        let throws = std::sync::OnceLock::from(self.global(proxy.throws));
        class.attach(self.vm().keep(synth::Attached { members, fields: Vec::new(), throws }));
        Ok(())
    }
}

fn is_proxy_init(m: &Method) -> bool {
    m.name_bytes() == b"<init>" && m.descriptor() == "(Ljava/lang/reflect/InvocationHandler;)V"
}

fn call(
    env: &Env,
    me: &Method,
    origin: &'static Method,
    method: Ref,
    index: usize,
    args: &[u32],
) -> Result<u64, Thrown> {
    let this = Ref::from_offset(args[0]);
    let handler: Ref = env.load_at(this, env.vm().known().proxy_handler, Relaxed);
    if handler.is_null() {
        return Err(env.throw_null("the proxy has no handler"));
    }
    let letters = &origin.letters()[1..];
    let boxes = if letters.is_empty() {
        Ref::NULL
    } else {
        let list = env.ref_vec();
        let mut at = 1;
        for letter in letters {
            let mut raw = u64::from(args[at]);
            at += 1;
            if matches!(letter, b'J' | b'D') {
                raw |= u64::from(args[at]) << 32;
                at += 1;
            }
            list.push(env.box_value(Value::from_raw(*letter, raw))?);
        }
        list.to_array(env.vm().known().object)?
    };
    let descriptor = "(Ljava/lang/Object;Ljava/lang/reflect/Method;[Ljava/lang/Object;)Ljava/lang/Object;";
    let result = match env.call::<Ref>(handler, "invoke", descriptor, (this, method, boxes)) {
        Ok(r) => r,
        Err(t) => return Err(undeclared(env, me, index, t)),
    };
    let ret = origin.types().1;
    if ret == b"V" {
        return Ok(0);
    }
    let ty = env.type_class(origin.class_static(), ret)?;
    if ty.is_primitive() && result.is_null() {
        let text = format!("Expected to unbox a '{}' primitive type but was returned null", ty.name());
        return Err(env.throw_null(&text));
    }
    let value = if ty.is_primitive() {
        env.unbox(result).filter(|v| v.letter() == ty.letter)
    } else {
        env.convert(result, ty)
    };
    match value {
        Some(v) => Ok(v.to_raw()),
        None => {
            let text = format!(
                "Couldn't convert result of type {} to {}",
                env.class_of(result).name(),
                crate::class::source_name(ret)
            );
            Err(env.throw("java/lang/ClassCastException", &text))
        }
    }
}

/// Checked exceptions that the interface does not declare arrive in an `UndeclaredThrowableException`.
fn undeclared(env: &Env, me: &Method, index: usize, thrown: Thrown) -> Thrown {
    let e = env.catch(thrown);
    let class = env.class_of_static(e);
    let is_unchecked = |name| env.find_class_static(name).is_ok_and(|c| class.is_subclass_of(c));
    if is_unchecked("java/lang/RuntimeException") || is_unchecked("java/lang/Error") {
        return env.throw_object(e);
    }
    let declared = || -> Result<bool, Thrown> {
        let Some(all) = me.class().attached().and_then(|a| a.throws.get()) else { return Ok(false) };
        let list = env.elements::<Ref>(all.get(env))?.get(index);
        if list.is_null() {
            return Ok(false);
        }
        Ok(env.elements::<Ref>(list)?.iter().any(|c| class.is_subclass_of(env.class_static(c))))
    };
    match declared() {
        Ok(true) => env.throw_object(e),
        Ok(false) => {
            let args = (e,);
            match env.new_object(
                "java/lang/reflect/UndeclaredThrowableException",
                "(Ljava/lang/Throwable;)V",
                args,
            ) {
                Ok(w) => env.throw_object(w),
                Err(t) => t,
            }
        }
        Err(t) => t,
    }
}
