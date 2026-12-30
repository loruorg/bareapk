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

impl Kind {
    fn class(self) -> &'static str {
        match self {
            Self::Display => "android/opengl/EGLDisplay",
            Self::Config => "android/opengl/EGLConfig",
            Self::Context => "android/opengl/EGLContext",
            Self::Surface => "android/opengl/EGLSurface",
            Self::Sync => "android/opengl/EGLSync",
            Self::Image => "android/opengl/EGLImage",
        }
    }

    /// The constant for number 0, and whether only the newer class has it.
    fn none(self) -> Option<(&'static str, bool)> {
        match self {
            Self::Config => None,
            Self::Display => Some(("EGL_NO_DISPLAY", false)),
            Self::Context => Some(("EGL_NO_CONTEXT", false)),
            Self::Surface => Some(("EGL_NO_SURFACE", false)),
            Self::Sync => Some(("EGL_NO_SYNC", true)),
            Self::Image => Some(("EGL_NO_IMAGE", true)),
        }
    }
}

const CLASS: &str = "android/opengl/EGL14";
const NEW_CLASS: &str = "android/opengl/EGL15";

/// An object of `android.opengl` for a number.
pub fn new(env: &Env, kind: Kind, number: u64) -> Result<Ref, Thrown> {
    match kind.none() {
        // Apps compare these with `==`.
        Some((name, is_new)) if number == 0 => env.static_field(if is_new { NEW_CLASS } else { CLASS }, name),
        _ => env.new_object(kind.class(), "(J)V", (number as i64,)),
    }
}

/// Makes the objects that stand for nothing, when their class starts.
pub fn set_constants(env: &Env, is_new: bool) -> Result<(), Thrown> {
    for kind in [Kind::Display, Kind::Context, Kind::Surface, Kind::Sync, Kind::Image] {
        let Some((name, only_new)) = kind.none().filter(|(_, only_new)| is_new || !only_new) else {
            continue;
        };
        let object = env.new_object(kind.class(), "(J)V", (0i64,))?;
        env.set_static_field(if only_new || is_new { NEW_CLASS } else { CLASS }, name, object)?;
    }
    Ok(())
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
