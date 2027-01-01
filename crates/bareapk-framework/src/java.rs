//! Short ways to make and read common Java objects.

use bareapk_os::Errno;
use bareapk_vm::{Env, Invocation, JavaType, Ref, Thrown, Value};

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

/// The texts of a `String[]`. Null has none, and a null in it is an empty text.
pub(crate) fn strings(env: &Env, array: Ref) -> Result<Vec<String>, Thrown> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    env.elements::<Ref>(array)?.iter().map(|text| Ok(string(env, text)?.unwrap_or_default())).collect()
}

/// Sets a field that some versions of the platform do not have.
pub(crate) fn set_known<T: JavaType>(env: &Env, object: Ref, name: &str, value: T) -> Result<(), Thrown> {
    if env.has_field(object, name) { env.set_field(object, name, value) } else { Ok(()) }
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

/// Gives an exception that nobody caught to the handlers of this thread: that of the app, which can show a report, and that
/// of the platform, which writes the log and ends the process.
pub(crate) fn dispatch_uncaught(env: &Env, error: Ref) -> Result<(), Thrown> {
    let thread: Ref = env.call_static("java/lang/Thread", "currentThread", "()Ljava/lang/Thread;", ())?;
    env.call(thread, "dispatchUncaughtException", "(Ljava/lang/Throwable;)V", (error,))
}

/// Adds to a `java.util.List`.
pub(crate) fn add(env: &Env, list: Ref, item: Ref) -> Result<(), Thrown> {
    env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (item,)).map(drop)
}

/// A `ParceledListSlice`, in which services send long lists.
pub(crate) fn slice(env: &Env, list: Ref) -> Result<Ref, Thrown> {
    env.new_object("android/content/pm/ParceledListSlice", "(Ljava/util/List;)V", (list,))
}

pub(crate) fn empty_slice(env: &Env) -> Result<Ref, Thrown> {
    let list = env.new_object("java/util/ArrayList", "()V", ())?;
    slice(env, list)
}

/// A copy of a `Parcelable`. On a phone every object that goes to a service and back is one, so the app can change its own.
pub(crate) fn copy(env: &Env, object: Ref) -> Result<Ref, Thrown> {
    if object.is_null() {
        return Ok(Ref::NULL);
    }
    let parcel: Ref = env.call_static("android/os/Parcel", "obtain", "()Landroid/os/Parcel;", ())?;
    env.call::<()>(parcel, "writeParcelable", "(Landroid/os/Parcelable;I)V", (object, 0))?;
    env.call::<()>(parcel, "setDataPosition", "(I)V", (0,))?;
    let text = "(Ljava/lang/ClassLoader;)Landroid/os/Parcelable;";
    let loader: Ref =
        env.call(env.class_of(object).object(), "getClassLoader", "()Ljava/lang/ClassLoader;", ())?;
    let copy = env.call(parcel, "readParcelable", text, (loader,))?;
    env.call::<()>(parcel, "recycle", "()V", ())?;
    Ok(copy)
}

/// A `Parcelable` as the bytes of a `Parcel`.
pub(crate) fn to_parcel(env: &Env, object: Ref) -> Result<Vec<u8>, Thrown> {
    let parcel: Ref = env.call_static("android/os/Parcel", "obtain", "()Landroid/os/Parcel;", ())?;
    write_to(env, parcel, object)?;
    let array: Ref = env.call(parcel, "marshall", "()[B", ())?;
    env.call::<()>(parcel, "recycle", "()V", ())?;
    Ok(env.read_array::<i8>(array)?.into_iter().map(|b| b as u8).collect())
}

/// An object of a `Parcelable` class from the bytes of [`to_parcel`].
pub(crate) fn from_parcel(env: &Env, class: &str, bytes: &[u8]) -> Result<Ref, Thrown> {
    let parcel: Ref = env.call_static("android/os/Parcel", "obtain", "()Landroid/os/Parcel;", ())?;
    let array = env.new_array_from::<i8>(bytemuck::cast_slice(bytes))?;
    env.call::<()>(parcel, "unmarshall", "([BII)V", (array, 0, bytes.len() as i32))?;
    env.call::<()>(parcel, "setDataPosition", "(I)V", (0,))?;
    // The object can still read from the parcel later, so the parcel is not given back.
    read_from(env, parcel, class)
}

/// Writes a `Parcelable` into a parcel, without the name of its class.
pub(crate) fn write_to(env: &Env, parcel: Ref, object: Ref) -> Result<(), Thrown> {
    env.call(object, "writeToParcel", "(Landroid/os/Parcel;I)V", (parcel, 0))
}

/// The opposite of [`write_to`].
pub(crate) fn read_from(env: &Env, parcel: Ref, class: &str) -> Result<Ref, Thrown> {
    let creator: Ref = env.static_field(class, "CREATOR")?;
    env.call(creator, "createFromParcel", "(Landroid/os/Parcel;)Ljava/lang/Object;", (parcel,))
}

/// What a method answers that has nothing to tell: an empty list, map or array of its type, else zero or null.
pub(crate) fn empty(env: &Env, call: &Invocation<'_>) -> Result<Value, Thrown> {
    let method = call.method();
    let descriptor = method.descriptor();
    let result = descriptor.rsplit(')').next().unwrap_or_default();
    let collections = |name: &str| env.call_static("java/util/Collections", name, &format!("(){result}"), ());
    let object = match result {
        "Ljava/util/List;" => collections("emptyList")?,
        "Ljava/util/Map;" => collections("emptyMap")?,
        "Landroid/content/pm/ParceledListSlice;" => empty_slice(env)?,
        "[I" => env.new_array::<i32>(0)?,
        "[J" => env.new_array::<i64>(0)?,
        "[F" => env.new_array::<f32>(0)?,
        "[Z" => env.new_array::<bool>(0)?,
        "[B" => env.new_array::<i8>(0)?,
        _ => match result.strip_prefix('[').and_then(|r| r.strip_prefix('L')?.strip_suffix(';')) {
            Some(class) => env.new_object_array(env.find_class(class)?, 0)?,
            None => return Ok(Value::zero(method.shorty()[0])),
        },
    };
    Ok(Value::Ref(object))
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

/// Runs `each` for the keys and values of a `java.util.Map`.
pub(crate) fn for_each_entry(
    env: &Env,
    map: Ref,
    mut each: impl FnMut(Ref, Ref) -> Result<(), Thrown>,
) -> Result<(), Thrown> {
    let entries: Ref = env.call(map, "entrySet", "()Ljava/util/Set;", ())?;
    // Some maps of the platform cannot give their entries as an array.
    let iterator: Ref = env.call(entries, "iterator", "()Ljava/util/Iterator;", ())?;
    while env.call::<bool>(iterator, "hasNext", "()Z", ())? {
        let entry: Ref = env.call(iterator, "next", "()Ljava/lang/Object;", ())?;
        let key: Ref = env.call(entry, "getKey", "()Ljava/lang/Object;", ())?;
        each(key, env.call(entry, "getValue", "()Ljava/lang/Object;", ())?)?;
    }
    Ok(())
}

/// The text of a `CharSequence` or any other object, or None for null.
pub(crate) fn string(env: &Env, object: Ref) -> Result<Option<String>, Thrown> {
    if object.is_null() {
        return Ok(None);
    }
    let text: Ref = env.call(object, "toString", "()Ljava/lang/String;", ())?;
    text.non_null().map(|t| env.string(t)).transpose()
}
