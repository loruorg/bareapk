//! `EGL10`, the older classes of `javax.microedition.khronos`. Their methods belong to an object.

use bareapk_gl::egl::{DISPLAY, constants as egl};
use bareapk_vm::{Env, Ref, Thrown};

use super::super::Gl;
use super::Native;
use super::egl14::{window_of, window_of_texture};
use super::handles::{attributes, of_old, put};
use crate::raw::Words;

type Answer = Result<u64, Thrown>;
type Done<T> = bareapk_gl::egl::Done<T>;

/// The arguments behind `this`.
struct Call<'a, 'b> {
    env: &'a Env,
    gl: &'a Gl,
    words: &'a mut Words<'b>,
}

impl<'a, 'b> Call<'a, 'b> {
    fn new(env: &'a Env, gl: &'a Gl, words: &'a mut Words<'b>) -> Self {
        words.object();
        Self { env, gl, words }
    }

    fn handle(&mut self, field: &str) -> Result<u64, Thrown> {
        of_old(self.env, self.words.object(), field)
    }

    fn display(&mut self) -> Result<u64, Thrown> {
        self.handle("mEGLDisplay")
    }

    fn config(&mut self) -> Result<i32, Thrown> {
        Ok(self.handle("mEGLConfig")? as i32)
    }

    fn context(&mut self) -> Result<u64, Thrown> {
        self.handle("mEGLContext")
    }

    fn surface(&mut self) -> Result<u64, Thrown> {
        self.handle("mEGLSurface")
    }

    fn attributes(&mut self) -> Result<Vec<(i32, i32)>, Thrown> {
        attributes(self.env, self.words.object(), 0)
    }

    fn done(&self, r: Done<()>) -> Answer {
        let ok = r.is_ok();
        self.gl.egl.answer(r);
        Ok(ok.into())
    }

    /// Writes one number into the array that follows.
    fn give(&mut self, r: Done<impl Into<Option<i32>>>) -> Answer {
        let to = self.words.object();
        let ok = r.is_ok();
        if let Some(value) = self.gl.egl.answer(r.map(Into::into)) {
            put(self.env, to, 0, &[value])?;
        }
        Ok(ok.into())
    }

    /// Fills an array with objects for configurations, and writes how many there are.
    fn give_configs(&mut self, r: Done<Vec<i32>>) -> Answer {
        let (to, room, count) = (self.words.object(), self.words.int(), self.words.object());
        let ok = r.is_ok();
        let mut found = self.gl.egl.answer(r);
        if !ok {
            return Ok(0);
        }
        if !to.is_null() {
            found.truncate(room.max(0) as usize);
            for (i, config) in found.iter().enumerate() {
                let class = "com/google/android/gles_jni/EGLConfigImpl";
                let config = self.env.new_object(class, "(J)V", (i64::from(*config),))?;
                self.env.store_element(to, i as i32, config)?;
            }
        }
        put(self.env, count, 0, &[found.len() as i32])?;
        Ok(1)
    }
}

fn create_window(env: &Env, gl: &Gl, words: &mut Words<'_>, of_texture: bool) -> Answer {
    let mut c = Call::new(env, gl, words);
    let (display, config) = (c.display()?, c.config()?);
    let place: Ref = c.words.object();
    let window = if of_texture { window_of_texture(env, place)? } else { window_of(env, place)? };
    let wishes = c.attributes()?;
    let made = env.blocking(|| gl.egl.create_window_surface(display, config, window, &wishes));
    Ok(gl.egl.answer(made))
}

fn swap(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let mut c = Call::new(env, gl, words);
    let (display, surface) = (c.display()?, c.surface()?);
    let r = env.blocking(|| gl.egl.swap_buffers(display, surface));
    gl.log_frame();
    c.done(r)
}

fn make_current(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let mut c = Call::new(env, gl, words);
    let (display, draw, read, context) = (c.display()?, c.surface()?, c.surface()?, c.context()?);
    let r = env.blocking(|| gl.egl.make_current(display, draw, read, context));
    c.done(r)
}

pub(super) fn find(name: &str) -> Option<Native> {
    Some(match name {
        "_eglGetDisplay" => |_, _, _| Ok(DISPLAY),
        // This one is static.
        "getInitCount" => |_, _, _| Ok(1),
        "eglInitialize" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let r = gl.egl.initialize(c.display()?);
            let ok = r.is_ok();
            let (major, minor) = gl.egl.answer(r);
            if ok {
                put(env, c.words.object(), 0, &[major, minor])?;
            }
            Ok(ok.into())
        },
        "eglTerminate" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let display = c.display()?;
            let r = env.blocking(|| gl.egl.terminate(display));
            c.done(r)
        },
        "eglGetError" => |_, gl, _| Ok(gl.egl.take_error() as u32 as u64),
        "eglChooseConfig" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, wishes) = (c.display()?, c.attributes()?);
            c.give_configs(gl.egl.choose_config(display, &wishes))
        },
        "eglGetConfigs" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let display = c.display()?;
            c.give_configs(gl.egl.configs(display))
        },
        "eglGetConfigAttrib" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, config, what) = (c.display()?, c.config()?, c.words.int());
            c.give(gl.egl.config_attribute(display, config, what))
        },
        "_eglCreateContext" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, config, share) = (c.display()?, c.config()?, c.context()?);
            let wishes = c.attributes()?;
            let made = env.blocking(|| gl.egl.create_context(display, config, share, &wishes));
            Ok(gl.egl.answer(made))
        },
        "eglDestroyContext" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, context) = (c.display()?, c.context()?);
            let r = env.blocking(|| gl.egl.destroy_context(display, context));
            c.done(r)
        },
        "eglQueryContext" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, context, what) = (c.display()?, c.context()?, c.words.int());
            c.give(gl.egl.query_context(display, context, what))
        },
        "_eglCreateWindowSurface" => |env, gl, words| create_window(env, gl, words, false),
        "_eglCreateWindowSurfaceTexture" => |env, gl, words| create_window(env, gl, words, true),
        "_eglCreatePbufferSurface" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, config, wishes) = (c.display()?, c.config()?, c.attributes()?);
            let made = env.blocking(|| gl.egl.create_pbuffer(display, config, &wishes));
            Ok(gl.egl.answer(made))
        },
        // The object that Java has made stays without a surface.
        "_eglCreatePixmapSurface" => |_, gl, _| Ok(gl.egl.answer(Err(egl::BAD_PARAMETER))),
        "eglDestroySurface" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, surface) = (c.display()?, c.surface()?);
            let r = env.blocking(|| gl.egl.destroy_surface(display, surface));
            c.done(r)
        },
        "eglQuerySurface" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let (display, surface, what) = (c.display()?, c.surface()?, c.words.int());
            c.give(gl.egl.query_surface(display, surface, what))
        },
        "eglSwapBuffers" => swap,
        "eglMakeCurrent" => make_current,
        "_eglGetCurrentContext" => |_, gl, _| Ok(gl.egl.current_context()),
        "_eglGetCurrentDisplay" => |_, gl, _| Ok(if gl.egl.current_context() == 0 { 0 } else { DISPLAY }),
        "_eglGetCurrentSurface" => |env, gl, words| {
            let c = Call::new(env, gl, words);
            Ok(gl.egl.answer(gl.egl.current_surface(c.words.int())))
        },
        "eglQueryString" => |env, gl, words| {
            let mut c = Call::new(env, gl, words);
            let r = gl.egl.query_string(c.display()?, c.words.int());
            let known = r.is_ok();
            let text = gl.egl.answer(r);
            if known { env.new_string(text).map(|t| t.offset().into()) } else { Ok(0) }
        },
        "eglReleaseThread" => |env, gl, _| {
            env.blocking(|| gl.egl.release_thread());
            Ok(1)
        },
        "eglWaitGL" | "eglWaitNative" => |env, gl, _| {
            env.blocking(|| gl.egl.with_context(|c| c.device().fence()).map(|f| f.wait(1_000_000_000)));
            gl.egl.answer(Ok(()));
            Ok(1)
        },
        "eglCopyBuffers" => |_, gl, _| Ok(gl.egl.answer(Err(egl::BAD_MATCH))),
        _ => return None,
    })
}
