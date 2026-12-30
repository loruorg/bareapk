//! `android.util`: the log, the event log and small helpers.

use bareapk_control::LogLevel;
use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::session::session;

/// Longest text of one line, as `logd` has it.
const MOST_PAYLOAD: i32 = 4068;

fn level(priority: i32) -> LogLevel {
    match priority {
        ..=2 => LogLevel::Verbose,
        3 => LogLevel::Debug,
        4 => LogLevel::Info,
        5 => LogLevel::Warn,
        6 => LogLevel::Error,
        7.. => LogLevel::Fatal,
    }
}

/// The least important level that a tag writes, from the property `log.tag.<tag>`.
fn is_loggable(env: &Env, tag: Option<String>, priority: i32) -> bool {
    let os = env.vm().os();
    let named = tag.and_then(|tag| os.property(&format!("log.tag.{tag}")));
    let least = match named.or_else(|| os.property("log.tag")).and_then(|v| v.chars().next()) {
        Some('V' | 'v') => 2,
        Some('D' | 'd') => 3,
        Some('W' | 'w') => 5,
        Some('E' | 'e') => 6,
        Some('F' | 'f' | 'A' | 'a') => 7,
        Some('S' | 's') => 8,
        _ => 4,
    };
    priority >= least
}

fn println(env: &Env, _buffer: i32, priority: i32, tag: Option<String>, text: String) -> i32 {
    let tag = tag.unwrap_or_default();
    let len = tag.len() + text.len() + 3;
    session(env).log.write(env.vm().os().gettid() as u32, level(priority), tag, text);
    len as i32
}

fn payload(_: &Env) -> i32 {
    MOST_PAYLOAD
}

/// The event log of the system is for developers of the platform. An app cannot read it back.
fn event_text(_: &Env, _tag: i32, _text: Option<String>) -> i32 {
    1
}

fn event_int(_: &Env, _tag: i32, _value: i32) -> i32 {
    1
}

fn event_long(_: &Env, _tag: i32, _value: i64) -> i32 {
    1
}

fn event_float(_: &Env, _tag: i32, _value: f32) -> i32 {
    1
}

fn event_list(_: &Env, _tag: i32, _values: Ref) -> i32 {
    1
}

fn stats(_: &Env, _bytes: Ref, _size: i32, _atom: i32) {}

/// Copies text into native memory as modified UTF-8. Gives the length, or minus the needed length.
fn to_modified_utf8(
    env: &Env,
    text: Ref,
    units: i32,
    address: i64,
    offset: i32,
    len: i32,
) -> Result<i32, Thrown> {
    let bytes = crate::text::modified_utf8(env.text(text).units().take(units.max(0) as usize));
    let room = (i64::from(len) - i64::from(offset) - 1).max(0) as usize;
    if bytes.len() > room {
        return Ok(-(bytes.len() as i32));
    }
    let at = (address + i64::from(offset)) as *mut u8;
    // SAFETY: the Java side owns `len` bytes at `address`, and the text with its zero fits behind `offset`.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        at.add(bytes.len()).write(0);
    }
    Ok(bytes.len() as i32)
}

fn from_modified_utf8(env: &Env, address: i64, offset: i32, len: i32) -> Result<Ref, Thrown> {
    let at = (address + i64::from(offset)) as *const u8;
    // SAFETY: the Java side owns `len` bytes there.
    let bytes = unsafe { std::slice::from_raw_parts(at, len.max(0) as usize) }.to_vec();
    env.new_string_mutf8(&bytes)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/util/Log")
        .method("isLoggable", "(Ljava/lang/String;I)Z", is_loggable)
        .method("println_native", "(IILjava/lang/String;Ljava/lang/String;)I", println)
        .method("logger_entry_max_payload_native", "()I", payload);
    reg.class("android/util/EventLog")
        .method("writeEvent", "(II)I", event_int)
        .method("writeEvent", "(IJ)I", event_long)
        .method("writeEvent", "(IF)I", event_float)
        .method("writeEvent", "(ILjava/lang/String;)I", event_text)
        .method("writeEvent", "(I[Ljava/lang/Object;)I", event_list);
    reg.class("android/util/StatsLog").method("writeImpl", "([BII)V", stats);
    reg.class("android/util/CharsetUtils")
        .method("toModifiedUtf8Bytes", "(Ljava/lang/String;IJII)I", to_modified_utf8)
        .method("fromModifiedUtf8Bytes", "(JII)Ljava/lang/String;", from_modified_utf8);
}
