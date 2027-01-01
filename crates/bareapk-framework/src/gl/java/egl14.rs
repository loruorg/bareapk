//! `EGL14`, `EGL15` and `EGLExt`.

use std::sync::Arc;

use bareapk_gl::egl::{DISPLAY, constants as egl};
use bareapk_vm::{Env, Ref, Thrown};

use super::super::Gl;
use super::super::window::SurfaceWindow;
use super::Native;
use super::handles::{self, Kind, attributes, long_attributes, of, put};
use crate::natives::graphics::texture::texture_of;
use crate::natives::view::surface::{new_target, target_of};
use crate::raw::Words;
use crate::session::session;

type Answer = Result<u64, Thrown>;

fn object(r: Result<Ref, Thrown>) -> Answer {
    r.map(|r| r.offset().into())
}

fn done(gl: &Gl, r: bareapk_gl::egl::Done<()>) -> Answer {
    let ok = r.is_ok();
    gl.egl.answer(r);
    Ok(ok.into())
}

/// Writes one number where the caller wants it. False after an error.
fn give(
    env: &Env,
    gl: &Gl,
    words: &mut Words<'_>,
    r: bareapk_gl::egl::Done<impl Into<Option<i32>>>,
) -> Answer {
    let (to, first) = (words.object(), words.int());
    let ok = r.is_ok();
    if let Some(value) = gl.egl.answer(r.map(Into::into)) {
        put(env, to, first, &[value])?;
    }
    Ok(ok.into())
}

fn get_display(env: &Env, _: &Gl, words: &mut Words<'_>) -> Answer {
    // `EGL_DEFAULT_DISPLAY` is the only screen.
    let known = words.int() == 0;
    object(handles::new(env, Kind::Display, if known { DISPLAY } else { 0 }))
}

fn initialize(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let display = of(env, words.object())?;
    let r = gl.egl.initialize(display);
    let ok = r.is_ok();
    let (major, minor) = gl.egl.answer(r);
    if ok {
        for v in [major, minor] {
            let (to, first) = (words.object(), words.int());
            put(env, to, first, &[v])?;
        }
    }
    Ok(ok.into())
}

/// Puts configurations into an array of objects, and their number into another array.
fn give_configs(env: &Env, gl: &Gl, r: bareapk_gl::egl::Done<Vec<i32>>, words: &mut Words<'_>) -> Answer {
    let (to, first, room) = (words.object(), words.int(), words.int());
    let (count, count_at) = (words.object(), words.int());
    let ok = r.is_ok();
    let mut found = gl.egl.answer(r);
    if !ok {
        return Ok(0);
    }
    if !to.is_null() {
        found.truncate(room.max(0) as usize);
        for (i, config) in found.iter().enumerate() {
            let config = handles::new(env, Kind::Config, *config as u64)?;
            env.store_element(to, first + i as i32, config)?;
        }
    }
    put(env, count, count_at, &[found.len() as i32])?;
    Ok(1)
}

fn choose_config(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let display = of(env, words.object())?;
    let (list, first) = (words.object(), words.int());
    let wishes = attributes(env, list, first)?;
    give_configs(env, gl, gl.egl.choose_config(display, &wishes), words)
}

fn get_configs(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let display = of(env, words.object())?;
    give_configs(env, gl, gl.egl.configs(display), words)
}

fn config_attribute(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (display, config) = (of(env, words.object())?, of(env, words.object())?);
    let what = words.int();
    give(env, gl, words, gl.egl.config_attribute(display, config as i32, what))
}

fn create_context(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (display, config) = (of(env, words.object())?, of(env, words.object())?);
    let share = of(env, words.object())?;
    let (list, first) = (words.object(), words.int());
    let wishes = attributes(env, list, first)?;
    let made = env.blocking(|| gl.create_context(display, config as i32, share, &wishes));
    object(handles::new(env, Kind::Context, gl.egl.answer(made)))
}

/// The window of a `Surface` for EGL. A `SurfaceTexture` has one of its own.
pub(super) fn window_of(env: &Env, surface: Ref) -> Result<Arc<SurfaceWindow>, Thrown> {
    if surface.is_null() {
        return Err(
            env.throw_argument("Make sure the SurfaceView or associated SurfaceHolder has a valid Surface")
        );
    }
    let target = target_of(env, surface)?;
    Ok(Arc::new(SurfaceWindow::new((*target).clone(), &session(env))))
}

pub(super) fn window_of_texture(env: &Env, texture: Ref) -> Result<Arc<SurfaceWindow>, Thrown> {
    let target = new_target(env, &texture_of(env, texture)?.layer);
    let window = SurfaceWindow::new((*target).clone(), &session(env));
    target.free();
    Ok(Arc::new(window))
}

fn create_window(env: &Env, gl: &Gl, words: &mut Words<'_>, of_texture: bool) -> Answer {
    let (display, config) = (of(env, words.object())?, of(env, words.object())?);
    let place = words.object();
    let window = if of_texture { window_of_texture(env, place)? } else { window_of(env, place)? };
    let (list, first) = (words.object(), words.int());
    let wishes = attributes(env, list, first)?;
    let made = env.blocking(|| gl.egl.create_window_surface(display, config as i32, window, &wishes));
    object(handles::new(env, Kind::Surface, gl.egl.answer(made)))
}

fn create_pbuffer(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (display, config) = (of(env, words.object())?, of(env, words.object())?);
    let (list, first) = (words.object(), words.int());
    let wishes = attributes(env, list, first)?;
    let made = env.blocking(|| gl.egl.create_pbuffer(display, config as i32, &wishes));
    object(handles::new(env, Kind::Surface, gl.egl.answer(made)))
}

/// Surfaces of kinds that no Android device has.
fn no_surface(env: &Env, gl: &Gl, _: &mut Words<'_>) -> Answer {
    object(handles::new(env, Kind::Surface, gl.egl.answer(Err(egl::BAD_PARAMETER))))
}

fn make_current(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let mut next = || of(env, words.object());
    let (display, draw, read, context) = (next()?, next()?, next()?, next()?);
    done(gl, env.blocking(|| gl.egl.make_current(display, draw, read, context)))
}

fn swap(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (display, surface) = (of(env, words.object())?, of(env, words.object())?);
    let r = env.blocking(|| gl.egl.swap_buffers(display, surface));
    gl.end_frame(&r);
    done(gl, r)
}

fn query_string(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let display = of(env, words.object())?;
    let r = gl.egl.query_string(display, words.int());
    if r.is_err() {
        gl.egl.answer(r);
        return Ok(0);
    }
    object(env.new_string(&gl.egl.answer(r)))
}

fn create_sync(env: &Env, gl: &Gl, words: &mut Words<'_>, unknown: i32) -> Answer {
    let display = of(env, words.object())?;
    let made = gl.egl.create_sync(display, words.int(), &[], unknown);
    object(handles::new(env, Kind::Sync, gl.egl.answer(made)))
}

fn sync_attribute(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (display, sync) = (of(env, words.object())?, of(env, words.object())?);
    let what = words.int();
    let (to, first) = (words.object(), words.int());
    let r = gl.egl.sync_attribute(display, sync, what);
    let ok = r.is_ok();
    let value = gl.egl.answer(r);
    if ok && !to.is_null() {
        env.array_range::<i64>(to, first, 1)?.write(0, &[value.into()]);
    }
    Ok(ok.into())
}

fn wait_sync(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (display, sync) = (of(env, words.object())?, of(env, words.object())?);
    let (_flags, nanos) = (words.int(), words.long());
    let r = env.blocking(|| gl.egl.wait_sync(display, sync, nanos as u64));
    Ok(gl.egl.answer(r) as u32 as u64)
}

fn create_image(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (display, context) = (of(env, words.object())?, of(env, words.object())?);
    let (target, buffer) = (words.int(), words.long());
    let (list, first) = (words.object(), words.int());
    long_attributes(env, list, first)?;
    let made = gl.egl.create_image(display, context, target, buffer as u64);
    object(handles::new(env, Kind::Image, gl.egl.answer(made)))
}

/// `EGL14.eglWaitGL` and its relatives: all commands before are done when they return.
fn wait(env: &Env, gl: &Gl, _: &mut Words<'_>) -> Answer {
    env.blocking(|| gl.egl.finish_calls());
    done(gl, Ok(()))
}

fn nothing_wrong(_: &Env, gl: &Gl, _: &mut Words<'_>) -> Answer {
    done(gl, Ok(()))
}

fn cannot(_: &Env, gl: &Gl, _: &mut Words<'_>) -> Answer {
    done(gl, Err(egl::BAD_MATCH))
}

pub(super) fn find(name: &str, descriptor: &str) -> Option<Native> {
    Some(match name {
        "eglGetDisplay" if descriptor.starts_with("(I)") => get_display,
        "eglGetDisplay" => |env, _, words| {
            let known = words.long() == 0;
            object(handles::new(env, Kind::Display, if known { DISPLAY } else { 0 }))
        },
        "eglGetPlatformDisplay" => |env, _, _| object(handles::new(env, Kind::Display, DISPLAY)),
        "eglInitialize" => initialize,
        "eglTerminate" => |env, gl, words| {
            let display = of(env, words.object())?;
            done(gl, env.blocking(|| gl.egl.terminate(display)))
        },
        "eglGetError" => |_, gl, _| Ok(gl.egl.take_error() as u32 as u64),
        "eglChooseConfig" => choose_config,
        "eglGetConfigs" => get_configs,
        "eglGetConfigAttrib" => config_attribute,
        "eglCreateContext" => create_context,
        "eglDestroyContext" => |env, gl, words| {
            let (display, context) = (of(env, words.object())?, of(env, words.object())?);
            done(gl, env.blocking(|| gl.egl.destroy_context(display, context)))
        },
        "eglQueryContext" => |env, gl, words| {
            let (display, context) = (of(env, words.object())?, of(env, words.object())?);
            let what = words.int();
            give(env, gl, words, gl.egl.query_context(display, context, what))
        },
        "_eglCreateWindowSurface" => |env, gl, words| create_window(env, gl, words, false),
        "_eglCreateWindowSurfaceTexture" => |env, gl, words| create_window(env, gl, words, true),
        "eglCreatePbufferSurface" => create_pbuffer,
        "eglCreatePbufferFromClientBuffer"
        | "eglCreatePixmapSurface"
        | "eglCreatePlatformPixmapSurface"
        | "eglCreatePlatformWindowSurface" => no_surface,
        "eglDestroySurface" => |env, gl, words| {
            let (display, surface) = (of(env, words.object())?, of(env, words.object())?);
            done(gl, env.blocking(|| gl.egl.destroy_surface(display, surface)))
        },
        "eglQuerySurface" => |env, gl, words| {
            let (display, surface) = (of(env, words.object())?, of(env, words.object())?);
            let what = words.int();
            give(env, gl, words, gl.egl.query_surface(display, surface, what))
        },
        "eglSurfaceAttrib" => |env, gl, words| {
            let (display, surface) = (of(env, words.object())?, of(env, words.object())?);
            done(gl, gl.egl.surface_attribute(display, surface, words.int(), words.int()))
        },
        "eglSwapBuffers" => swap,
        "eglSwapInterval" => |env, gl, words| {
            let display = of(env, words.object())?;
            done(gl, gl.egl.swap_interval(display, words.int()))
        },
        "eglMakeCurrent" => make_current,
        "eglGetCurrentContext" => {
            |env, gl, _| object(handles::new(env, Kind::Context, gl.egl.current_context()))
        }
        "eglGetCurrentDisplay" => |env, gl, _| {
            let display = if gl.egl.current_context() == 0 { 0 } else { DISPLAY };
            object(handles::new(env, Kind::Display, display))
        },
        "eglGetCurrentSurface" => |env, gl, words| {
            let surface = gl.egl.answer(gl.egl.current_surface(words.int()));
            object(handles::new(env, Kind::Surface, surface))
        },
        "eglQueryString" => query_string,
        "eglBindAPI" => |_, gl, words| done(gl, gl.egl.bind_api(words.int())),
        "eglQueryAPI" => |_, _, _| Ok(egl::OPENGL_ES_API as u64),
        "eglReleaseThread" => |env, gl, _| {
            env.blocking(|| gl.egl.release_thread());
            Ok(1)
        },
        "eglWaitClient" | "eglWaitGL" => wait,
        "eglWaitNative" => nothing_wrong,
        // Textures over surfaces and copies into pixmaps exist on no phone.
        "eglBindTexImage" | "eglReleaseTexImage" | "eglCopyBuffers" => cannot,
        "eglCreateSync" => |env, gl, words| create_sync(env, gl, words, egl::BAD_PARAMETER),
        "eglCreateSyncKHR" => |env, gl, words| create_sync(env, gl, words, egl::BAD_ATTRIBUTE),
        "eglDestroySync" | "eglDestroySyncKHR" => |env, gl, words| {
            let (display, sync) = (of(env, words.object())?, of(env, words.object())?);
            done(gl, gl.egl.destroy_sync(display, sync))
        },
        "eglGetSyncAttrib" => sync_attribute,
        "eglClientWaitSync" => wait_sync,
        "eglWaitSync" => |env, gl, words| {
            let (display, sync) = (of(env, words.object())?, of(env, words.object())?);
            done(gl, gl.egl.wait_on_card(display, sync, words.int()))
        },
        "eglCreateImage" => create_image,
        "eglDestroyImage" => |env, gl, words| {
            let (display, image) = (of(env, words.object())?, of(env, words.object())?);
            done(gl, gl.egl.destroy_image(display, image))
        },
        "eglPresentationTimeANDROID" => |env, gl, words| {
            let (display, surface) = (of(env, words.object())?, of(env, words.object())?);
            done(gl, gl.egl.set_time(display, surface, words.long()))
        },
        // `EGL_NO_NATIVE_FENCE_FD_ANDROID`
        "eglDupNativeFenceFDANDROIDImpl" => |_, _, _| Ok(-1i32 as u32 as u64),
        _ => return None,
    })
}
