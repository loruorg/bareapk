//! Native methods of the Java classes of EGL and OpenGL ES.

mod egl10;
mod egl14;
mod handles;
mod plan;
mod utils;

use std::sync::Arc;

use bareapk_vm::{Env, Method, NativeCode, Thrown};

use super::{Gl, of};
use crate::raw::Words;

/// A method of EGL. It reads its arguments in their order.
type Native = fn(&Env, &Gl, &mut Words<'_>) -> Result<u64, Thrown>;

/// The code of a native method of one of the classes, when it is called for the first time.
pub(crate) fn find(env: &Env, method: &Method) -> Option<NativeCode> {
    let class = method.class().name();
    let class = class
        .strip_prefix("android.opengl.")
        .or_else(|| class.strip_prefix("com.google.android.gles_jni."))?;
    let (name, descriptor) = (method.name(), method.descriptor());
    let name = name.as_ref();
    if name == "_nativeClassInit" {
        let is_new = class == "EGL15";
        return Some(match class {
            "EGL14" | "EGL15" => {
                NativeCode::raw(move |env, _, _| handles::set_constants(env, is_new).map(|()| 0))
            }
            _ => NativeCode::raw(|_, _, _| Ok(0)),
        });
    }
    let native = match class {
        "EGL14" | "EGL15" | "EGLExt" => egl14::find(name, &descriptor),
        "EGLImpl" => egl10::find(name),
        "GLUtils" => utils::find(name),
        _ if class.starts_with("GLES") || class == "GLImpl" => {
            return plan::find(name, &descriptor, method.is_static(), &of(env.vm()));
        }
        _ => None,
    }?;
    let gl: Arc<Gl> = of(env.vm());
    Some(NativeCode::raw(move |env, _, words| native(env, &gl, &mut Words::new(words))))
}

#[cfg(test)]
mod tests;
