//! `android.os.SystemProperties`.

use bareapk_vm::{Env, Ref, Registry, Thrown};
use parking_lot::Mutex;
use sha1::{Digest, Sha1};

/// Names behind the handles that Java code keeps. A handle is the place in the list, from 1.
#[derive(Default)]
struct Handles(Mutex<Vec<String>>);

fn value(env: &Env, name: &str) -> Option<String> {
    env.vm().os().property(name).filter(|v| !v.is_empty())
}

fn find(env: &Env, name: String) -> i64 {
    if env.vm().os().property(&name).is_none() {
        return 0;
    }
    let handles = env.vm().extension::<Handles>();
    let mut handles = handles.0.lock();
    let at = handles.iter().position(|n| *n == name).unwrap_or_else(|| {
        handles.push(name);
        handles.len() - 1
    });
    at as i64 + 1
}

fn named(env: &Env, handle: i64) -> Option<String> {
    let handles = env.vm().extension::<Handles>();
    let name = usize::try_from(handle - 1).ok().and_then(|n| handles.0.lock().get(n).cloned())?;
    value(env, &name)
}

fn get(env: &Env, name: String, default: Option<String>) -> Option<String> {
    value(env, &name).or(default)
}

fn get_handle(env: &Env, handle: i64) -> String {
    named(env, handle).unwrap_or_default()
}

/// A number as C code reads it: decimal, or with `0x` or `0` before it.
fn number(text: &str) -> Option<i64> {
    let text = text.trim();
    let (negative, digits) = text.strip_prefix('-').map_or((false, text), |rest| (true, rest));
    let value = if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()?
    } else if digits.len() > 1 && digits.starts_with('0') {
        i64::from_str_radix(digits, 8).ok()?
    } else {
        digits.parse().ok()?
    };
    Some(if negative { -value } else { value })
}

fn boolean(text: &str) -> Option<bool> {
    match text {
        "1" | "y" | "yes" | "on" | "true" => Some(true),
        "0" | "n" | "no" | "off" | "false" => Some(false),
        _ => None,
    }
}

fn int(value: Option<String>, default: i32) -> i32 {
    value.and_then(|v| number(&v)).and_then(|n| i32::try_from(n).ok()).unwrap_or(default)
}

fn long(value: Option<String>, default: i64) -> i64 {
    value.and_then(|v| number(&v)).unwrap_or(default)
}

fn get_int(env: &Env, name: String, default: i32) -> i32 {
    int(value(env, &name), default)
}

fn get_int_handle(env: &Env, handle: i64, default: i32) -> i32 {
    int(named(env, handle), default)
}

fn get_long(env: &Env, name: String, default: i64) -> i64 {
    long(value(env, &name), default)
}

fn get_long_handle(env: &Env, handle: i64, default: i64) -> i64 {
    long(named(env, handle), default)
}

fn get_boolean(env: &Env, name: String, default: bool) -> bool {
    value(env, &name).and_then(|v| boolean(&v)).unwrap_or(default)
}

fn get_boolean_handle(env: &Env, handle: i64, default: bool) -> bool {
    named(env, handle).and_then(|v| boolean(&v)).unwrap_or(default)
}

fn set(env: &Env, name: String, value: Option<String>) -> Result<(), Thrown> {
    let set = env.vm().os().set_property(&name, &value.unwrap_or_default());
    set.map_err(|_| {
        env.throw("java/lang/RuntimeException", "failed to set system property (check logcat for reason)")
    })
}

/// The properties of a session change only through the session itself, which tells the app in other ways.
fn nothing(_: &Env) {}

/// A digest of properties and their values. The Java code would load all providers of cryptography for it, at each start.
fn digest_of(env: &Env, keys: Ref) -> Result<String, Thrown> {
    let mut names = Vec::new();
    for key in env.elements::<Ref>(keys)?.iter() {
        names.push(env.string(key)?);
    }
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let mut digest = Sha1::new();
    for name in names {
        let value = env.vm().os().property(&name).unwrap_or_default();
        digest.update(format!("{name}={value}\n"));
    }
    Ok(digest.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/os/SystemProperties")
        .method("native_find", "(Ljava/lang/String;)J", find)
        .method("native_get", "(J)Ljava/lang/String;", get_handle)
        .method("native_get", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", get)
        .method("native_get_int", "(Ljava/lang/String;I)I", get_int)
        .method("native_get_int", "(JI)I", get_int_handle)
        .method("native_get_long", "(Ljava/lang/String;J)J", get_long)
        .method("native_get_long", "(JJ)J", get_long_handle)
        .method("native_get_boolean", "(Ljava/lang/String;Z)Z", get_boolean)
        .method("native_get_boolean", "(JZ)Z", get_boolean_handle)
        .method("native_set", "(Ljava/lang/String;Ljava/lang/String;)V", set)
        .method("native_add_change_callback", "()V", nothing)
        .method("native_report_sysprop_change", "()V", nothing)
        .replace("digestOf", "([Ljava/lang/String;)Ljava/lang/String;", digest_of);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_switches() {
        assert_eq!(
            ["12", " -7", "0x1F", "010", "x", ""].map(number),
            [Some(12), Some(-7), Some(31), Some(8), None, None]
        );
        assert_eq!(["true", "0", "off", "maybe"].map(boolean), [Some(true), Some(false), Some(false), None]);
    }
}
