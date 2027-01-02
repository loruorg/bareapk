//! `libEGL.so` and the libraries of OpenGL ES for the machine code of apps.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, OnceLock};

use bareapk_gl::api::{self, Args, Function, Lent, Memory, Stop};
use bareapk_gl::egl::{DISPLAY, Done, Stopped, constants as egl};
use bareapk_gl::gl::OUT_OF_MEMORY;
use bareapk_native::{Exit, Loan, Process, Thread, user};
use bareapk_vm::Vm;
use parking_lot::Mutex;

use super::window::SurfaceWindow;
use super::{Gl, JavaMemory, of};
use crate::guest;

type Answer = Result<u64, Exit>;
type EglFunction = fn(&Gl, &mut Thread) -> Answer;

/// What guest code has addresses of.
#[derive(Default)]
struct Tables {
    /// Functions that `eglGetProcAddress` has given, by their names.
    functions: Mutex<HashMap<String, u64>>,
    /// Texts with the zero that C wants.
    texts: Mutex<HashMap<String, Loan>>,
}

/// Memory of the app for calls from machine code.
struct GuestMemory {
    /// Bytes of an address.
    word: usize,
    /// Gives memory to machine code that does not see all of this program.
    lender: Option<Arc<Process>>,
}

struct Lease(Loan);

impl Lent for Lease {
    fn address(&self) -> u64 {
        self.0.address()
    }

    fn read(&self) -> Option<Vec<u8>> {
        self.0.read().ok()
    }
}

impl Memory for GuestMemory {
    fn read(&self, at: u64, len: usize) -> Option<&[u8]> {
        JavaMemory.read(at, len)
    }

    fn write(&self, at: u64, bytes: &[u8]) -> Option<()> {
        JavaMemory.write(at, bytes)
    }

    fn text(&self, at: u64) -> Option<Vec<u8>> {
        JavaMemory.text(at)
    }

    fn word(&self) -> usize {
        self.word
    }

    fn lend(&self, bytes: &[u8]) -> Result<Option<Box<dyn Lent>>, Stop> {
        let Some(process) = &self.lender else { return Ok(None) };
        let lent = process.lend(bytes.to_vec()).map_err(|_| Stop::Error(OUT_OF_MEMORY))?;
        Ok(Some(Box::new(Lease(lent))))
    }
}

/// No library of the platform has more functions of OpenGL.
const MOST_NAMES: usize = 1 << 11;
/// No function has more arguments.
const MOST_ARGUMENTS: usize = 16;
const SIGSEGV: i32 = 11;
const YES: u64 = 1;

/// The functions behind the names of a library, as far as somebody has called them.
type Known = Box<[OnceLock<Option<&'static Function>>]>;

/// The code behind all names of a library of OpenGL ES.
pub(crate) fn gl_function(
    vm: &Arc<Vm>,
) -> impl Fn(&mut Thread, usize, &str) -> Result<bool, Exit> + Send + Sync + 'static {
    let runtime = Arc::downgrade(vm);
    // Exists from the first call on. Each name is looked up once.
    let known: OnceLock<(Arc<Gl>, Known)> = OnceLock::new();
    move |t, place, name| {
        let Some(vm) = runtime.upgrade() else { return Ok(false) };
        let (gl, functions) =
            known.get_or_init(|| (of(&vm), (0..MOST_NAMES).map(|_| OnceLock::new()).collect()));
        let found = match functions.get(place) {
            Some(cell) => *cell.get_or_init(|| api::find(name)),
            None => api::find(name),
        };
        let Some(function) = found else { return Ok(false) };
        call(gl, function, t).map(|()| true)
    }
}

/// The code behind all names of `libEGL.so`.
pub(crate) fn egl_function(
    vm: &Arc<Vm>,
) -> impl Fn(&mut Thread, usize, &str) -> Result<bool, Exit> + Send + Sync + 'static {
    let runtime = Arc::downgrade(vm);
    move |t, _, name| {
        let (Some(vm), Some(f)) = (runtime.upgrade(), find(name)) else { return Ok(false) };
        let result = f(&of(&vm), t)?;
        t.give(result);
        Ok(true)
    }
}

/// Calls a function of OpenGL with the arguments of the thread.
fn call(gl: &Gl, function: &'static Function, t: &mut Thread) -> Result<(), Exit> {
    let is_wide = t.abi().is_wide();
    let mut values = [0u64; MOST_ARGUMENTS];
    let mut from = t.arguments();
    for (value, letter) in values.iter_mut().zip(function.args.bytes()) {
        let read = match letter {
            b'f' => from.float(),
            b'q' => from.long(),
            b'l' if !is_wide => from.integer().map(|v| v as i32 as i64 as u64),
            _ => from.integer(),
        };
        *value = read.map_err(|at| fault(function.name, format!("no arguments at {at:#x}")))?;
    }
    // An app with 64 bits sees all memory of this program.
    let memory =
        GuestMemory { word: t.abi().word() as usize, lender: (!is_wide).then(|| t.process().clone()) };
    let args = Args::new(&values[..function.args.len()], &[], &memory);
    let result = gl.egl.call(function, &args);
    tell_app(gl, t)?;
    match result {
        Ok(v) if function.result == 'i' => t.give(v as u32 as u64),
        Ok(v) if function.result != 'v' => t.give(v),
        Ok(_) => {}
        // The call does nothing, as on a phone.
        Err(Stopped::NoContext) => t.give(0),
        Err(Stopped::Fault { argument, needed }) => {
            let at = values[argument.min(MOST_ARGUMENTS - 1)];
            let what = format!("argument {argument} is {at:#x}, where {needed} bytes are needed");
            return Err(fault(function.name, what));
        }
    }
    gl.log_notes();
    Ok(())
}

/// Calls the function of `glDebugMessageCallback` with the messages of the last call.
fn tell_app(gl: &Gl, t: &mut Thread) -> Result<(), Exit> {
    let Some(((function, word), messages)) = gl.egl.with_context(|c| c.take_messages()).flatten() else {
        return Ok(());
    };
    for m in messages {
        let bad = |_| fault("glDebugMessageCallback", "no memory for a message".into());
        let lent = t.process().lend_text(&m.text).map_err(bad)?;
        let numbers = [m.source, m.kind, m.id, m.severity, m.text.len() as u32].map(u64::from);
        let [source, kind, id, severity, length] = numbers;
        t.call(function, &[source, kind, id, severity, length, lent.address(), word])?;
    }
    Ok(())
}

/// The end of a program that gave a bad address.
fn fault(function: &str, what: String) -> Exit {
    Exit::Signal {
        number: SIGSEGV,
        report: format!("signal {SIGSEGV} (SIGSEGV) in {function}: {what}").into(),
    }
}

fn done(gl: &Gl, r: Done<()>) -> Answer {
    let ok = r.is_ok();
    gl.egl.answer(r);
    Ok(ok.into())
}

/// Writes a number of 32 bits where argument `at` says.
fn give(gl: &Gl, t: &Thread, at: usize, r: Done<impl Into<Option<i32>>>) -> Answer {
    let ok = r.is_ok();
    // Without a number, that of the app stays.
    if let Some(value) = gl.egl.answer(r.map(Into::into))
        && user::write(t.argument(at), value).is_err()
    {
        return done(gl, Err(egl::BAD_PARAMETER));
    }
    Ok(ok.into())
}

/// Names and values up to `EGL_NONE`. The words have 32 bits, or the size of an address.
fn attributes(t: &Thread, at: usize, wide: bool) -> Vec<(i32, i32)> {
    const MOST: u64 = 256;
    let from = t.argument(at);
    let size = if wide { t.abi().word() } else { 4 };
    let word = |i: u64| user::read::<i32>(from + i * size).unwrap_or(egl::NONE);
    if from == 0 {
        return Vec::new();
    }
    (0..MOST)
        .map(|i| (word(2 * i), i))
        .take_while(|(name, _)| *name != egl::NONE)
        .map(|(n, i)| (n, word(2 * i + 1)))
        .collect()
}

/// Writes configurations to argument 2, or their number alone.
fn give_configs(gl: &Gl, t: &Thread, r: Done<Vec<i32>>, first: usize) -> Answer {
    let ok = r.is_ok();
    let mut found = gl.egl.answer(r);
    let (to, room, count) = (t.argument(first), t.argument(first + 1) as i32, t.argument(first + 2));
    if !ok {
        return Ok(0);
    }
    if count == 0 {
        return done(gl, Err(egl::BAD_PARAMETER));
    }
    if to != 0 {
        found.truncate(room.max(0) as usize);
        for (i, config) in found.iter().enumerate() {
            let _ = t.write_address(to + i as u64 * t.abi().word(), *config as u64);
        }
    }
    let _ = user::write(count, found.len() as i32);
    Ok(YES)
}

fn create_window(gl: &Gl, t: &mut Thread, wide: bool) -> Answer {
    let window = gl.vm.upgrade().and_then(|vm| {
        let window = guest::of(&vm)?.window(t.argument(2))?;
        Some((window, crate::session::of(&vm)?))
    });
    let Some((window, session)) = window else {
        gl.egl.answer(Err::<(), _>(egl::BAD_NATIVE_WINDOW));
        return Ok(0);
    };
    let wishes = attributes(t, 3, wide);
    let shown = SurfaceWindow::new(window.target.clone(), &session).with_size(move || window.size());
    let window = Arc::new(shown);
    let made = gl.egl.create_window_surface(t.argument(0), t.argument(1) as i32, window, &wishes);
    Ok(gl.egl.answer(made))
}

/// Makes no surface, because no phone has this kind. `config` is the number of the argument with the configuration.
fn no_surface(gl: &Gl, t: &Thread, config: usize) -> Answer {
    let known = gl.egl.check_all(t.argument(0), Some(t.argument(config) as i32), None);
    Ok(gl.egl.answer(known.and(Err(egl::BAD_PARAMETER))))
}

fn create_image(gl: &Gl, t: &mut Thread) -> Answer {
    let (display, context) = (t.argument(0), t.argument(1));
    let (target, buffer) = (t.argument(2) as i32, t.argument(3));
    if target != egl::NATIVE_BUFFER_ANDROID {
        return Ok(gl.egl.answer(gl.egl.create_image(display, context, target, buffer)));
    }
    let picture = gl.vm.upgrade().and_then(|vm| guest::of(&vm)?.buffer_picture(buffer, &gl.egl));
    let made = picture.map(|p| gl.egl.add_image(p)).ok_or(egl::BAD_PARAMETER);
    Ok(gl.egl.answer(made))
}

fn swap(gl: &Gl, t: &mut Thread) -> Answer {
    let r = gl.egl.swap_buffers(t.argument(0), t.argument(1));
    gl.end_frame(&r);
    done(gl, r)
}

fn query_string(gl: &Gl, t: &mut Thread) -> Answer {
    let r = gl.egl.query_string(t.argument(0), t.argument(1) as i32);
    let known = r.is_ok();
    let text = gl.egl.answer(r);
    if !known {
        return Ok(0);
    }
    let Some(vm) = gl.vm.upgrade() else { return Ok(0) };
    let tables = vm.extension::<Tables>();
    let mut texts = tables.texts.lock();
    let text = match texts.entry(text) {
        Entry::Occupied(known) => known.into_mut(),
        Entry::Vacant(place) => {
            let Ok(lent) = t.process().lend_text(place.key()) else {
                return Ok(gl.egl.answer(Err(egl::BAD_ALLOC)));
            };
            place.insert(lent)
        }
    };
    Ok(text.address())
}

/// `eglGetProcAddress`: also functions that no library exports.
fn address(gl: &Gl, t: &mut Thread) -> Answer {
    let Ok(name) = user::text(t.argument(0)) else { return Ok(0) };
    let name = String::from_utf8_lossy(&name).into_owned();
    let Some(vm) = gl.vm.upgrade() else { return Ok(0) };
    let tables = vm.extension::<Tables>();
    if let Some(known) = tables.functions.lock().get(&name) {
        return Ok(*known);
    }
    let own = of(&vm);
    let made = if let Some(f) = find(&name) {
        t.process().add_function(Box::new(move |t| {
            let result = f(&own, t)?;
            t.give(result);
            Ok(())
        }))
    } else if let Some(f) = api::find(&name) {
        t.process().add_function(Box::new(move |t| call(&own, f, t)))
    } else {
        // Apps ask for many names that they can live without.
        return Ok(0);
    };
    let Ok(made) = made else { return Ok(0) };
    tables.functions.lock().insert(name, made);
    Ok(made)
}

/// `wide` says that the attributes have the size of an address, and `unknown` is the error for another kind.
fn create_sync(gl: &Gl, t: &Thread, wide: bool, unknown: i32) -> Answer {
    let attributes = attributes(t, 2, wide);
    let made = gl.egl.create_sync(t.argument(0), t.argument(1) as i32, &attributes, unknown);
    if made.is_ok() {
        // The file of a fence belongs to the sync object now. What it stands for is done already.
        let files = attributes.iter().filter(|(name, _)| *name == egl::SYNC_NATIVE_FENCE_FD_ANDROID);
        files.filter(|(_, file)| *file >= 0).for_each(|(_, file)| _ = t.os().close(*file));
    }
    Ok(gl.egl.answer(made))
}

/// A file for a fence. The work before it is with the device, which does all in its order.
fn fence_file(gl: &Gl, t: &mut Thread) -> Answer {
    /// `EGL_NO_NATIVE_FENCE_FD_ANDROID`
    const NONE: u64 = -1i32 as u32 as u64;
    let made = gl.egl.check_sync(t.argument(0), t.argument(1));
    let made = made.and_then(|()| t.os().open_fence().map_err(|_| egl::BAD_ALLOC));
    Ok(match made {
        Ok(file) => file as u64,
        Err(e) => {
            gl.egl.answer(Err::<(), _>(e));
            NONE
        }
    })
}

fn wait_sync(gl: &Gl, t: &mut Thread) -> Answer {
    let mut from = t.arguments();
    let mut next = || from.integer().unwrap_or(0);
    let (display, sync, _flags) = (next(), next(), next());
    let nanos = from.long().unwrap_or(0);
    Ok(gl.egl.answer(gl.egl.wait_sync(display, sync, nanos)) as u32 as u64)
}

fn wait(gl: &Gl, _: &mut Thread) -> Answer {
    gl.egl.with_context(|c| c.device().fence()).map(|f| f.wait(1_000_000_000));
    done(gl, Ok(()))
}

fn has_time(gl: &Gl, t: &Thread, of_frame: bool) -> Answer {
    let r = gl.egl.has_time(t.argument(0), t.argument(1), t.argument(2) as i32, of_frame);
    Ok(gl.egl.answer(r).into())
}

/// Writes a time for each of `count` names.
fn give_times(gl: &Gl, (count, names, values): (u64, u64, u64), time: impl Fn(i32) -> Done<i64>) -> Answer {
    let all = || {
        for i in 0..u64::try_from(count as i32).map_err(|_| egl::BAD_PARAMETER)? {
            let name = user::read::<i32>(names + i * 4).map_err(|_| egl::BAD_PARAMETER)?;
            user::write(values + i * 8, time(name)?).map_err(|_| egl::BAD_PARAMETER)?;
        }
        Ok(())
    };
    done(gl, all())
}

fn initialize(gl: &Gl, t: &mut Thread) -> Answer {
    let r = gl.egl.initialize(t.argument(0));
    let ok = r.is_ok();
    let (major, minor) = gl.egl.answer(r);
    if ok {
        for (at, v) in [(1, major), (2, minor)] {
            // Each address can be null.
            let _ = user::write(t.argument(at), v);
        }
    }
    Ok(ok.into())
}

fn create_context(gl: &Gl, t: &mut Thread) -> Answer {
    let wishes = attributes(t, 3, false);
    let made = gl.create_context(t.argument(0), t.argument(1) as i32, t.argument(2), &wishes);
    Ok(gl.egl.answer(made))
}

fn find(name: &str) -> Option<EglFunction> {
    Some(match name {
        "eglGetDisplay" => |_, t| Ok(if t.argument(0) == 0 { DISPLAY } else { 0 }),
        "eglGetPlatformDisplay" | "eglGetPlatformDisplayEXT" => |_, _| Ok(DISPLAY),
        "eglInitialize" => initialize,
        "eglTerminate" => |gl, t| done(gl, gl.egl.terminate(t.argument(0))),
        "eglGetError" => |gl, _| Ok(gl.egl.take_error() as u32 as u64),
        "eglGetProcAddress" => address,
        "eglQueryString" => query_string,
        "eglChooseConfig" => |gl, t| {
            let wishes = attributes(t, 1, false);
            give_configs(gl, t, gl.egl.choose_config(t.argument(0), &wishes), 2)
        },
        "eglGetConfigs" => |gl, t| give_configs(gl, t, gl.egl.configs(t.argument(0)), 1),
        "eglGetConfigAttrib" => |gl, t| {
            let r = gl.egl.config_attribute(t.argument(0), t.argument(1) as i32, t.argument(2) as i32);
            give(gl, t, 3, r)
        },
        "eglCreateContext" => create_context,
        "eglDestroyContext" => |gl, t| done(gl, gl.egl.destroy_context(t.argument(0), t.argument(1))),
        "eglQueryContext" => {
            |gl, t| give(gl, t, 3, gl.egl.query_context(t.argument(0), t.argument(1), t.argument(2) as i32))
        }
        "eglCreateWindowSurface" => |gl, t| create_window(gl, t, false),
        "eglCreatePlatformWindowSurface" => |gl, t| create_window(gl, t, true),
        "eglCreatePbufferSurface" => |gl, t| {
            let wishes = attributes(t, 2, false);
            Ok(gl.egl.answer(gl.egl.create_pbuffer(t.argument(0), t.argument(1) as i32, &wishes)))
        },
        "eglCreatePixmapSurface" | "eglCreatePlatformPixmapSurface" => |gl, t| no_surface(gl, t, 1),
        "eglCreatePbufferFromClientBuffer" => |gl, t| no_surface(gl, t, 3),
        "eglDestroySurface" => |gl, t| done(gl, gl.egl.destroy_surface(t.argument(0), t.argument(1))),
        "eglQuerySurface" => {
            |gl, t| give(gl, t, 3, gl.egl.query_surface(t.argument(0), t.argument(1), t.argument(2) as i32))
        }
        "eglSurfaceAttrib" => |gl, t| {
            let (what, value) = (t.argument(2) as i32, t.argument(3) as i32);
            done(gl, gl.egl.surface_attribute(t.argument(0), t.argument(1), what, value))
        },
        "eglSwapBuffers" | "eglSwapBuffersWithDamageKHR" | "eglSwapBuffersWithDamageEXT" => swap,
        "eglSwapInterval" => |gl, t| done(gl, gl.egl.swap_interval(t.argument(0), t.argument(1) as i32)),
        "eglMakeCurrent" => {
            |gl, t| done(gl, gl.egl.make_current(t.argument(0), t.argument(1), t.argument(2), t.argument(3)))
        }
        "eglGetCurrentContext" => |gl, _| Ok(gl.egl.current_context()),
        "eglGetCurrentDisplay" => |gl, _| Ok(if gl.egl.current_context() == 0 { 0 } else { DISPLAY }),
        "eglGetCurrentSurface" => |gl, t| Ok(gl.egl.answer(gl.egl.current_surface(t.argument(0) as i32))),
        "eglBindAPI" => |gl, t| done(gl, gl.egl.bind_api(t.argument(0) as i32)),
        "eglQueryAPI" => |_, _| Ok(egl::OPENGL_ES_API as u64),
        "eglReleaseThread" => |gl, _| {
            gl.egl.release_thread();
            Ok(YES)
        },
        "eglWaitClient" | "eglWaitGL" => wait,
        "eglWaitNative" => |gl, _| done(gl, Ok(())),
        // Textures over surfaces and copies into pixmaps exist on no phone.
        "eglBindTexImage" | "eglReleaseTexImage" | "eglCopyBuffers" => |gl, t| {
            let known = gl.egl.check_all(t.argument(0), None, Some(t.argument(1)));
            done(gl, known.and(Err(egl::BAD_MATCH)))
        },
        "eglCreateSync" => |gl, t| create_sync(gl, t, true, egl::BAD_PARAMETER),
        "eglCreateSyncKHR" => |gl, t| create_sync(gl, t, false, egl::BAD_ATTRIBUTE),
        "eglDestroySync" | "eglDestroySyncKHR" => {
            |gl, t| done(gl, gl.egl.destroy_sync(t.argument(0), t.argument(1)))
        }
        "eglSignalSyncKHR" => {
            |gl, t| done(gl, gl.egl.signal_sync(t.argument(0), t.argument(1), t.argument(2) as i32))
        }
        "eglClientWaitSync" | "eglClientWaitSyncKHR" => wait_sync,
        "eglWaitSync" | "eglWaitSyncKHR" => {
            |gl, t| done(gl, gl.egl.wait_on_card(t.argument(0), t.argument(1), t.argument(2) as i32))
        }
        "eglGetSyncAttribKHR" => {
            |gl, t| give(gl, t, 3, gl.egl.sync_attribute(t.argument(0), t.argument(1), t.argument(2) as i32))
        }
        "eglGetSyncAttrib" => |gl, t| {
            let r = gl.egl.sync_attribute(t.argument(0), t.argument(1), t.argument(2) as i32);
            let ok = r.is_ok();
            let value = gl.egl.answer(r);
            if ok {
                let _ = t.write_address(t.argument(3), value as u64);
            }
            Ok(ok.into())
        },
        "eglCreateImage" | "eglCreateImageKHR" => create_image,
        "eglDestroyImage" | "eglDestroyImageKHR" => {
            |gl, t| done(gl, gl.egl.destroy_image(t.argument(0), t.argument(1)))
        }
        // The buffer has the same name on both sides.
        "eglGetNativeClientBufferANDROID" => |_, t| {
            let at = t.argument(0);
            Ok(if at == 0 { 0 } else { at + guest::buffer::head_of(t) })
        },
        "eglSetDamageRegionKHR" => {
            |gl, t| done(gl, gl.egl.set_damage(t.argument(0), t.argument(1), t.argument(3) as i32))
        }
        "eglPresentationTimeANDROID" => |gl, t| {
            let mut words = t.arguments();
            let (Ok(display), Ok(surface), Ok(time)) = (words.integer(), words.integer(), words.long())
            else {
                return done(gl, Err(egl::BAD_PARAMETER));
            };
            done(gl, gl.egl.set_time(display, surface, time as i64))
        },
        "eglGetNextFrameIdANDROID" => |gl, t| {
            let r = gl.egl.next_frame(t.argument(0), t.argument(1));
            let known = r.and_then(|id| user::write(t.argument(2), id).map_err(|_| egl::BAD_PARAMETER));
            done(gl, known)
        },
        "eglGetCompositorTimingSupportedANDROID" => |gl, t| has_time(gl, t, false),
        "eglGetFrameTimestampSupportedANDROID" => |gl, t| has_time(gl, t, true),
        "eglGetCompositorTimingANDROID" => |gl, t| {
            let (display, surface) = (t.argument(0), t.argument(1));
            let places = (t.argument(2), t.argument(3), t.argument(4));
            give_times(gl, places, |what| gl.egl.screen_time(display, surface, what))
        },
        "eglGetFrameTimestampsANDROID" => |gl, t| {
            let mut words = t.arguments();
            let mut next = || words.integer().ok();
            let (Some(display), Some(surface)) = (next(), next()) else {
                return done(gl, Err(egl::BAD_PARAMETER));
            };
            let (Ok(frame), Ok(count), Ok(names), Ok(values)) =
                (words.long(), words.integer(), words.integer(), words.integer())
            else {
                return done(gl, Err(egl::BAD_PARAMETER));
            };
            give_times(gl, (count, names, values), |what| gl.egl.frame_time(display, surface, frame, what))
        },
        "eglDupNativeFenceFDANDROID" => fence_file,
        _ => return None,
    })
}
