//! `AMediaFormat`.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_native::{Loan, Reader, Thread, user};
use parking_lot::Mutex;

use super::{Answer, Guest, INVALID_OBJECT, Library, OK, text};
use crate::natives::media::format::{Format, Value};

#[derive(Default)]
struct State {
    format: Format,
    /// Texts and bytes that the app has asked for. It gets their addresses, which hold until it changes the format.
    lent: HashMap<String, Loan>,
}

#[derive(Default)]
pub(in crate::guest) struct Shared(Mutex<State>);

impl Shared {
    pub fn get(&self) -> Format {
        self.0.lock().format.clone()
    }
}

impl Guest {
    /// Gives the app a format, which it must delete.
    pub(super) fn lend_format(&self, format: Format) -> u64 {
        self.formats.lend(Arc::new(Shared(Mutex::new(State { format, lent: HashMap::new() }))))
    }
}

/// The value with the name in the second argument.
fn value(g: &Guest, t: &Thread) -> Option<Value> {
    let format = g.formats.get(t.argument(0))?;
    let state = format.0.lock();
    state.format.get(&text(t.argument(1))?).cloned()
}

/// Writes a value of one kind, and says whether there was one.
fn give<T: user::Plain>(g: &Guest, t: &Thread, f: impl FnOnce(Value) -> Option<T>) -> Answer {
    let found = value(g, t).and_then(f);
    Ok(found.is_some_and(|v| user::write(t.argument(2), v).is_ok()).into())
}

fn set(g: &Guest, t: &Thread, value: Option<Value>) -> Answer {
    if let (Some(f), Some(name), Some(value)) = (g.formats.get(t.argument(0)), text(t.argument(1)), value) {
        let mut state = f.0.lock();
        state.lent.remove(&name);
        state.format.set(&name, value);
    }
    Ok(0)
}

/// The number in the third argument.
fn third(t: &Thread, read: fn(&mut Reader) -> Result<u64, u64>) -> Option<u64> {
    let mut all = t.arguments();
    let _names = (all.integer().ok()?, all.integer().ok()?);
    read(&mut all).ok()
}

/// Keeps bytes for the app and returns their address.
fn lend(state: &mut State, t: &Thread, name: &str, bytes: Vec<u8>) -> u64 {
    // The old bytes stay when they are the same, because the app may still use their address.
    if let Some(kept) = state.lent.get(name).filter(|l| l.read().is_ok_and(|old| old == bytes)) {
        return kept.address();
    }
    let Ok(made) = t.lend(bytes) else { return 0 };
    let at = made.address();
    state.lent.insert(name.to_owned(), made);
    at
}

fn get_text(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(f), Some(name)) = (g.formats.get(t.argument(0)), text(t.argument(1))) else { return Ok(0) };
    let mut state = f.0.lock();
    let Some(Value::Text(v)) = state.format.get(&name) else { return Ok(0) };
    let bytes = [v.as_bytes(), &[0]].concat();
    let at = lend(&mut state, t, &name, bytes);
    Ok(t.write_address(t.argument(2), at).is_ok().into())
}

fn get_bytes(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(f), Some(name)) = (g.formats.get(t.argument(0)), text(t.argument(1))) else { return Ok(0) };
    let mut state = f.0.lock();
    let Some(Value::Bytes(v)) = state.format.get(&name) else { return Ok(0) };
    let (bytes, size) = (v.clone(), v.len() as u64);
    let at = lend(&mut state, t, &name, bytes);
    let given = t.write_address(t.argument(2), at).and_then(|()| t.write_address(t.argument(3), size));
    Ok(given.is_ok().into())
}

fn get_sides(g: &Guest, t: &mut Thread) -> Answer {
    let Some(Value::Rect(sides)) = value(g, t) else { return Ok(0) };
    let done = sides.iter().enumerate().all(|(i, v)| user::write(t.argument(2 + i), *v).is_ok());
    Ok(done.into())
}

fn describe(g: &Guest, t: &mut Thread) -> Answer {
    let Some(f) = g.formats.get(t.argument(0)) else { return Ok(0) };
    let mut state = f.0.lock();
    let bytes = [state.format.to_string().as_bytes(), &[0]].concat();
    // No name of a value is empty.
    Ok(lend(&mut state, t, "", bytes))
}

fn copy(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(to), Some(from)) = (g.formats.get(t.argument(0)), g.formats.get(t.argument(1))) else {
        return Ok(INVALID_OBJECT as u64);
    };
    let format = from.get();
    *to.0.lock() = State { format, lent: HashMap::new() };
    Ok(OK as u64)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AMediaFormat_new", |g, _| Ok(g.lend_format(Format::default()))),
        ("AMediaFormat_delete", |g, t| {
            Ok(if g.formats.release(t.argument(0)) { OK } else { INVALID_OBJECT } as u64)
        }),
        ("AMediaFormat_clear", |g, t| {
            if let Some(f) = g.formats.get(t.argument(0)) {
                let mut state = f.0.lock();
                state.format.clear();
                state.lent.clear();
            }
            Ok(0)
        }),
        ("AMediaFormat_copy", copy),
        ("AMediaFormat_toString", describe),
        ("AMediaFormat_getInt32", |g, t| give(g, t, |v| if let Value::Int(v) = v { Some(v) } else { None })),
        ("AMediaFormat_getInt64", |g, t| give(g, t, |v| if let Value::Long(v) = v { Some(v) } else { None })),
        ("AMediaFormat_getFloat", |g, t| {
            give(g, t, |v| if let Value::Float(v) = v { Some(v.to_bits()) } else { None })
        }),
        ("AMediaFormat_getDouble", |g, t| {
            give(g, t, |v| if let Value::Double(v) = v { Some(v.to_bits()) } else { None })
        }),
        ("AMediaFormat_getSize", |g, t| {
            let Some(Value::Long(v)) = value(g, t) else { return Ok(0) };
            Ok(t.write_address(t.argument(2), v as u64).is_ok().into())
        }),
        ("AMediaFormat_getString", get_text),
        ("AMediaFormat_getBuffer", get_bytes),
        ("AMediaFormat_getRect", get_sides),
        ("AMediaFormat_setInt32", |g, t| set(g, t, Some(Value::Int(t.argument(2) as i32)))),
        ("AMediaFormat_setInt64", |g, t| set(g, t, third(t, Reader::long).map(|v| Value::Long(v as i64)))),
        ("AMediaFormat_setSize", |g, t| set(g, t, Some(Value::Long(t.argument(2) as i64)))),
        ("AMediaFormat_setFloat", |g, t| {
            set(g, t, third(t, Reader::float).map(|v| Value::Float(f32::from_bits(v as u32))))
        }),
        ("AMediaFormat_setDouble", |g, t| {
            set(g, t, third(t, Reader::double).map(|v| Value::Double(f64::from_bits(v))))
        }),
        ("AMediaFormat_setString", |g, t| set(g, t, text(t.argument(2)).map(Value::Text))),
        ("AMediaFormat_setBuffer", |g, t| {
            set(g, t, user::read_bytes(t.argument(2), t.argument(3) as usize).ok().map(Value::Bytes))
        }),
        ("AMediaFormat_setRect", |g, t| {
            let side = |i: usize| t.argument(2 + i) as i32;
            set(g, t, Some(Value::Rect([side(0), side(1), side(2), side(3)])))
        }),
    ])
}
