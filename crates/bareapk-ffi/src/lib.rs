//! C interface of BareAPK. `include/bareapk.h` describes each function.

use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::Mutex,
    time::Duration,
};

use bareapk::{App, Events, Failure, FailureKind, Result, Runtime, actions, methods, server};
use serde_json::{Value, json};

/// A running app and its events.
pub struct Handle {
    app: App,
    events: Mutex<Events>,
}

/// Bytes that the caller gives back.
#[repr(C)]
pub struct Bytes {
    data: *mut u8,
    length: usize,
}

/// A picture of the screen.
#[repr(C)]
pub struct Picture {
    width: u32,
    height: u32,
    sequence: u64,
    pixels: Bytes,
}

thread_local! {
    static FAILURE: RefCell<CString> = RefCell::default();
}

fn text(value: impl Into<Vec<u8>>) -> CString {
    let mut bytes = value.into();
    // JSON text has no zero byte. Another text ends at its first one, as C reads it.
    if let Some(end) = bytes.iter().position(|byte| *byte == 0) {
        bytes.truncate(end);
    }
    CString::new(bytes).unwrap_or_default()
}

/// Runs the body of a function. A failure, also a panic, becomes the last failure of the thread.
fn run<T>(body: impl FnOnce() -> Result<T>) -> Option<T> {
    let panicked = |_| Err(Failure::new(FailureKind::Internal, "BareAPK made a mistake. Please report it."));
    match catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(panicked) {
        Ok(value) => Some(value),
        Err(failure) => {
            let message = json!(failure);
            FAILURE.with(|last| last.replace(text(message.to_string())));
            None
        }
    }
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::InvalidRequest, message)
}

/// # Safety
/// The pointer is null or points to text that ends with a zero byte.
unsafe fn read<'a>(pointer: *const c_char, name: &str) -> Result<&'a str> {
    if pointer.is_null() {
        return Err(invalid(format!("`{name}` is NULL")));
    }
    // SAFETY: the caller promises it.
    unsafe { CStr::from_ptr(pointer) }.to_str().map_err(|_| invalid(format!("`{name}` is not UTF-8")))
}

/// # Safety
/// The pointer is null or points to text that ends with a zero byte.
unsafe fn json_or_null(pointer: *const c_char, name: &str) -> Result<Value> {
    if pointer.is_null() {
        return Ok(Value::Null);
    }
    // SAFETY: the caller promises it.
    parse(unsafe { read(pointer, name) }?)
}

fn parse(source: &str) -> Result<Value> {
    serde_json::from_str(source).map_err(|error| invalid(format!("wrong JSON: {error}")))
}

/// # Safety
/// The pointer is null or comes from [`bareapk_start`] and was not freed.
unsafe fn handle<'a>(app: *const Handle) -> Result<&'a Handle> {
    // SAFETY: the caller promises it.
    unsafe { app.as_ref() }.ok_or_else(|| invalid("the app is NULL"))
}

fn give(value: &Value) -> *mut c_char {
    text(value.to_string()).into_raw()
}

fn give_bytes(bytes: Vec<u8>) -> Bytes {
    let bytes = Box::leak(bytes.into_boxed_slice());
    Bytes { data: bytes.as_mut_ptr(), length: bytes.len() }
}

/// See `bareapk.h`.
#[unsafe(no_mangle)]
pub extern "C" fn bareapk_version() -> *const c_char {
    const VERSION: &CStr =
        match CStr::from_bytes_with_nul(concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes()) {
            Ok(version) => version,
            Err(_) => c"",
        };
    VERSION.as_ptr()
}

/// See `bareapk.h`.
#[unsafe(no_mangle)]
pub extern "C" fn bareapk_error() -> *const c_char {
    FAILURE.with(|last| last.borrow().as_ptr())
}

/// The runtime that `data`, `image` and `program` describe. The other options stay.
fn open(options: &mut Value) -> Result<Runtime> {
    let mut take = |name: &str| match options.as_object_mut().and_then(|fields| fields.remove(name)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(path)) => Ok(Some(path)),
        Some(_) => Err(invalid(format!("`{name}` must be text"))),
    };
    let (data, image, program) = (take("data")?, take("image")?, take("program")?);
    let mut runtime = data.map_or_else(Runtime::open, Runtime::in_folder)?;
    if let Some(image) = image {
        runtime = runtime.with_image(image);
    }
    if let Some(program) = program {
        runtime = runtime.with_program(program);
    }
    Ok(runtime)
}

fn start(options: &str) -> Result<Handle> {
    let mut options = parse(options)?;
    let runtime = open(&mut options)?;
    let app = server::prepare(&runtime, options)?.start()?;
    let events = Mutex::new(app.events());
    Ok(Handle { app, events })
}

/// See `bareapk.h`.
///
/// # Safety
/// `options` is null or points to text that ends with a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_start(options: *const c_char) -> *mut Handle {
    // SAFETY: the caller promises it.
    run(|| start(unsafe { read(options, "options") }?))
        .map_or(ptr::null_mut(), |handle| Box::into_raw(Box::new(handle)))
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is a live handle or null. The texts are null or end with a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_act(
    app: *const Handle,
    action: *const c_char,
    arguments: *const c_char,
) -> *mut c_char {
    run(|| {
        // SAFETY: the caller promises all three.
        let (app, action) = unsafe { (handle(app)?, read(action, "action")?) };
        // SAFETY: as above.
        let arguments = unsafe { json_or_null(arguments, "arguments") }?;
        Ok(give(&actions::run(&app.app, action, arguments)?.json))
    })
    .unwrap_or(ptr::null_mut())
}

/// Puts the PNG file that an action makes into `png`.
///
/// # Safety
/// `app` is a live handle or null. `png` is null or can be written.
unsafe fn act_for_png(
    app: *const Handle,
    png: *mut Bytes,
    make: impl FnOnce(&App) -> Result<Vec<u8>>,
) -> bool {
    run(|| {
        // SAFETY: the caller promises it.
        let app = unsafe { handle(app) }?;
        if png.is_null() {
            return Err(invalid("`png` is NULL"));
        }
        // SAFETY: it is not null, and the caller promises that it can be written.
        unsafe { png.write(give_bytes(make(&app.app)?)) };
        Ok(())
    })
    .is_some()
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is a live handle or null. `png` is null or can be written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_screenshot(app: *const Handle, png: *mut Bytes) -> bool {
    // SAFETY: the caller promises it.
    unsafe { act_for_png(app, png, App::screenshot) }
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is a live handle or null. `shortcut` is null or points to text that ends with a zero byte. `png` is null or can be
/// written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_icon(
    app: *const Handle,
    size: u32,
    shortcut: *const c_char,
    png: *mut Bytes,
) -> bool {
    let make = |app: &App| {
        // SAFETY: the caller promises it.
        let id = unsafe { (!shortcut.is_null()).then(|| read(shortcut, "shortcut")) };
        app.icon(size, id.transpose()?.map(str::to_owned))
    };
    // SAFETY: the caller promises it.
    unsafe { act_for_png(app, png, make) }
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is a live handle or null. `frame` is null or can be written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_frame_read(app: *const Handle, after: u64, frame: *mut Picture) -> bool {
    run(|| {
        // SAFETY: the caller promises it.
        let app = unsafe { handle(app) }?;
        if frame.is_null() {
            return Err(invalid("`frame` is NULL"));
        }
        if app.app.frame_sequence() == after {
            return Ok(false);
        }
        let Some(picture) = app.app.frame() else { return Ok(false) };
        let (width, height, sequence) = (picture.width, picture.height, picture.sequence);
        // SAFETY: it is not null, and the caller promises that it can be written.
        unsafe { frame.write(Picture { width, height, sequence, pixels: give_bytes(picture.pixels) }) };
        Ok(true)
    })
    .unwrap_or(false)
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is a live handle or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_event(app: *const Handle, timeout_ms: u32) -> *mut c_char {
    run(|| {
        // SAFETY: the caller promises it.
        let app = unsafe { handle(app) }?;
        let events = app.events.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(events
            .next_within(Duration::from_millis(timeout_ms.into()))
            .map_or(ptr::null_mut(), |event| give(&json!(event))))
    })
    .unwrap_or(ptr::null_mut())
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is a live handle or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_running(app: *const Handle) -> bool {
    // SAFETY: the caller promises it.
    run(|| Ok(unsafe { handle(app) }?.app.exit_reason().is_none())).unwrap_or(false)
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is a live handle or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_stop(app: *const Handle) -> bool {
    // SAFETY: the caller promises it.
    run(|| unsafe { handle(app) }?.app.stop()).is_some()
}

/// See `bareapk.h`.
///
/// # Safety
/// `app` is null or comes from [`bareapk_start`], and nobody uses it any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_app_free(app: *mut Handle) {
    if !app.is_null() {
        // SAFETY: the box was made in `bareapk_start`, and the caller promises that this is the last use.
        let app = unsafe { Box::from_raw(app) };
        run(|| {
            drop(app);
            Ok(())
        });
    }
}

/// See `bareapk.h`.
///
/// # Safety
/// The texts are null or end with a zero byte. `on_event` is null or a function that can be called on this thread with `data`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_call(
    options: *const c_char,
    method: *const c_char,
    arguments: *const c_char,
    on_event: Option<unsafe extern "C" fn(event: *const c_char, data: *mut c_void) -> bool>,
    data: *mut c_void,
) -> *mut c_char {
    run(|| {
        // SAFETY: the caller promises it.
        let json = |pointer, name| unsafe { json_or_null(pointer, name) };
        let mut options = json(options, "options")?;
        let runtime = open(&mut options)?;
        // SAFETY: the caller promises it.
        let method = methods::find(unsafe { read(method, "method") }?)?;
        let answer = method.run(&runtime, json(arguments, "arguments")?, &mut |event| {
            let event = text(json!(event).to_string());
            // SAFETY: the caller promises it, and the text lives until the function returns.
            on_event.is_none_or(|on_event| unsafe { on_event(event.as_ptr(), data) })
        })?;
        Ok(give(&answer))
    })
    .unwrap_or(ptr::null_mut())
}

/// See `bareapk.h`.
#[unsafe(no_mangle)]
pub extern "C" fn bareapk_actions() -> *mut c_char {
    run(|| Ok(give(&actions::describe()))).unwrap_or(ptr::null_mut())
}

/// See `bareapk.h`.
///
/// # Safety
/// `text` is null or comes from this library and was not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_text_free(text: *mut c_char) {
    if !text.is_null() {
        // SAFETY: the text was made by `CString::into_raw`.
        drop(unsafe { CString::from_raw(text) });
    }
}

/// See `bareapk.h`.
///
/// # Safety
/// `bytes` comes from this library and was not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bareapk_bytes_free(bytes: Bytes) {
    if !bytes.data.is_null() {
        // SAFETY: the bytes were made by `give_bytes` from a boxed slice of this length.
        drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(bytes.data, bytes.length)) });
    }
}
