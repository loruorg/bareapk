//! Stands in for graphics methods that have no Rust code. Each call gets an answer that keeps the app going: a number that
//! names an object, or zero. Drawing calls go to the log with their arguments, and each method is reported as missing.

use bareapk_control::LogLevel;
use bareapk_vm::{Env, Method, NativeCode, Peer};

use crate::raw::Words;
use crate::session::session;

/// Where the platform keeps methods that only draw or measure.
const PACKAGES: [&str; 4] =
    ["android.graphics.", "android.text.", "android.util.PathParser", "com.android.internal.util."];

/// The value behind each number that a recorded method returns.
struct Recorded;

/// Code for a graphics method, or None for a method that must be reported to the app.
pub(crate) fn code(env: &Env, method: &Method) -> Option<NativeCode> {
    let class = method.class().name();
    if !PACKAGES.iter().any(|p| class.starts_with(p)) {
        return None;
    }
    let name = method.name().into_owned();
    env.vm().note_missing(&method.full_name());
    let shorty = method.shorty().to_vec();
    if shorty[0] == b'J' && ["Finalizer", "ReleaseFunc"].iter().any(|w| name.contains(w)) {
        return Some(NativeCode::raw(|env, _, _| Ok(Peer::<Recorded>::finalizer(env) as u64)));
    }
    if shorty[0] == b'J' {
        return Some(NativeCode::raw(|env, _, _| Ok(Peer::new(env, Recorded).raw() as u64)));
    }
    if !name.starts_with("nDraw") {
        return Some(NativeCode::raw(|_, _, _| Ok(0)));
    }
    let class = class.rsplit('.').next().unwrap_or_default().to_owned();
    Some(NativeCode::raw(move |env, _, words| {
        let mut words = Words::new(words);
        // The first argument is the canvas.
        let arguments: Vec<String> = shorty[1..].iter().map(|kind| show(&mut words, *kind)).skip(1).collect();
        let text = format!("{class}.{name}({})", arguments.join(", "));
        session(env).log.write(env.vm().os().gettid() as u32, LogLevel::Debug, "Drawing".into(), text);
        Ok(0)
    }))
}

fn show(words: &mut Words, kind: u8) -> String {
    match kind {
        b'J' => format!("#{}", words.long()),
        b'D' => f64::from_bits(words.long() as u64).to_string(),
        b'F' => words.float().to_string(),
        b'Z' => (words.int() != 0).to_string(),
        b'L' => if words.object().is_null() { "null" } else { "object" }.into(),
        _ => words.int().to_string(),
    }
}
