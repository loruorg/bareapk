//! Short ways to make and read common Java objects.

use bareapk_os::Errno;
use bareapk_vm::{Env, JavaType, Ref, Thrown};

/// `android.system.ErrnoException`, which names a system call and its error.
pub(crate) fn errno_exception(env: &Env, call: &str, error: Errno) -> Thrown {
    let made = env.new_string(call).and_then(|text| {
        env.new_object("android/system/ErrnoException", "(Ljava/lang/String;I)V", (text, error.raw()))
    });
    match made {
        Ok(exception) => env.throw_object(exception),
        Err(thrown) => thrown,
    }
}

/// A `java.lang.String`, or null.
pub(crate) fn text(env: &Env, text: Option<&str>) -> Result<Ref, Thrown> {
    text.map_or(Ok(Ref::NULL), |t| env.new_string(t))
}

/// Reads a field with a `java.lang.String`.
pub(crate) fn text_field(env: &Env, object: Ref, name: &str) -> Result<Option<String>, Thrown> {
    let text: Ref = env.field(object, name)?;
    text.non_null().map(|t| env.string(t)).transpose()
}

pub(crate) fn set_text(env: &Env, object: Ref, name: &str, value: Option<&str>) -> Result<(), Thrown> {
    let value = text(env, value)?;
    env.set_field(object, name, value)
}

/// Sets a field that some versions of the platform do not have.
pub(crate) fn set_known<T: JavaType>(env: &Env, object: Ref, name: &str, value: T) -> Result<(), Thrown> {
    let mut class = Some(env.class_of(object));
    while let Some(c) = class {
        if c.declared_fields().iter().any(|f| f.name() == name) {
            return env.set_field(object, name, value);
        }
        class = c.superclass();
    }
    Ok(())
}

/// A `java.util.ArrayList` of objects that `each` makes.
pub(crate) fn list<T>(
    env: &Env,
    items: impl IntoIterator<Item = T>,
    mut each: impl FnMut(T) -> Result<Ref, Thrown>,
) -> Result<Ref, Thrown> {
    let list = env.new_object("java/util/ArrayList", "()V", ())?;
    for item in items {
        let object = each(item)?;
        env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (object,))?;
    }
    Ok(list)
}

/// An array of objects of a class.
pub(crate) fn array<T>(
    env: &Env,
    class: &str,
    items: impl IntoIterator<Item = T>,
    mut each: impl FnMut(T) -> Result<Ref, Thrown>,
) -> Result<Ref, Thrown> {
    let refs = env.ref_vec();
    for item in items {
        refs.push(each(item)?);
    }
    refs.to_array(env.find_class(class)?)
}

/// A `ParceledListSlice`, in which services send long lists.
pub(crate) fn slice(env: &Env, list: Ref) -> Result<Ref, Thrown> {
    env.new_object("android/content/pm/ParceledListSlice", "(Ljava/util/List;)V", (list,))
}

pub(crate) fn empty_slice(env: &Env) -> Result<Ref, Thrown> {
    let list = env.new_object("java/util/ArrayList", "()V", ())?;
    slice(env, list)
}

/// Runs `each` for the elements of a `java.util.List`. Null counts as an empty list.
pub(crate) fn for_each(
    env: &Env,
    list: Ref,
    mut each: impl FnMut(Ref) -> Result<(), Thrown>,
) -> Result<(), Thrown> {
    if list.is_null() {
        return Ok(());
    }
    let count: i32 = env.call(list, "size", "()I", ())?;
    (0..count).try_for_each(|n| each(env.call(list, "get", "(I)Ljava/lang/Object;", (n,))?))
}

/// The text of a `CharSequence` or any other object, or None for null.
pub(crate) fn string(env: &Env, object: Ref) -> Result<Option<String>, Thrown> {
    if object.is_null() {
        return Ok(None);
    }
    let text: Ref = env.call(object, "toString", "()Ljava/lang/String;", ())?;
    text.non_null().map(|t| env.string(t)).transpose()
}
