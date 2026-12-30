//! `CursorWindow`: a part of the rows of a query, with a limit for its memory.

use bareapk_sql::{Value, short_text};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::errors::throw_text;
use crate::natives::os::parcel;

const CLASS: &str = "android/database/CursorWindow";
const STATE: &str = "java/lang/IllegalStateException";
/// The memory that each value of a row takes, besides the bytes of texts and blobs.
const SLOT: usize = 16;

/// Numbers of the types of values.
mod kind {
    pub const NULL: i32 = 0;
    pub const INTEGER: i32 = 1;
    pub const FLOAT: i32 = 2;
    pub const STRING: i32 = 3;
    pub const BLOB: i32 = 4;
}

#[derive(Default)]
pub(super) struct Rows {
    columns: usize,
    rows: Vec<Vec<Value>>,
    used: usize,
}

/// The Rust side of a `CursorWindow`.
pub(super) struct Window {
    name: String,
    size: usize,
    rows: Mutex<Rows>,
}

impl Window {
    pub fn clear(&self) {
        *self.rows.lock() = Rows::default();
    }

    pub fn set_columns(&self, count: usize) -> bool {
        let mut own = self.rows.lock();
        if own.columns != count && (own.columns > 0 || !own.rows.is_empty()) {
            return false;
        }
        own.columns = count;
        true
    }

    /// Adds a row of `NULL`. Gives false if there is no room.
    fn add_row(&self) -> bool {
        let mut own = self.rows.lock();
        let len = own.columns * SLOT;
        if own.used + len > self.size {
            return false;
        }
        own.used += len;
        let row = vec![Value::Null; own.columns];
        own.rows.push(row);
        true
    }

    fn put(&self, row: i32, column: i32, value: Value) -> bool {
        let mut own = self.rows.lock();
        let own = &mut *own;
        // A text has a zero at its end.
        let len = match &value {
            Value::Text(t) => (t.len() + 1).next_multiple_of(4),
            Value::Blob(b) => b.len().next_multiple_of(4),
            _ => 0,
        };
        let place = usize::try_from(row).ok().and_then(|r| own.rows.get_mut(r));
        let place = place.and_then(|r| r.get_mut(usize::try_from(column).ok()?));
        let Some(place) = place.filter(|_| own.used + len <= self.size) else { return false };
        own.used += len;
        *place = value;
        true
    }

    /// Adds a whole row, or nothing if there is no room.
    pub fn push(&self, values: &[Value]) -> bool {
        if !self.add_row() {
            return false;
        }
        let row = self.rows.lock().rows.len() as i32 - 1;
        let fits = values.iter().enumerate().all(|(i, v)| self.put(row, i as i32, v.clone()));
        if !fits {
            self.rows.lock().rows.pop();
        }
        fits
    }

    fn get(&self, row: i32, column: i32) -> Option<Value> {
        let own = self.rows.lock();
        own.rows.get(usize::try_from(row).ok()?)?.get(usize::try_from(column).ok()?).cloned()
    }

    /// All content as bytes, for a parcel.
    fn to_bytes(&self) -> Vec<u8> {
        let own = self.rows.lock();
        let mut out = Vec::with_capacity(own.used + 32);
        let mut number = |n: usize| out.extend((n as u64).to_le_bytes());
        number(self.size);
        number(own.columns);
        number(own.rows.len());
        for value in own.rows.iter().flatten() {
            let (kind, bytes): (i32, Vec<u8>) = match value {
                Value::Null => (kind::NULL, Vec::new()),
                Value::Int(i) => (kind::INTEGER, i.to_le_bytes().to_vec()),
                Value::Real(r) => (kind::FLOAT, r.to_le_bytes().to_vec()),
                Value::Text(t) => (kind::STRING, t.bytes().to_vec()),
                Value::Blob(b) => (kind::BLOB, b.bytes().to_vec()),
            };
            out.push(kind as u8);
            out.extend((bytes.len() as u64).to_le_bytes());
            out.extend(bytes);
        }
        out
    }

    fn of_bytes(name: String, mut data: &[u8]) -> Option<Window> {
        fn take<'d>(data: &mut &'d [u8], len: usize) -> Option<&'d [u8]> {
            let (own, rest) = data.split_at_checked(len)?;
            *data = rest;
            Some(own)
        }
        fn number(data: &mut &[u8]) -> Option<usize> {
            Some(u64::from_le_bytes(take(data, 8)?.try_into().ok()?) as usize)
        }
        let size = number(&mut data)?;
        let columns = number(&mut data)?;
        let count = number(&mut data)?;
        let window = Window { name, size, rows: Mutex::default() };
        window.set_columns(columns);
        for _ in 0..count {
            let mut row = Vec::with_capacity(columns.min(1 << 12));
            for _ in 0..columns {
                let kind = i32::from(*take(&mut data, 1)?.first()?);
                let len = number(&mut data)?;
                let bytes = take(&mut data, len)?;
                row.push(match kind {
                    kind::INTEGER => Value::Int(i64::from_le_bytes(bytes.try_into().ok()?)),
                    kind::FLOAT => Value::Real(f64::from_le_bytes(bytes.try_into().ok()?)),
                    kind::STRING => Value::Text(bytes.to_vec().into()),
                    kind::BLOB => Value::Blob(bytes.to_vec().into()),
                    _ => Value::Null,
                });
            }
            window.push(&row);
        }
        Some(window)
    }
}

type This = Peer<Window>;

fn create(env: &Env, name: String, size: i32) -> Result<This, Thrown> {
    match usize::try_from(size) {
        Ok(size) => Ok(Peer::new(env, Window { name, size, rows: Mutex::default() })),
        Err(_) => {
            let text = format!("Could not allocate CursorWindow '{name}' of size {size} due to error -38.");
            Err(env.throw("android/database/CursorWindowAllocationException", &text))
        }
    }
}

fn write_to_parcel(env: &Env, window: This, parcel: Ref) -> Result<(), Thrown> {
    let parcel = parcel::of_object(env, parcel)?;
    parcel.write_bytes(window.name.as_bytes());
    parcel.write_bytes(&window.to_bytes());
    Ok(())
}

fn of_parcel(env: &Env, parcel: Ref) -> Result<This, Thrown> {
    let parcel = parcel::of_object(env, parcel)?;
    let name = parcel.read_bytes().map(|n| String::from_utf8_lossy(&n).into_owned());
    let window = parcel.read_bytes().and_then(|data| Window::of_bytes(name?, &data));
    let failed = || {
        let text = "Could not create CursorWindow from Parcel due to error -22, process fd count=0";
        env.throw("android/database/CursorWindowAllocationException", text)
    };
    Ok(Peer::new(env, window.ok_or_else(failed)?))
}

fn value(env: &Env, window: &This, row: i32, column: i32) -> Result<Value, Thrown> {
    window.get(row, column).ok_or_else(|| {
        let text = format!(
            "Couldn't read row {row}, col {column} from CursorWindow.  \
             Make sure the Cursor is initialized correctly before accessing data from it."
        );
        env.throw(STATE, &text)
    })
}

fn kind_of(_: &Env, window: This, row: i32, column: i32) -> i32 {
    match window.get(row, column) {
        None | Some(Value::Null) => kind::NULL,
        Some(Value::Int(_)) => kind::INTEGER,
        Some(Value::Real(_)) => kind::FLOAT,
        Some(Value::Text(_)) => kind::STRING,
        Some(Value::Blob(_)) => kind::BLOB,
    }
}

pub(super) fn new_bytes(env: &Env, bytes: &[u8]) -> Result<Ref, Thrown> {
    let array = env.new_array::<i8>(bytes.len())?;
    env.elements::<i8>(array)?.write(0, bytemuck::cast_slice(bytes));
    Ok(array)
}

fn blob(env: &Env, window: This, row: i32, column: i32) -> Result<Ref, Thrown> {
    match value(env, &window, row, column)? {
        Value::Blob(b) => new_bytes(env, b.bytes()),
        // The zero at the end of a text is a part of its bytes.
        Value::Text(t) => new_bytes(env, &[t.bytes(), &[0]].concat()),
        Value::Null => Ok(Ref::NULL),
        Value::Int(_) => Err(throw_text(env, "INTEGER data in nativeGetBlob ")),
        Value::Real(_) => Err(throw_text(env, "FLOAT data in nativeGetBlob ")),
    }
}

/// The text of a value, or None for `NULL`.
fn text_of(env: &Env, window: &This, row: i32, column: i32) -> Result<Option<String>, Thrown> {
    Ok(match value(env, window, row, column)? {
        Value::Text(t) => Some(t.text().into_owned()),
        Value::Int(i) => Some(i.to_string()),
        Value::Real(r) => Some(short_text(r)),
        Value::Null => None,
        Value::Blob(_) => return Err(throw_text(env, "Unable to convert BLOB to string")),
    })
}

fn string(env: &Env, window: This, row: i32, column: i32) -> Result<Option<String>, Thrown> {
    text_of(env, &window, row, column)
}

/// Writes a text into the array of a `CharArrayBuffer`, which gets a larger one if necessary.
fn copy_string(env: &Env, window: This, row: i32, column: i32, buffer: Ref) -> Result<(), Thrown> {
    let units: Vec<u16> = text_of(env, &window, row, column)?.unwrap_or_default().encode_utf16().collect();
    let mut data = env.field::<Ref>(buffer, "data")?;
    if data.is_null() || env.array_len(data) < units.len() {
        data = env.new_array::<u16>(units.len().max(64))?;
        env.set_field(buffer, "data", data)?;
    }
    env.elements::<u16>(data)?.write(0, &units);
    env.set_field(buffer, "sizeCopied", units.len() as i32)
}

/// A whole number at the start of a text, as C reads it: also with `0x`, and with 0 for octal digits.
fn number_of(text: &str) -> i64 {
    let text = text.trim_start();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let hex = digits.strip_prefix("0x").or(digits.strip_prefix("0X"));
    let (digits, base) = match hex.filter(|h| h.starts_with(|c: char| c.is_ascii_hexdigit())) {
        Some(hex) => (hex, 16),
        None if digits.starts_with('0') => (digits, 8),
        None => (digits, 10),
    };
    let mut out: i128 = 0;
    for digit in digits.chars().map_while(|c| c.to_digit(base)) {
        out = (out * i128::from(base) + i128::from(digit)).min(i128::from(i64::MAX) + 1);
    }
    let out = if negative { -out } else { out };
    out.clamp(i64::MIN.into(), i64::MAX.into()) as i64
}

fn long(env: &Env, window: This, row: i32, column: i32) -> Result<i64, Thrown> {
    Ok(match value(env, &window, row, column)? {
        Value::Int(i) => i,
        Value::Real(r) => r as i64,
        Value::Text(t) => number_of(&t.text()),
        Value::Null => 0,
        Value::Blob(_) => return Err(throw_text(env, "Unable to convert BLOB to long")),
    })
}

fn double(env: &Env, window: This, row: i32, column: i32) -> Result<f64, Thrown> {
    match value(env, &window, row, column)? {
        Value::Blob(_) => Err(throw_text(env, "Unable to convert BLOB to double")),
        other => Ok(other.to_real()),
    }
}

pub(super) fn bytes_of(env: &Env, array: Ref) -> Result<Vec<u8>, Thrown> {
    let values = env.elements::<i8>(array)?.to_vec();
    Ok(values.into_iter().map(|b| b as u8).collect())
}

fn put_blob(env: &Env, window: This, array: Ref, row: i32, column: i32) -> Result<bool, Thrown> {
    Ok(window.put(row, column, Value::Blob(bytes_of(env, array)?.into())))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nativeCreate", "(Ljava/lang/String;I)J", create)
        .method("nativeCreateFromParcel", "(Landroid/os/Parcel;)J", of_parcel)
        .method("nativeDispose", "(J)V", |_: &Env, w: Option<This>| w.into_iter().for_each(Peer::free))
        .method("nativeWriteToParcel", "(JLandroid/os/Parcel;)V", write_to_parcel)
        .method("nativeGetName", "(J)Ljava/lang/String;", |_: &Env, w: This| w.name.clone())
        .method("nativeGetBlob", "(JII)[B", blob)
        .method("nativeGetString", "(JII)Ljava/lang/String;", string)
        .method("nativeCopyStringToBuffer", "(JIILandroid/database/CharArrayBuffer;)V", copy_string)
        .method("nativePutBlob", "(J[BII)Z", put_blob)
        .method(
            "nativePutString",
            "(JLjava/lang/String;II)Z",
            |_: &Env, w: This, s: String, r: i32, c: i32| w.put(r, c, s.into()),
        )
        .method("nativeClear", "(J)V", |_: &Env, w: This| w.clear())
        .method("nativeGetNumRows", "(J)I", |_: &Env, w: This| w.rows.lock().rows.len() as i32)
        .method("nativeSetNumColumns", "(JI)Z", |_: &Env, w: This, count: i32| {
            usize::try_from(count).is_ok_and(|c| w.set_columns(c))
        })
        .method("nativeAllocRow", "(J)Z", |_: &Env, w: This| w.add_row())
        .method("nativeFreeLastRow", "(J)V", |_: &Env, w: This| {
            let mut own = w.rows.lock();
            if own.rows.pop().is_some() {
                own.used -= own.columns * SLOT;
            }
        })
        .method("nativeGetType", "(JII)I", kind_of)
        .method("nativeGetLong", "(JII)J", long)
        .method("nativeGetDouble", "(JII)D", double)
        .method("nativePutLong", "(JJII)Z", |_: &Env, w: This, v: i64, r: i32, c: i32| w.put(r, c, v.into()))
        .method("nativePutDouble", "(JDII)Z", |_: &Env, w: This, v: f64, r: i32, c: i32| {
            w.put(r, c, v.into())
        })
        .method("nativePutNull", "(JII)Z", |_: &Env, w: This, r: i32, c: i32| w.put(r, c, Value::Null));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_have_a_limit_and_come_back_from_bytes() {
        let window = Window { name: "a".into(), size: 200, rows: Mutex::default() };
        assert!(window.set_columns(2) && !window.set_columns(3));
        assert!(
            window.push(&["text".into(), Value::Int(7)]) && window.push(&[Value::Null, Value::Real(0.5)])
        );
        assert!(!window.push(&["x".repeat(200).into(), Value::Null]));
        let copy = Window::of_bytes("a".into(), &window.to_bytes()).unwrap();
        assert_eq!(copy.rows.lock().rows, window.rows.lock().rows);
        assert_eq!(copy.get(1, 1), Some(Value::Real(0.5)));
        assert_eq!((copy.get(2, 0), copy.get(0, 2), copy.get(-1, 0)), (None, None, None));
        assert!(Window::of_bytes("a".into(), &window.to_bytes()[..40]).is_none());
    }

    #[test]
    fn numbers_are_read_as_in_c() {
        let all = ["12abc", " -7", "0x1F", "010", "", "99999999999999999999", "-0x10", "0x"];
        assert_eq!(all.map(number_of), [12, -7, 31, 8, 0, i64::MAX, -16, 0]);
    }
}
