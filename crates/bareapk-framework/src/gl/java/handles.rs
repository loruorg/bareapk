//! Java objects that name displays, contexts and surfaces, and lists of attributes.

use bareapk_gl::egl::constants as egl;
use bareapk_vm::{Env, Ref, Thrown};

/// The number in an object of `android.opengl`. The field is in their common class.
pub fn of(env: &Env, object: Ref) -> Result<u64, Thrown> {
    if object.is_null() {
        return Err(env.throw_argument("Object is set to null."));
    }
    Ok(env.field::<i64>(object, "mHandle")? as u64)
}

/// The kinds of objects of `android.opengl`.
#[derive(Clone, Copy)]
pub enum Kind {
    Display,
    Config,
    Context,
    Surface,
    Sync,
    Image,
}

/// An object of `android.opengl` for a number.
pub fn new(env: &Env, kind: Kind, number: u64) -> Result<Ref, Thrown> {
    let (class, holder, none) = match kind {
        Kind::Display => ("android/opengl/EGLDisplay", "android/opengl/EGL14", "EGL_NO_DISPLAY"),
        Kind::Config => ("android/opengl/EGLConfig", "", ""),
        Kind::Context => ("android/opengl/EGLContext", "android/opengl/EGL14", "EGL_NO_CONTEXT"),
        Kind::Surface => ("android/opengl/EGLSurface", "android/opengl/EGL14", "EGL_NO_SURFACE"),
        Kind::Sync => ("android/opengl/EGLSync", "android/opengl/EGL15", "EGL_NO_SYNC"),
        Kind::Image => ("android/opengl/EGLImage", "android/opengl/EGL15", "EGL_NO_IMAGE"),
    };
    if number == 0 && !holder.is_empty() {
        // Apps compare these with `==`.
        return env.static_field(holder, none);
    }
    env.new_object(class, "(J)V", (number as i64,))
}

/// The number in an object of `javax.microedition.khronos.egl`.
pub fn of_old(env: &Env, object: Ref, field: &str) -> Result<u64, Thrown> {
    if object.is_null() {
        return Ok(0);
    }
    Ok(env.field::<i64>(object, field)? as u64)
}

/// Pairs of names and values up to `EGL_NONE`.
pub fn attributes(env: &Env, array: Ref, first: i32) -> Result<Vec<(i32, i32)>, Thrown> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let list = env.read_array::<i32>(array)?;
    let start = usize::try_from(first).map_err(|_| env.throw_argument("offset < 0"))?;
    pairs(list.get(start..).unwrap_or_default().iter().copied())
        .ok_or_else(|| env.throw_argument("attrib_list must contain EGL_NONE!"))
}

/// The same with numbers of 64 bits.
pub fn long_attributes(env: &Env, array: Ref, first: i32) -> Result<Vec<(i32, i32)>, Thrown> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let list = env.read_array::<i64>(array)?;
    let start = usize::try_from(first).map_err(|_| env.throw_argument("offset < 0"))?;
    pairs(list.get(start..).unwrap_or_default().iter().map(|v| *v as i32))
        .ok_or_else(|| env.throw_argument("attrib_list must contain EGL_NONE!"))
}

/// None when the end is missing.
fn pairs(mut list: impl Iterator<Item = i32>) -> Option<Vec<(i32, i32)>> {
    let mut out = Vec::new();
    loop {
        match list.next()? {
            egl::NONE => return Some(out),
            name => out.push((name, list.next()?)),
        }
    }
}

/// Writes numbers into an `int[]`, from an index on. A missing array gets nothing.
pub fn put(env: &Env, array: Ref, first: i32, values: &[i32]) -> Result<(), Thrown> {
    if array.is_null() || values.is_empty() {
        return Ok(());
    }
    let to = env.array_range::<i32>(array, first, values.len() as i32)?;
    to.write(0, values);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_end_with_none() {
        let list = |l: &[i32]| pairs(l.iter().copied());
        assert_eq!(list(&[egl::WIDTH, 4, egl::NONE, 9]), Some(vec![(egl::WIDTH, 4)]));
        assert_eq!(
            (list(&[egl::NONE]), list(&[egl::WIDTH, 4]), list(&[egl::WIDTH])),
            (Some(vec![]), None, None)
        );
    }
}
