//! Annotations of classes and members, and the facts that compilers store as annotations.

use bareapk_dex::{
    Annotation, AnnotationSet, Dex, EncodedAnnotation, EncodedArray, Value as DexValue, Visibility,
};

use super::reflect::proxy_origin;
use crate::class::{Class, Field, Method};
use crate::object::{Ref, Value};
use crate::{Env, Registry, Thrown};

type Set = AnnotationSet<'static>;

const ANNOTATION: &str = "(Ljava/lang/Class;)Ljava/lang/annotation/Annotation;";

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/Class")
        .method("getDeclaredAnnotation", ANNOTATION, |env: &Env, this: Ref, of: Ref| {
            let class = env.class_static(this);
            one(env, class, class_set(class), of)
        })
        .method("getDeclaredAnnotations", "()[Ljava/lang/annotation/Annotation;", |env: &Env, this: Ref| {
            let class = env.class_static(this);
            all(env, class, class_set(class))
        })
        .method("isDeclaredAnnotationPresent", "(Ljava/lang/Class;)Z", |env: &Env, this: Ref, of: Ref| {
            let class = env.class_static(this);
            present(env, class, class_set(class), of)
        })
        .method("getSignatureAnnotation", "()[Ljava/lang/String;", |env: &Env, this: Ref| {
            let class = env.class_static(this);
            signature(env, class, class_set(class))
        })
        .method("getDeclaredClasses", "()[Ljava/lang/Class;", |env: &Env, this: Ref| {
            Ok(classes(env, this, b"Ldalvik/annotation/MemberClasses;")?.unwrap_or(env.class_array(&[])?))
        })
        .method("getNestMembersFromAnnotation", "()[Ljava/lang/Class;", |env: &Env, this: Ref| {
            classes(env, this, b"Ldalvik/annotation/NestMembers;")
        })
        .method("getPermittedSubclassesFromAnnotation", "()[Ljava/lang/Class;", |env: &Env, this: Ref| {
            classes(env, this, b"Ldalvik/annotation/PermittedSubclasses;")
        })
        .method("getNestHostFromAnnotation", "()Ljava/lang/Class;", |env: &Env, this: Ref| {
            let class = env.class_static(this);
            type_value(env, class, b"Ldalvik/annotation/NestHost;", "host")
        })
        .method("getDeclaringClass", "()Ljava/lang/Class;", |env: &Env, this: Ref| {
            let class = env.class_static(this);
            // A class inside of a method has an enclosing method, and no declaring class. One without a name has none either.
            if is_anonymous(class) {
                return Ok(None);
            }
            type_value(env, class, b"Ldalvik/annotation/EnclosingClass;", "value")
        })
        .method("getEnclosingClass", "()Ljava/lang/Class;", |env: &Env, this: Ref| {
            let class = env.class_static(this);
            let direct = type_value(env, class, b"Ldalvik/annotation/EnclosingClass;", "value")?;
            if direct.is_some() {
                return Ok(direct);
            }
            Ok(enclosing_method(env, class)?.map(|m| m.class().object()))
        })
        .method("getEnclosingMethodNative", "()Ljava/lang/reflect/Method;", |env: &Env, this: Ref| {
            let m = enclosing_method(env, env.class_static(this))?;
            m.filter(|m| !m.is_constructor()).map(|m| env.method_object(m)).transpose()
        })
        .method(
            "getEnclosingConstructorNative",
            "()Ljava/lang/reflect/Constructor;",
            |env: &Env, this: Ref| {
                let m = enclosing_method(env, env.class_static(this))?;
                m.filter(|m| m.is_constructor() && !m.is_static()).map(|m| env.method_object(m)).transpose()
            },
        )
        .method("getInnerClassFlags", "(I)I", |env: &Env, this: Ref, default: i32| {
            let class = env.class_static(this);
            match system_value(class, b"Ldalvik/annotation/InnerClass;", "accessFlags") {
                Some(DexValue::Int(v)) => v,
                _ => default,
            }
        })
        .method("getInnerClassName", "()Ljava/lang/String;", |env: &Env, this: Ref| {
            let class = env.class_static(this);
            match (system_value(class, b"Ldalvik/annotation/InnerClass;", "name"), class.file()) {
                (Some(DexValue::String(i)), Some(file)) => env.resolve_string(file, i),
                _ => Ok(Ref::NULL),
            }
        })
        .method("isAnonymousClass", "()Z", |env: &Env, this: Ref| is_anonymous(env.class_static(this)))
        .method("isRecord0", "()Z", |env: &Env, this: Ref| {
            find(
                class_set(env.class_static(this)),
                dex(env.class_static(this)),
                b"Ldalvik/annotation/Record;",
            )
            .is_some()
        })
        .method(
            "getRecordAnnotationElement",
            "(Ljava/lang/String;Ljava/lang/Class;)[Ljava/lang/Object;",
            |env: &Env, this: Ref, name: String, array: Ref| {
                let class = env.class_static(this);
                match system_value(class, b"Ldalvik/annotation/Record;", &name) {
                    Some(v) => match value(env, class, v, Some(env.class_static(array)))? {
                        Value::Ref(r) => Ok(r),
                        _ => Ok(Ref::NULL),
                    },
                    None => Ok(Ref::NULL),
                }
            },
        );
    reg.class("java/lang/reflect/Executable")
        .method("getAnnotationNative", ANNOTATION, |env: &Env, this: Ref, of: Ref| {
            let m = env.method_of_object(this);
            one(env, m.class_static(), method_set(m), of)
        })
        .method(
            "getDeclaredAnnotationsNative",
            "()[Ljava/lang/annotation/Annotation;",
            |env: &Env, this: Ref| {
                let m = env.method_of_object(this);
                all(env, m.class_static(), method_set(m))
            },
        )
        .method("isAnnotationPresentNative", "(Ljava/lang/Class;)Z", |env: &Env, this: Ref, of: Ref| {
            let m = env.method_of_object(this);
            present(env, m.class(), method_set(m), of)
        })
        .method("getSignatureAnnotation", "()[Ljava/lang/String;", |env: &Env, this: Ref| {
            let m = env.method_of_object(this);
            signature(env, m.class_static(), method_set(m))
        })
        .method(
            "getParameterAnnotationsNative",
            "()[[Ljava/lang/annotation/Annotation;",
            |env: &Env, this: Ref| {
                let m = env.method_of_object(this);
                let sets = parameter_sets(m);
                if sets.is_empty() {
                    return Ok(Ref::NULL);
                }
                let list = env.ref_vec();
                for set in sets {
                    list.push(all(env, m.class_static(), set)?);
                }
                let annotation = env.find_class_static("java/lang/annotation/Annotation")?;
                list.to_array(env.array_of(annotation)?)
            },
        )
        .method("getParameters0", "()[Ljava/lang/reflect/Parameter;", parameters);
    reg.class("java/lang/reflect/Parameter").method(
        "getAnnotationNative",
        "(Ljava/lang/reflect/Executable;ILjava/lang/Class;)Ljava/lang/annotation/Annotation;",
        |env: &Env, method: Ref, index: i32, of: Ref| {
            let m = env.method_of_object(method);
            let sets = parameter_sets(m);
            // Compilers leave out the hidden first parameters of some constructors.
            let skipped = (m.letters().len() - 1).saturating_sub(sets.len());
            let set = (index as usize).checked_sub(skipped).and_then(|i| sets.get(i)).copied();
            one(env, m.class_static(), set.unwrap_or_default(), of)
        },
    );
    for class in ["java/lang/reflect/Method", "java/lang/reflect/Constructor"] {
        reg.class(class).method("getExceptionTypes", "()[Ljava/lang/Class;", exceptions);
    }
    reg.class("java/lang/reflect/Method").method(
        "getDefaultValue",
        "()Ljava/lang/Object;",
        |env: &Env, this: Ref| {
            let m = env.method_of_object(this);
            Ok(default_value(env, m)?.unwrap_or_default())
        },
    );
    reg.class("java/lang/reflect/Field")
        .method("getAnnotationNative", ANNOTATION, |env: &Env, this: Ref, of: Ref| {
            let f = env.field_of_object(this);
            one(env, env.keep_class(f.class()), field_set(f), of)
        })
        .method("getDeclaredAnnotations", "()[Ljava/lang/annotation/Annotation;", |env: &Env, this: Ref| {
            let f = env.field_of_object(this);
            all(env, env.keep_class(f.class()), field_set(f))
        })
        .method("isAnnotationPresentNative", "(Ljava/lang/Class;)Z", |env: &Env, this: Ref, of: Ref| {
            let f = env.field_of_object(this);
            present(env, f.class(), field_set(f), of)
        })
        .method("getSignatureAnnotation", "()[Ljava/lang/String;", |env: &Env, this: Ref| {
            let f = env.field_of_object(this);
            signature(env, env.keep_class(f.class()), field_set(f))
        });
}

fn is_anonymous(class: &'static Class) -> bool {
    matches!(system_value(class, b"Ldalvik/annotation/InnerClass;", "name"), Some(DexValue::Null))
}

fn dex(class: &Class) -> Option<&'static Dex<'static>> {
    class.dex()
}

// A damaged annotation is treated like none, as on a phone.

fn class_set(class: &Class) -> Set {
    dex(class).and_then(|d| d.annotations(&class.def()?).ok()?.class().ok()).unwrap_or_default()
}

fn field_set(f: &Field) -> Set {
    dex(f.class())
        .and_then(|d| d.annotations(&f.class().def()?).ok()?.field(f.index).ok())
        .unwrap_or_default()
}

fn method_set(m: &'static Method) -> Set {
    let m = proxy_origin(m).unwrap_or(m);
    dex(m.class())
        .and_then(|d| d.annotations(&m.class().def()?).ok()?.method(m.index).ok())
        .unwrap_or_default()
}

impl Method {
    /// Whether the method has `@CriticalNative`. Its code gets the arguments alone, without the environment and the class. Only
    /// static methods without objects can have it.
    pub fn is_critical_native(&self) -> bool {
        const NAME: &[u8] = b"Ldalvik/annotation/optimization/CriticalNative;";
        let dex = dex(self.class());
        let set = dex.and_then(|d| d.annotations(&self.class().def()?).ok()?.method(self.index).ok());
        self.is_static()
            && !self.shorty().contains(&b'L')
            && find(set.unwrap_or_default(), dex, NAME).is_some()
    }
}

fn parameter_sets(m: &'static Method) -> Vec<Set> {
    let m = proxy_origin(m).unwrap_or(m);
    dex(m.class())
        .and_then(|d| d.annotations(&m.class().def()?).ok()?.parameters(m.index).ok())
        .unwrap_or_default()
}

fn find(set: Set, dex: Option<&'static Dex<'static>>, descriptor: &[u8]) -> Option<Annotation<'static>> {
    let dex = dex?;
    set.iter().flatten().find(|a| dex.type_name(a.value.ty).is_ok_and(|n| n.as_bytes() == descriptor))
}

fn element(dex: &Dex<'static>, a: &EncodedAnnotation<'static>, name: &str) -> Option<DexValue<'static>> {
    a.elements().flatten().find(|(n, _)| dex.string(*n).is_ok_and(|s| s == name)).map(|(_, v)| v)
}

/// An element of an annotation that the compiler wrote about a class.
fn system_value(class: &Class, annotation: &[u8], name: &str) -> Option<DexValue<'static>> {
    let a = find(class_set(class), dex(class), annotation)?;
    element(dex(class)?, &a.value, name)
}

fn type_value(
    env: &Env,
    class: &'static Class,
    annotation: &[u8],
    name: &str,
) -> Result<Option<Ref>, Thrown> {
    match system_value(class, annotation, name) {
        Some(DexValue::Type(i)) => Ok(Some(env.resolve_type(class, i)?.object())),
        _ => Ok(None),
    }
}

fn classes(env: &Env, this: Ref, annotation: &[u8]) -> Result<Option<Ref>, Thrown> {
    let class = env.class_static(this);
    let Some(DexValue::Array(array)) = system_value(class, annotation, "value") else { return Ok(None) };
    type_list(env, class, array).map(Some)
}

fn type_list(env: &Env, class: &'static Class, array: EncodedArray<'static>) -> Result<Ref, Thrown> {
    let mut found = Vec::new();
    for v in array.iter().flatten() {
        if let DexValue::Type(i) = v {
            found.push(env.resolve_type(class, i)?);
        }
    }
    env.class_array(&found)
}

fn enclosing_method(env: &Env, class: &'static Class) -> Result<Option<&'static Method>, Thrown> {
    let Some(DexValue::Method(i)) = system_value(class, b"Ldalvik/annotation/EnclosingMethod;", "value")
    else {
        return Ok(None);
    };
    let Some(d) = dex(class) else { return Ok(None) };
    let bad = |e: bareapk_dex::Error| env.throw("java/lang/ClassFormatError", &e.to_string());
    let id = d.method(i).map_err(bad)?;
    let owner = env.resolve_type(class, id.class)?;
    let (name, proto) = (d.string(id.name).map_err(bad)?, d.proto_name(id.proto).map_err(bad)?);
    Ok(owner.find_own_method(&name.to_str(), &proto))
}

fn exceptions(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let m = env.method_of_object(this);
    if let Some(a) = m.class().attached().and_then(|a| a.throws.get())
        && let Some(i) = (m.index as usize).checked_sub(1)
    {
        return Ok(env.elements::<Ref>(a.get(env))?.get(i));
    }
    let class = m.class_static();
    let array = find(method_set(m), dex(class), b"Ldalvik/annotation/Throws;")
        .and_then(|a| element(dex(class)?, &a.value, "value"));
    match array {
        Some(DexValue::Array(a)) => type_list(env, class, a),
        _ => env.class_array(&[]),
    }
}

fn signature(env: &Env, class: &'static Class, set: Set) -> Result<Ref, Thrown> {
    let array = find(set, dex(class), b"Ldalvik/annotation/Signature;")
        .and_then(|a| element(dex(class)?, &a.value, "value"));
    let (Some(DexValue::Array(array)), Some(file)) = (array, class.file()) else { return Ok(Ref::NULL) };
    let list = env.ref_vec();
    for v in array.iter().flatten() {
        if let DexValue::String(i) = v {
            list.push(env.resolve_string(file, i)?);
        }
    }
    list.to_array(env.vm().known().string)
}

/// The pieces of a generic signature as one text. It is empty if the compiler wrote none.
fn signature_text(class: &Class, set: Set) -> String {
    let array = find(set, dex(class), b"Ldalvik/annotation/Signature;")
        .and_then(|a| element(dex(class)?, &a.value, "value"));
    let (Some(DexValue::Array(array)), Some(dex)) = (array, dex(class)) else { return String::new() };
    let text = |v| if let DexValue::String(i) = v { dex.string(i).ok().map(|s| s.to_string()) } else { None };
    array.iter().flatten().filter_map(text).collect()
}

/// What a debugger wants to know from the annotations of the compiler.
impl Class {
    pub(crate) fn generic_signature(&self) -> String {
        signature_text(self, class_set(self))
    }

    /// The table that says which lines of other files a class has, as compilers of other languages write it.
    pub(crate) fn source_table(&self) -> Option<String> {
        match system_value(self, b"Ldalvik/annotation/SourceDebugExtension;", "value")? {
            DexValue::String(i) => self.dex()?.string(i).ok().map(|s| s.to_string()),
            _ => None,
        }
    }
}

impl Field {
    pub(crate) fn generic_signature(&self) -> String {
        signature_text(self.class(), field_set(self))
    }
}

impl Method {
    pub(crate) fn generic_signature(&'static self) -> String {
        signature_text(self.class(), method_set(self))
    }
}

fn parameters(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let m = env.method_of_object(this);
    let class = m.class_static();
    let (Some(d), Some(file)) = (dex(class), class.file()) else { return Ok(Ref::NULL) };
    let Some(a) = find(method_set(m), Some(d), b"Ldalvik/annotation/MethodParameters;") else {
        return Ok(Ref::NULL);
    };
    let (Some(DexValue::Array(names)), Some(DexValue::Array(flags))) =
        (element(d, &a.value, "names"), element(d, &a.value, "accessFlags"))
    else {
        let text = format!("Missing parameter metadata for names or access flags for {}", m.full_name());
        return Err(env.throw_argument(&text));
    };
    // Java code compares their number with that of the parameters.
    if names.len() != flags.len() {
        let text = format!(
            "Inconsistent parameter metadata for {}. names length: {}, access flags length: {}",
            m.full_name(),
            names.len(),
            flags.len()
        );
        return Err(env.throw_argument(&text));
    }
    let parameter = env.find_class_static("java/lang/reflect/Parameter")?;
    let list = env.ref_vec();
    for (i, (name, flags)) in names.iter().flatten().zip(flags.iter().flatten()).enumerate() {
        let name = match name {
            DexValue::String(s) => env.resolve_string(file, s)?,
            _ => Ref::NULL,
        };
        let flags = if let DexValue::Int(f) = flags { f } else { 0 };
        let args = (name, flags, this, i as i32);
        list.push(env.new_object_of(
            parameter,
            "(Ljava/lang/String;ILjava/lang/reflect/Executable;I)V",
            args,
        )?);
    }
    list.to_array(parameter)
}

fn present(env: &Env, class: &Class, set: Set, of: Ref) -> Result<bool, Thrown> {
    if of.is_null() {
        return Err(env.throw_null("annotationClass == null"));
    }
    let found = find(set, dex(class), env.class_static(of).desc());
    Ok(found.is_some_and(|a| a.visibility == Visibility::Runtime))
}

fn one(env: &Env, class: &'static Class, set: Set, of: Ref) -> Result<Ref, Thrown> {
    if of.is_null() {
        return Err(env.throw_null("annotationClass == null"));
    }
    let wanted = env.class_static(of);
    let found = find(set, dex(class), wanted.desc()).filter(|a| a.visibility == Visibility::Runtime);
    found.map_or(Ok(Ref::NULL), |a| create(env, class, &a.value))
}

fn all(env: &Env, class: &'static Class, set: Set) -> Result<Ref, Thrown> {
    let list = env.ref_vec();
    for a in set.iter().flatten().filter(|a| a.visibility == Visibility::Runtime) {
        match create(env, class, &a.value) {
            Ok(o) => list.push(o),
            Err(t) => {
                // An annotation whose class is not on the device is left out.
                let e = env.catch(t);
                if env.class_of(e).descriptor() != b"Ljava/lang/NoClassDefFoundError;" {
                    return Err(env.throw_object(e));
                }
            }
        }
    }
    list.to_array(env.find_class_static("java/lang/annotation/Annotation")?)
}

/// Makes the object for an annotation.
fn create(env: &Env, class: &'static Class, a: &EncodedAnnotation<'static>) -> Result<Ref, Thrown> {
    let ty = env.resolve_type(class, a.ty)?;
    let d = dex(class).expect("annotations come from a DEX file");
    let member = env.find_class_static("libcore/reflect/AnnotationMember")?;
    let list = env.ref_vec();
    for (name, v) in a.elements().flatten() {
        let name = d.string(name).map_err(|e| env.throw("java/lang/ClassFormatError", &e.to_string()))?;
        // Elements that the annotation no longer has are left out.
        let Some(method) =
            ty.methods().iter().find(|m| m.name_bytes() == name.as_bytes() && m.letters().len() == 1)
        else {
            continue;
        };
        let returns = env.type_class(ty, method.types().1)?;
        let boxed = env.box_value(value(env, class, v, Some(returns))?)?;
        let args =
            (env.new_string_mutf8(name.as_bytes())?, boxed, returns.object(), env.method_object(method)?);
        let init = "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Class;Ljava/lang/reflect/Method;)V";
        list.push(env.new_object_of(member, init, args)?);
    }
    let members = list.to_array(member)?;
    env.call_static(
        "libcore/reflect/AnnotationFactory",
        "createAnnotation",
        "(Ljava/lang/Class;[Llibcore/reflect/AnnotationMember;)Ljava/lang/annotation/Annotation;",
        (ty.object(), members),
    )
}

/// Makes the Java value. `want` is the type of the element, which an empty array does not tell by itself.
fn value(
    env: &Env,
    class: &'static Class,
    v: DexValue<'static>,
    want: Option<&'static Class>,
) -> Result<Value, Thrown> {
    let file = class.file().expect("annotations come from a DEX file");
    Ok(match v {
        DexValue::Byte(v) => Value::Byte(v),
        DexValue::Short(v) => Value::Short(v),
        DexValue::Char(v) => Value::Char(v),
        DexValue::Int(v) => Value::Int(v),
        DexValue::Long(v) => Value::Long(v),
        DexValue::Float(v) => Value::Float(v),
        DexValue::Double(v) => Value::Double(v),
        DexValue::Boolean(v) => Value::Boolean(v),
        DexValue::Null => Value::Ref(Ref::NULL),
        DexValue::String(i) => Value::Ref(env.resolve_string(file, i)?),
        DexValue::Type(i) => Value::Ref(env.resolve_type(class, i)?.object()),
        DexValue::Annotation(a) => Value::Ref(create(env, class, &a)?),
        DexValue::Enum(i) | DexValue::Field(i) => {
            let f = env.resolve_field(class, i, true, false)?;
            let holder = f.class().object();
            if matches!(v, DexValue::Field(_)) {
                Value::Ref(env.field_object(f)?)
            } else {
                Value::Ref(env.load_at(holder, f.offset, std::sync::atomic::Ordering::Acquire))
            }
        }
        DexValue::Method(i) => {
            let m = env.resolve_method(class, i, crate::class::resolve::Call::Direct)?;
            Value::Ref(env.method_object(m)?)
        }
        DexValue::Array(a) => Value::Ref(array(env, class, a, want)?),
        DexValue::MethodType(_) | DexValue::MethodHandle(_) => {
            return Err(env.throw("java/lang/ClassFormatError", "an annotation has a method handle"));
        }
    })
}

fn array(
    env: &Env,
    class: &'static Class,
    a: EncodedArray<'static>,
    want: Option<&'static Class>,
) -> Result<Ref, Thrown> {
    let Some(of) = want.filter(|w| w.is_array()) else {
        return Err(
            env.throw("java/lang/annotation/AnnotationFormatError", "an array for an element that is none")
        );
    };
    let made = env.alloc_array(of, a.len() as i32)?;
    let shift = crate::object::shift_of(of.letter);
    for (i, v) in a.iter().enumerate() {
        let v = v.map_err(|e| env.throw("java/lang/ClassFormatError", &e.to_string()))?;
        let v = value(env, class, v, of.element())?;
        if v.letter() != of.letter {
            let text = format!("an element of {} is a {}", of.name(), v.letter() as char);
            return Err(env.throw("java/lang/annotation/AnnotationFormatError", &text));
        }
        let at = crate::object::array_data(shift) + ((i as u32) << shift);
        env.store_value(made, at, v, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(made)
}

fn default_value(env: &Env, m: &'static Method) -> Result<Option<Ref>, Thrown> {
    let class = m.class_static();
    if class.access & bareapk_dex::access::ANNOTATION == 0 {
        return Ok(None);
    }
    let Some(d) = dex(class) else { return Ok(None) };
    let Some(DexValue::Annotation(all)) =
        system_value(class, b"Ldalvik/annotation/AnnotationDefault;", "value")
    else {
        return Ok(None);
    };
    let Some(v) = element(d, &all, &m.name()) else { return Ok(None) };
    let returns = env.type_class(class, m.types().1)?;
    env.box_value(value(env, class, v, Some(returns))?).map(Some)
}
