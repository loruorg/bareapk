//! `addJavascriptInterface`: Java objects that scripts can call, with the conversions of both sides.

use bareapk_vm::{Env, Ref, Thrown, Value};
use bareapk_web::page::{ObjectCall, ScriptValue};
use parking_lot::Mutex;

use super::view::{Slot, V, View};
use crate::java;

const ANNOTATION: &str = "android/webkit/JavascriptInterface";
/// Since Android 4.2 only annotated methods can be called.
const ANNOTATED: i32 = 17;

/// What of a view talks to its page besides the callbacks.
#[derive(Default)]
pub(super) struct Objects {
    pub ports: super::messages::Ports,
    /// The editor that the input method has now.
    pub connection: Mutex<Option<bareapk_vm::Weak>>,
}

/// The `ArrayList` with all objects of a view. The place in it is the number of an object.
fn list(env: &Env, view: &View) -> Result<Ref, Thrown> {
    let known = view.get(env, Slot::Objects)?;
    if !known.is_null() {
        return Ok(known);
    }
    let made = env.new_object("java/util/ArrayList", "()V", ())?;
    view.set(env, Slot::Objects, made)?;
    Ok(made)
}

/// Gives an object a number, or finds the one that it has.
fn number(env: &Env, view: &View, object: Ref) -> Result<u64, Thrown> {
    let list = list(env, view)?;
    let count: i32 = env.call(list, "size", "()I", ())?;
    for n in 0..count {
        if env.call::<Ref>(list, "get", "(I)Ljava/lang/Object;", (n,))? == object {
            return Ok(n as u64);
        }
    }
    env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (object,))?;
    Ok(count as u64)
}

/// The public methods of an object that scripts may call, as `Method` objects.
fn methods(env: &Env, view: &View, object: Ref) -> Result<Vec<Ref>, Thrown> {
    let class = env.class_of(object).object();
    let all: Ref = env.call(class, "getMethods", "()[Ljava/lang/reflect/Method;", ())?;
    let annotation = env.find_class(ANNOTATION)?.object();
    let is_open = view.web.session.app.manifest.target_sdk < ANNOTATED;
    let mut out = Vec::new();
    for method in env.elements::<Ref>(all)?.iter() {
        let text = "(Ljava/lang/Class;)Z";
        let is_own = is_open && name_of(env, method)? != "getClass";
        if is_own || env.call::<bool>(method, "isAnnotationPresent", text, (annotation,))? {
            out.push(method);
        }
    }
    Ok(out)
}

fn name_of(env: &Env, method: Ref) -> Result<String, Thrown> {
    env.string(env.call(method, "getName", "()Ljava/lang/String;", ())?)
}

fn names(env: &Env, view: &View, object: Ref) -> Result<Vec<String>, Thrown> {
    let mut names = Vec::new();
    for method in methods(env, view, object)? {
        let name = name_of(env, method)?;
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

/// `WebViewProvider.init` with the objects of the constructor for tests of the platform.
pub(super) fn init(view: &V, env: &Env, objects: Ref) -> Result<(), Thrown> {
    if let Some(object) = view.java(env) {
        // It is a group of views, and those draw nothing of their own unless they say so.
        env.call::<()>(object, "setWillNotDraw", "(Z)V", (false,))?;
        // A page shows by itself which part has the focus. Android would darken all of it after the first key.
        env.call::<()>(object, "setDefaultFocusHighlightEnabled", "(Z)V", (false,))?;
    }
    if objects.is_null() {
        return Ok(());
    }
    let entries: Ref = env.call(objects, "entrySet", "()Ljava/util/Set;", ())?;
    let each: Ref = env.call(entries, "iterator", "()Ljava/util/Iterator;", ())?;
    while env.call::<bool>(each, "hasNext", "()Z", ())? {
        let entry: Ref = env.call(each, "next", "()Ljava/lang/Object;", ())?;
        let name = java::string(env, env.call(entry, "getKey", "()Ljava/lang/Object;", ())?)?;
        add(view, env, env.call(entry, "getValue", "()Ljava/lang/Object;", ())?, name)?;
    }
    Ok(())
}

pub(super) fn add(view: &V, env: &Env, object: Ref, name: Option<String>) -> Result<(), Thrown> {
    let Some(name) = name.filter(|_| !object.is_null()) else { return Ok(()) };
    view.web.open_bridge(env)?;
    let id = number(env, view, object)?;
    let methods = names(env, view, object)?;
    view.page().add_object(name, id, methods);
    Ok(())
}

pub(super) fn remove(view: &V, _: &Env, name: Option<String>) {
    let Some(name) = name else { return };
    if let Some(page) = view.open_page() {
        page.remove_object(name);
    }
}

/// Runs a method for a script, on the thread for that.
pub(super) fn call(env: &Env, view: &View, call: ObjectCall) -> Result<ScriptValue, String> {
    match run(env, view, &call) {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Err("Method not found".into()),
        Err(thrown) => {
            let trace = env.describe(env.catch(thrown));
            view.web.session.log.write(0, bareapk_control::LogLevel::Warn, "System.err".into(), trace);
            Err("Java exception was raised during method invocation".into())
        }
    }
}

fn run(env: &Env, view: &View, call: &ObjectCall) -> Result<Option<ScriptValue>, Thrown> {
    let list = list(env, view)?;
    let count: i32 = env.call(list, "size", "()I", ())?;
    if call.object >= count as u64 {
        return Ok(None);
    }
    let object: Ref = env.call(list, "get", "(I)Ljava/lang/Object;", (call.object as i32,))?;
    for method in methods(env, view, object)? {
        if name_of(env, method)? != call.method {
            continue;
        }
        let types: Ref = env.call(method, "getParameterTypes", "()[Ljava/lang/Class;", ())?;
        let types: Vec<Ref> = env.elements::<Ref>(types)?.iter().collect();
        if types.len() != call.arguments.len() {
            continue;
        }
        let arguments = env.ref_vec();
        for (ty, value) in types.iter().zip(&call.arguments) {
            arguments.push(to_java(env, list, *ty, value)?);
        }
        let arguments = arguments.to_array(env.find_class("java/lang/Object")?)?;
        // The class of the object need not be public.
        env.call::<()>(method, "setAccessible", "(Z)V", (true,))?;
        let text = "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;";
        let result: Ref = env.call(method, "invoke", text, (object, arguments))?;
        let returns: Ref = env.call(method, "getReturnType", "()Ljava/lang/Class;", ())?;
        return from_java(env, view, returns, result).map(Some);
    }
    Ok(None)
}

fn number_text(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { n.to_string() }
}

/// A value of a script as an object for a parameter of a class, by the rules of Android's web view.
fn to_java(env: &Env, list: Ref, ty: Ref, value: &ScriptValue) -> Result<Ref, Thrown> {
    let name = env.string(env.call(ty, "getName", "()Ljava/lang/String;", ())?)?;
    let n = match value {
        ScriptValue::Number(n) => *n,
        _ => 0.0,
    };
    let boxed = |v: Value| env.box_value(v);
    match name.as_str() {
        "boolean" => return boxed(Value::Boolean(matches!(value, ScriptValue::Bool(true)))),
        "byte" => return boxed(Value::Byte(n as i64 as i8)),
        "short" => return boxed(Value::Short(n as i64 as i16)),
        "char" => return boxed(Value::Char(n as i64 as u16)),
        "int" => return boxed(Value::Int(n as i64 as i32)),
        "long" => return boxed(Value::Long(n as i64)),
        "float" => return boxed(Value::Float(n as f32)),
        "double" => return boxed(Value::Double(n)),
        "java.lang.String" => {
            let text = match value {
                ScriptValue::Text(text) => text.clone(),
                ScriptValue::Number(n) => number_text(*n),
                ScriptValue::Bool(b) => b.to_string(),
                ScriptValue::Undefined => "undefined".into(),
                _ => return Ok(Ref::NULL),
            };
            return env.new_string(&text);
        }
        _ => {}
    }
    match value {
        ScriptValue::Object { id, .. } => {
            let object: Ref = env.call(list, "get", "(I)Ljava/lang/Object;", (*id as i32,))?;
            let fits: bool = env.call(ty, "isInstance", "(Ljava/lang/Object;)Z", (object,))?;
            Ok(if fits { object } else { Ref::NULL })
        }
        ScriptValue::List(items) if name.starts_with('[') => {
            let numbers = || items.iter().map(|v| if let ScriptValue::Number(n) = v { *n } else { 0.0 });
            match &name[1..] {
                "Z" => env.new_array_from(
                    &items.iter().map(|v| matches!(v, ScriptValue::Bool(true))).collect::<Vec<_>>(),
                ),
                "B" => env.new_array_from(&numbers().map(|n| n as i64 as i8).collect::<Vec<_>>()),
                "S" => env.new_array_from(&numbers().map(|n| n as i64 as i16).collect::<Vec<_>>()),
                "C" => env.new_array_from(&numbers().map(|n| n as i64 as u16).collect::<Vec<_>>()),
                "I" => env.new_array_from(&numbers().map(|n| n as i64 as i32).collect::<Vec<_>>()),
                "J" => env.new_array_from(&numbers().map(|n| n as i64).collect::<Vec<_>>()),
                "F" => env.new_array_from(&numbers().map(|n| n as f32).collect::<Vec<_>>()),
                "D" => env.new_array_from(&numbers().collect::<Vec<_>>()),
                "Ljava.lang.String;" => {
                    let texts = env.ref_vec();
                    for item in items {
                        texts.push(match item {
                            ScriptValue::Text(text) => env.new_string(text)?,
                            _ => Ref::NULL,
                        });
                    }
                    texts.to_array(env.find_class("java/lang/String")?)
                }
                _ => Ok(Ref::NULL),
            }
        }
        _ => Ok(Ref::NULL),
    }
}

/// The result of a method for the script. Arrays are not passed on, as on a phone.
fn from_java(env: &Env, view: &View, returns: Ref, result: Ref) -> Result<ScriptValue, Thrown> {
    let name = env.string(env.call(returns, "getName", "()Ljava/lang/String;", ())?)?;
    if name == "void" || name.starts_with('[') {
        return Ok(ScriptValue::Undefined);
    }
    if result.is_null() {
        return Ok(if name == "java.lang.String" { ScriptValue::Undefined } else { ScriptValue::Null });
    }
    if name == "java.lang.String" {
        return Ok(ScriptValue::Text(env.string(result)?));
    }
    let is_primitive: bool = env.call(returns, "isPrimitive", "()Z", ())?;
    if let Some(value) = env.unbox(result).filter(|_| is_primitive) {
        return Ok(match value {
            Value::Boolean(b) => ScriptValue::Bool(b),
            Value::Byte(n) => ScriptValue::Number(n.into()),
            Value::Short(n) => ScriptValue::Number(n.into()),
            Value::Char(n) => ScriptValue::Number(n.into()),
            Value::Int(n) => ScriptValue::Number(n.into()),
            Value::Long(n) => ScriptValue::Number(n as f64),
            Value::Float(n) => ScriptValue::Number(n.into()),
            Value::Double(n) => ScriptValue::Number(n),
            _ => ScriptValue::Undefined,
        });
    }
    let id = number(env, view, result)?;
    Ok(ScriptValue::Object { id, methods: names(env, view, result)? })
}
