//! `com.android.icu.charset.NativeConverter`.

use std::sync::Mutex;

use super::convert::{Kind, State, Step};
use super::icu;
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

/// Error numbers of ICU that the Java code knows.
const UNMAPPABLE: i32 = 10;
const TRUNCATED: i32 = 11;
const MALFORMED: i32 = 12;
const NO_ROOM: i32 = 15;

/// What to do with a character that does not fit: report, leave out, or replace.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Report,
    Ignore,
    Replace,
}

impl From<i32> for Action {
    fn from(v: i32) -> Action {
        match v {
            1 => Action::Ignore,
            2 => Action::Replace,
            _ => Action::Report,
        }
    }
}

struct Converter {
    kind: Kind,
    inner: Mutex<Inner>,
}

struct Inner {
    decode: State,
    encode: State,
    /// The state at the end of a text whose last bytes had no room. The Java code resets the converter then, makes more room
    /// and asks for the end once more.
    owed: Option<State>,
    /// The same for the other direction.
    owed_text: Option<State>,
    /// For malformed and unmappable input.
    on_decode: [Action; 2],
    on_encode: [Action; 2],
    replacement: Vec<u16>,
    substitute: Vec<u8>,
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("com/android/icu/charset/NativeConverter")
        .method("openConverter", "(Ljava/lang/String;)J", |env: &Env, name: String| {
            let icu = icu(env)?;
            let unsupported = || env.throw("java/nio/charset/UnsupportedCharsetException", &name);
            let converter = icu.aliases.converter(&name).ok_or_else(unsupported)?;
            // The table can be in a file that is not here yet.
            let kind = env.blocking(|| Kind::open(icu.package, converter)).map_err(|table| {
                note_missing(env, &table);
                unsupported()
            })?;
            let inner = Inner {
                decode: State::new(),
                encode: State::new(),
                owed: None,
                owed_text: None,
                on_decode: [Action::Replace; 2],
                on_encode: [Action::Replace; 2],
                replacement: vec![0xfffd],
                substitute: kind.substitute(),
            };
            Ok(Peer::new(env, Converter { kind, inner: Mutex::new(inner) }))
        })
        .method("closeConverter", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("getNativeFinalizer", "()J", |env: &Env| Peer::<Converter>::finalizer(env))
        .method("charsetForName", "(Ljava/lang/String;)Ljava/nio/charset/Charset;", for_name)
        .method("contains", "(Ljava/lang/String;Ljava/lang/String;)Z", |env: &Env, a: String, b: String| {
            let names = &icu(env)?.aliases;
            let (a, b) = (names.converter(&a), names.converter(&b));
            let all = a.is_some_and(|a| a.starts_with("UTF-"));
            Ok::<_, Thrown>(a.is_some() && b.is_some() && (all || a == b || b == Some("US-ASCII")))
        })
        .method("getAvailableCharsetNames", "()[Ljava/lang/String;", |env: &Env| {
            let icu = icu(env)?;
            let usable = icu.aliases.converters().filter(|c| Kind::is_there(icu.package, c));
            let names = usable.filter_map(|c| Some(icu.aliases.java_names(c)?.0));
            // A few names in the tables lead to a converter that is not in the package.
            let opens =
                |name: &String| icu.aliases.converter(name).is_some_and(|c| Kind::is_there(icu.package, c));
            let names: Vec<String> = names.filter(opens).collect();
            env.new_string_array(&names)
        })
        .method("getAveBytesPerChar", "(J)F", |_: &Env, c: Peer<Converter>| {
            let (min, max) = c.kind.sizes();
            f32::from(min + max) / 2.0
        })
        .method("getAveCharsPerByte", "(J)F", |_: &Env, c: Peer<Converter>| 1.0 / f32::from(c.kind.sizes().1))
        .method("getMaxBytesPerChar", "(J)I", |_: &Env, c: Peer<Converter>| i32::from(c.kind.sizes().1))
        .method("getSubstitutionBytes", "(J)[B", |env: &Env, c: Peer<Converter>| {
            env.new_array_from(bytemuck::cast_slice::<u8, i8>(&c.lock().substitute))
        })
        .method("resetByteToChar", "(J)V", |_: &Env, c: Peer<Converter>| c.lock().decode = State::new())
        .method("resetCharToByte", "(J)V", |_: &Env, c: Peer<Converter>| c.lock().encode = State::new())
        .method(
            "setCallbackDecode",
            "(JIILjava/lang/String;)V",
            |env: &Env, c: Peer<Converter>, malformed: i32, unmappable: i32, text: Ref| {
                let units = if text.is_null() { Vec::new() } else { env.text(text).units().collect() };
                let mut c = c.lock();
                (c.on_decode, c.replacement) = ([malformed.into(), unmappable.into()], units);
            },
        )
        .method(
            "setCallbackEncode",
            "(JII[B)V",
            |env: &Env, c: Peer<Converter>, malformed: i32, unmappable: i32, bytes: Ref| {
                let bytes = env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect();
                let mut c = c.lock();
                (c.on_encode, c.substitute) = ([malformed.into(), unmappable.into()], bytes);
                Ok::<_, Thrown>(())
            },
        )
        .method("decode", "(J[BI[CI[IZ)I", decode)
        .method("encode", "(J[CI[BI[IZ)I", encode);
}

impl Converter {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Names the file that a character set needs. Those without a table are not on a phone either.
fn note_missing(env: &Env, converter: &str) {
    if let Some(table) = Kind::table_of(converter) {
        env.vm().note_missing(&format!("table of a character set, icu/tables/{table}.cnv"));
    }
}

fn for_name(env: &Env, name: String) -> Result<Ref, Thrown> {
    let icu = icu(env)?;
    // Java says which names are allowed at all, and throws for the others before this.
    let Some(converter) = icu.aliases.converter(&name) else { return Ok(Ref::NULL) };
    if !Kind::is_there(icu.package, converter) {
        note_missing(env, converter);
        return Ok(Ref::NULL);
    }
    let Some((shown, others)) = icu.aliases.java_names(converter) else { return Ok(Ref::NULL) };
    let args = (env.new_string(&shown)?, env.new_string(converter)?, env.new_string_array(&others)?);
    env.new_object(
        "com/android/icu/charset/CharsetICU",
        "(Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;)V",
        args,
    )
}

/// `data` has the used input, the written output and the length of a wrong sequence. The first two come in as places
/// in the arrays and go out as counts.
fn places(env: &Env, data: Ref) -> Result<(usize, usize), Thrown> {
    let d = env.array_range::<i32>(data, 0, 3)?;
    Ok((d.get(0) as usize, d.get(1) as usize))
}

/// Characters that go from one array to the other at once.
const PIECE: usize = 64;

fn decode(
    env: &Env,
    c: Peer<Converter>,
    source: Ref,
    source_end: i32,
    target: Ref,
    target_end: i32,
    data: Ref,
    flush: bool,
) -> Result<i32, Thrown> {
    let (from, to) = places(env, data)?;
    let input = env.array_range::<i8>(source, from as i32, source_end - from as i32)?;
    let output = env.array_range::<u16>(target, to as i32, target_end - to as i32)?;
    let mut guard = c.lock();
    let inner = &mut *guard;
    if let Some(owed) = inner.owed_text.take().filter(|_| flush && input.is_empty()) {
        inner.decode = owed;
    }
    let kept = inner.decode.bytes.len();
    let mut bytes = std::mem::take(&mut inner.decode.bytes);
    bytes.resize(kept + input.len(), 0);
    input.read(0, bytemuck::cast_slice_mut(&mut bytes[kept..]));
    let (mut at, mut out, mut wrong) = (0, 0, 0);
    let mut code = 0;
    let waiting = std::mem::take(&mut inner.decode.units);
    let put = |units: &[u16], out: &mut usize| {
        let fits = units.len() <= output.len() - *out;
        if fits {
            output.write(*out, units);
            *out += units.len();
        }
        fits
    };
    if !put(&waiting, &mut out) {
        let room = output.len();
        put(&waiting[..room], &mut out);
        inner.decode.units = waiting[room..].to_vec();
        code = NO_ROOM;
    }
    let is_plain = c.kind.keeps_ascii();
    while code == 0 && at < bytes.len() {
        if is_plain {
            // Most text is ASCII, and goes in one step up to the next other character.
            let run = &bytes[at..bytes.len().min(at + output.len() - out)];
            let run = &run[..run.iter().position(|b| !b.is_ascii()).unwrap_or(run.len())];
            for piece in run.chunks(PIECE) {
                let mut units = [0; PIECE];
                units.iter_mut().zip(piece).for_each(|(u, b)| *u = u16::from(*b));
                output.write(out, &units[..piece.len()]);
                out += piece.len();
            }
            at += run.len();
            if at == bytes.len() {
                break;
            }
        }
        let before = inner.decode.clone();
        let step = c.kind.decode(&bytes[at..], &mut inner.decode);
        let (units, used): (&[u16], u8) = match &step {
            Step::Units(u, n, used) => (&u[..usize::from(*n)], *used),
            Step::Long(v, used) => match &c.kind {
                Kind::Table(t) => (t.long_text(*v), *used),
                _ => (&[], *used),
            },
            Step::Nothing(used) => (&[], *used),
            Step::More if !flush => {
                inner.decode = before;
                break;
            }
            Step::More | Step::Malformed(_) | Step::Unmappable(_) => {
                let (used, action, number) = match step {
                    Step::More => ((bytes.len() - at) as u8, inner.on_decode[0], TRUNCATED),
                    Step::Malformed(n) => (n, inner.on_decode[0], MALFORMED),
                    Step::Unmappable(n) => (n, inner.on_decode[1], UNMAPPABLE),
                    _ => unreachable!("the other steps are above"),
                };
                match action {
                    Action::Report => {
                        (code, wrong) = (number, i32::from(used));
                        at += usize::from(used);
                        break;
                    }
                    Action::Ignore => (&[], used),
                    Action::Replace => (&inner.replacement, used),
                }
            }
        };
        if !put(units, &mut out) {
            inner.decode = before;
            code = NO_ROOM;
            break;
        }
        at += usize::from(used);
    }
    if code == 0 {
        // The start of a character waits here for its rest, and counts as used.
        inner.decode.bytes = bytes.split_off(at);
        at += inner.decode.bytes.len();
    }
    // Bytes from an earlier call were counted then.
    let used = at.saturating_sub(kept);
    if at < kept {
        inner.decode.bytes = bytes[at..kept].to_vec();
    }
    if flush && code == NO_ROOM {
        inner.owed_text = Some(inner.decode.clone());
    }
    env.elements::<i32>(data)?.write(0, &[used as i32, out as i32, wrong]);
    Ok(code)
}

fn encode(
    env: &Env,
    c: Peer<Converter>,
    source: Ref,
    source_end: i32,
    target: Ref,
    target_end: i32,
    data: Ref,
    flush: bool,
) -> Result<i32, Thrown> {
    let (from, to) = places(env, data)?;
    let input = env.array_range::<u16>(source, from as i32, source_end - from as i32)?;
    let output = env.array_range::<i8>(target, to as i32, target_end - to as i32)?;
    let mut guard = c.lock();
    let inner = &mut *guard;
    if let Some(owed) = inner.owed.take().filter(|_| flush && input.is_empty()) {
        inner.encode = owed;
    }
    let kept = usize::from(inner.encode.high.is_some());
    let mut units: Vec<u16> = inner.encode.high.take().into_iter().collect();
    units.resize(kept + input.len(), 0);
    input.read(0, &mut units[kept..]);
    let (mut at, mut out, mut wrong, mut code) = (0, 0, 0, 0);
    let mut made = Vec::new();
    let is_plain = c.kind.keeps_ascii();
    while at < units.len() {
        if is_plain {
            let run = &units[at..units.len().min(at + output.len() - out)];
            let run = &run[..run.iter().position(|u| *u >= 0x80).unwrap_or(run.len())];
            for piece in run.chunks(PIECE) {
                let mut bytes = [0; PIECE];
                bytes.iter_mut().zip(piece).for_each(|(b, u)| *b = *u as i8);
                output.write(out, &bytes[..piece.len()]);
                out += piece.len();
            }
            at += run.len();
            if at == units.len() {
                break;
            }
        }
        let unit = units[at];
        let (step, used) = match unit {
            0xd800..0xdc00 => match units.get(at + 1) {
                Some(low @ 0xdc00..0xe000) => {
                    let c = 0x1_0000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(*low) - 0xdc00);
                    (char::from_u32(c), 2)
                }
                None if !flush => {
                    inner.encode.high = Some(unit);
                    at += 1;
                    break;
                }
                _ => (None, 1),
            },
            0xdc00..0xe000 => (None, 1),
            u => (char::from_u32(u.into()), 1),
        };
        made.clear();
        let before = inner.encode.clone();
        let fits = step.is_some_and(|ch| c.kind.encode(ch, &mut inner.encode, &mut made));
        if !fits {
            let malformed = step.is_none();
            // Half of a character at the end of the text. The Java code tells it from one in the middle.
            let is_cut = malformed && flush && at + 1 == units.len() && matches!(unit, 0xd800..0xdc00);
            match inner.on_encode[usize::from(!malformed)] {
                Action::Report => {
                    let why = if is_cut {
                        TRUNCATED
                    } else if malformed {
                        MALFORMED
                    } else {
                        UNMAPPABLE
                    };
                    (code, wrong) = (why, used as i32);
                    at += used;
                    break;
                }
                Action::Ignore => {}
                Action::Replace => {
                    c.kind.finish(&mut inner.encode, &mut made);
                    made.extend_from_slice(&inner.substitute);
                }
            }
        }
        if made.len() > output.len() - out {
            inner.encode = before;
            code = NO_ROOM;
            break;
        }
        output.write(out, bytemuck::cast_slice(&made));
        out += made.len();
        at += used;
    }
    if at < kept {
        inner.encode.high = units.first().copied();
    }
    if flush && code == 0 {
        made.clear();
        let before = inner.encode.clone();
        c.kind.finish(&mut inner.encode, &mut made);
        if made.len() > output.len() - out {
            inner.encode = before.clone();
            inner.owed = Some(before);
            code = NO_ROOM;
        } else {
            output.write(out, bytemuck::cast_slice(&made));
            out += made.len();
        }
    }
    // The used input is a count, and the written output a place in the array.
    env.elements::<i32>(data)?.write(0, &[at.saturating_sub(kept) as i32, (to + out) as i32, wrong]);
    Ok(code)
}
