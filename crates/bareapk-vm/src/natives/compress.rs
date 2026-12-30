//! `java.util.zip`: checksums, `Inflater` and `Deflater`.

use std::sync::Mutex;

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use zlib_rs::{DeflateConfig, DeflateError, DeflateFlush, Status, Strategy};

use super::nio::bytes;
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    checksums(reg);
    reg.class("java/util/zip/Inflater")
        .method("init", "(Z)J", |env: &Env, raw: bool| Peer::new(env, Mutex::new(Inflate::new(raw))))
        .method("end", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("reset", "(J)V", |_: &Env, z: Peer<Mutex<Inflate>>| {
            let mut z = lock(&z);
            *z = Inflate::new(z.raw);
        })
        .method("getAdler", "(J)I", |_: &Env, z: Peer<Mutex<Inflate>>| {
            let z = lock(&z);
            z.wanted_dictionary.unwrap_or(z.adler) as i32
        })
        .method("setDictionary", "(J[BII)V", |env: &Env, z: Peer<Mutex<Inflate>>, b: Ref, at: i32, n: i32| {
            let data = copy(env, b, at, n)?;
            if lock(&z).set_dictionary(&data) { Ok(()) } else { Err(env.throw_argument("wrong dictionary")) }
        })
        .method("inflateBytes", "(J[BII)I", inflate);
    reg.class("java/util/zip/Deflater")
        .method("init", "(IIZ)J", |env: &Env, level: i32, strategy: i32, raw: bool| {
            if !(-1..=9).contains(&level) || !(0..=4).contains(&strategy) {
                let error = env.new_object("java/lang/IllegalArgumentException", "()V", ());
                return Err(error.map_or_else(|t| t, |e| env.throw_object(e)));
            }
            Ok(Peer::new(env, Mutex::new(Deflate::new(level, strategy, raw))))
        })
        .method("end", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("reset", "(J)V", |_: &Env, z: Peer<Mutex<Deflate>>| {
            let mut z = lock(&z);
            *z = Deflate::new(z.level, z.strategy, z.raw);
        })
        .method("getAdler", "(J)I", |_: &Env, z: Peer<Mutex<Deflate>>| lock(&z).adler as i32)
        .method("setDictionary", "(J[BII)V", |env: &Env, z: Peer<Mutex<Deflate>>, b: Ref, at: i32, n: i32| {
            let data = copy(env, b, at, n)?;
            // The text is that of zlib for a stream that has begun.
            lock(&z).set_dictionary(&data).map_err(|_| env.throw_argument("stream error"))
        })
        .method("deflateBytes", "(J[BIII)I", deflate);
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn copy(env: &Env, array: Ref, at: i32, n: i32) -> Result<Vec<u8>, Thrown> {
    let mut out = vec![0u8; n.max(0) as usize];
    env.array_range::<i8>(array, at, n)?.read(0, bytemuck::cast_slice_mut(&mut out));
    Ok(out)
}

fn adler32(start: u32, data: &[u8]) -> u32 {
    let (mut a, mut b) = (start & 0xffff, start >> 16);
    for part in data.chunks(5552) {
        for byte in part {
            a += u32::from(*byte);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

fn crc32(start: u32, data: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new_with_initial(start);
    h.update(data);
    h.finalize()
}

fn checksums(reg: &mut Registry) {
    type Sum = fn(u32, &[u8]) -> u32;
    let all: [(&str, Sum, [&'static str; 3]); 2] = [
        ("java/util/zip/CRC32", crc32, ["update", "updateBytes0", "updateByteBuffer0"]),
        ("java/util/zip/Adler32", adler32, ["update", "updateBytes", "updateByteBuffer"]),
    ];
    for (class, sum, [one, array, buffer]) in all {
        reg.class(class)
            .method(one, "(II)I", move |_: &Env, start: i32, b: i32| sum(start as u32, &[b as u8]) as i32)
            .method(array, "(I[BII)I", move |env: &Env, start: i32, b: Ref, at: i32, n: i32| {
                let part = env.array_range::<i8>(b, at, n)?;
                // SAFETY: the sum of bytes that another thread changes meanwhile is any number, as on a phone.
                let data = unsafe { part.as_slice() };
                Ok::<_, Thrown>(sum(start as u32, bytemuck::cast_slice(data)) as i32)
            })
            .method(buffer, "(IJII)I", move |_: &Env, start: i32, address: i64, at: i32, n: i32| {
                // SAFETY: a direct buffer has this memory.
                sum(start as u32, unsafe { bytes(address + i64::from(at), n as usize) }) as i32
            });
    }
}

const WINDOW: usize = 32 << 10;

/// A stream that is being unpacked. The header and the end are read here, because dictionaries need that.
struct Inflate {
    raw: bool,
    core: Box<DecompressorOxide>,
    /// The last bytes of the output, where the format looks for repeats.
    window: Box<[u8; WINDOW]>,
    at: usize,
    /// Bytes in the window that the caller has not taken yet: where they start and how many.
    ready: (usize, usize),
    phase: Phase,
    head: Vec<u8>,
    adler: u32,
    wanted_dictionary: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Header,
    /// The caller must give a dictionary.
    Dictionary,
    Data,
    /// The checksum at the end.
    Trailer,
    Done,
}

impl Inflate {
    fn new(raw: bool) -> Inflate {
        Inflate {
            raw,
            core: Box::default(),
            window: Box::new([0; WINDOW]),
            at: 0,
            ready: (0, 0),
            phase: if raw { Phase::Data } else { Phase::Header },
            head: Vec::new(),
            adler: 1,
            wanted_dictionary: None,
        }
    }

    fn set_dictionary(&mut self, data: &[u8]) -> bool {
        if !self.raw {
            if self.phase != Phase::Dictionary || self.wanted_dictionary != Some(adler32(1, data)) {
                return false;
            }
            self.phase = Phase::Data;
            self.wanted_dictionary = None;
        }
        let tail = &data[data.len().saturating_sub(WINDOW)..];
        self.window[..tail.len()].copy_from_slice(tail);
        self.at = tail.len() % WINDOW;
        true
    }

    /// Unpacks until the input or the room for the output is used up. Returns how much of both was used.
    fn run(&mut self, input: &[u8], out: &mut [u8]) -> Result<(usize, usize), &'static str> {
        let (mut used, mut made) = (0, 0);
        loop {
            if self.ready.1 > 0 {
                let n = self.ready.1.min(out.len() - made);
                for i in 0..n {
                    out[made + i] = self.window[(self.ready.0 + i) % WINDOW];
                }
                self.ready = ((self.ready.0 + n) % WINDOW, self.ready.1 - n);
                if !self.raw {
                    self.adler = adler32(self.adler, &out[made..made + n]);
                }
                made += n;
                if self.ready.1 > 0 {
                    return Ok((used, made));
                }
            }
            match self.phase {
                Phase::Done | Phase::Dictionary => return Ok((used, made)),
                Phase::Header | Phase::Trailer => {
                    let Some(b) = input.get(used).copied() else { return Ok((used, made)) };
                    used += 1;
                    self.head.push(b);
                    self.frame()?;
                }
                Phase::Data => {
                    if used == input.len() || made == out.len() {
                        // One more look can find the end of a stream that has no more output.
                        if made == out.len() && !out.is_empty() && used < input.len() {
                            return Ok((used, made));
                        }
                        if used == input.len() {
                            return Ok((used, made));
                        }
                    }
                    let flags = inflate_flags::TINFL_FLAG_HAS_MORE_INPUT;
                    let start = self.at;
                    let (status, n, bytes) =
                        decompress(&mut self.core, &input[used..], &mut self.window[..], start, flags);
                    used += n;
                    self.ready = (start, bytes);
                    self.at = (start + bytes) % WINDOW;
                    match status {
                        TINFLStatus::Done => {
                            self.phase = if self.raw { Phase::Done } else { Phase::Trailer };
                            self.head.clear();
                        }
                        TINFLStatus::HasMoreOutput | TINFLStatus::NeedsMoreInput => {}
                        _ => return Err("invalid stored block lengths"),
                    }
                    if n == 0 && bytes == 0 && status == TINFLStatus::NeedsMoreInput {
                        return Ok((used, made));
                    }
                }
            }
        }
    }

    /// Looks at the bytes before and after the data.
    fn frame(&mut self) -> Result<(), &'static str> {
        let h = &self.head;
        if self.phase == Phase::Trailer {
            if let Some(sum) = h.first_chunk::<4>() {
                if u32::from_be_bytes(*sum) != self.adler {
                    return Err("incorrect data check");
                }
                self.phase = Phase::Done;
            }
            return Ok(());
        }
        let [first, second, rest @ ..] = &h[..] else { return Ok(()) };
        if (u32::from(*first) << 8 | u32::from(*second)) % 31 != 0 {
            return Err("incorrect header check");
        }
        if first & 0xf != 8 {
            return Err("unknown compression method");
        }
        if first >> 4 > 7 {
            return Err("invalid window size");
        }
        if second & 0x20 == 0 {
            self.phase = Phase::Data;
        } else if let Some(id) = rest.first_chunk::<4>() {
            self.wanted_dictionary = Some(u32::from_be_bytes(*id));
            self.phase = Phase::Dictionary;
        }
        Ok(())
    }
}

/// The input that waits in the fields of the Java object.
fn pending(env: &Env, this: Ref) -> Result<(Vec<u8>, i32), Thrown> {
    let (buffer, at, len) =
        (env.field::<Ref>(this, "buf")?, env.field::<i32>(this, "off")?, env.field::<i32>(this, "len")?);
    if buffer.is_null() {
        return Err(env.throw_null("no input"));
    }
    Ok((copy(env, buffer, at, len)?, at))
}

fn inflate(env: &Env, this: Ref, z: Peer<Mutex<Inflate>>, to: Ref, at: i32, n: i32) -> Result<i32, Thrown> {
    let (input, start) = pending(env, this)?;
    let mut out = vec![0; n.max(0) as usize];
    let mut z = lock(&z);
    let done = z.run(&input, &mut out);
    let (used, made) = done.map_err(|text| env.throw("java/util/zip/DataFormatException", text))?;
    env.array_range::<i8>(to, at, n)?.write(0, bytemuck::cast_slice(&out[..made]));
    env.set_field(this, "off", start + used as i32)?;
    env.set_field(this, "len", (input.len() - used) as i32)?;
    if z.phase == Phase::Done && z.ready.1 == 0 {
        env.set_field(this, "finished", true)?;
    }
    if z.phase == Phase::Dictionary {
        env.set_field(this, "needDict", true)?;
    }
    Ok(made as i32)
}

struct Deflate {
    level: i32,
    strategy: i32,
    raw: bool,
    core: zlib_rs::Deflate,
    dictionary: Vec<u8>,
    /// The checksum of the text so far, which a raw stream does not have.
    adler: u32,
    is_done: bool,
}

impl Deflate {
    fn new(level: i32, strategy: i32, raw: bool) -> Deflate {
        let config = DeflateConfig {
            // Java has -1 for the default too.
            level: level.clamp(-1, 9),
            strategy: Strategy::try_from(strategy).unwrap_or_default(),
            window_bits: if raw { -15 } else { 15 },
            ..DeflateConfig::default()
        };
        let core = zlib_rs::Deflate::new_with_config(config);
        Deflate { level, strategy, raw, core, dictionary: Vec::new(), adler: 1, is_done: false }
    }

    fn set_dictionary(&mut self, data: &[u8]) -> Result<(), DeflateError> {
        let sum = self.core.set_dictionary(data)?;
        self.dictionary = data.to_vec();
        self.adler = if self.raw { 1 } else { sum };
        Ok(())
    }

    /// Packs until the input or the room for the output is used up. Returns how much of both was used.
    fn run(
        &mut self,
        input: &[u8],
        out: &mut [u8],
        how: DeflateFlush,
    ) -> Result<(usize, usize), DeflateError> {
        if self.is_done {
            return Ok((0, 0));
        }
        let before = (self.core.total_in(), self.core.total_out());
        self.is_done = self.core.compress(input, out, how)? == Status::StreamEnd;
        let used = (self.core.total_in() - before.0) as usize;
        if !self.raw && used > 0 {
            // With the first byte, the checksum of the dictionary gives way to that of the text.
            let start = if before.0 == 0 { 1 } else { self.adler };
            self.adler = adler32(start, &input[..used]);
        }
        Ok((used, (self.core.total_out() - before.1) as usize))
    }

    /// Takes other settings, after everything so far is packed with the old ones. False if the output has no room for that.
    fn change(
        &mut self,
        level: i32,
        strategy: i32,
        input: &[u8],
        out: &mut [u8],
    ) -> Result<Change, DeflateError> {
        if (self.core.total_in(), self.core.total_out()) == (0, 0) {
            let dictionary = std::mem::take(&mut self.dictionary);
            *self = Deflate::new(level, strategy, self.raw);
            if !dictionary.is_empty() {
                self.set_dictionary(&dictionary)?;
            }
            return Ok(Change { used: 0, made: 0, is_done: true });
        }
        let (used, made) = self.run(input, out, DeflateFlush::PartialFlush)?;
        let is_done = used == input.len() && made < out.len();
        if is_done {
            self.core.set_level(level.clamp(-1, 9))?;
            // The strategy of a stream that has begun stays, which changes only the size of the result.
            (self.level, self.strategy) = (level, strategy);
        }
        Ok(Change { used, made, is_done })
    }
}

struct Change {
    used: usize,
    made: usize,
    is_done: bool,
}

fn deflate(
    env: &Env,
    this: Ref,
    z: Peer<Mutex<Deflate>>,
    to: Ref,
    at: i32,
    n: i32,
    flush: i32,
) -> Result<i32, Thrown> {
    let (input, start) = pending(env, this)?;
    let mut z = lock(&z);
    let mut out = vec![0; n.max(0) as usize];
    let failed = |e: DeflateError| env.throw("java/lang/InternalError", e.as_str());
    let (used, made) = if env.field::<bool>(this, "setParams")? {
        let (level, strategy) = (env.field(this, "level")?, env.field(this, "strategy")?);
        let change = z.change(level, strategy, &input, &mut out).map_err(failed)?;
        env.set_field(this, "setParams", !change.is_done)?;
        (change.used, change.made)
    } else {
        let how = match flush {
            _ if env.field::<bool>(this, "finish")? => DeflateFlush::Finish,
            2 => DeflateFlush::SyncFlush,
            3 => DeflateFlush::FullFlush,
            _ => DeflateFlush::NoFlush,
        };
        z.run(&input, &mut out, how).map_err(failed)?
    };
    env.array_range::<i8>(to, at, n)?.write(0, bytemuck::cast_slice(&out[..made]));
    env.set_field(this, "off", start + used as i32)?;
    env.set_field(this, "len", (input.len() - used) as i32)?;
    if z.is_done {
        env.set_field(this, "finished", true)?;
    }
    Ok(made as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(z: &mut Inflate, packed: &[u8], step: usize, room: usize) -> Vec<u8> {
        let (mut at, mut all) = (0, Vec::new());
        let mut out = vec![0; room];
        for _ in 0..1_000_000 {
            let end = (at + step).min(packed.len());
            let (used, made) = z.run(&packed[at..end], &mut out).unwrap();
            at += used;
            all.extend(&out[..made]);
            if z.phase == Phase::Done && z.ready.1 == 0 {
                return all;
            }
        }
        panic!("the end was not reached");
    }

    #[test]
    fn the_smallest_inputs() {
        for raw in [true, false] {
            for text in [&b""[..], b"a", b"one"] {
                let mut z = Deflate::new(-1, 0, raw);
                let mut out = [0; 512];
                let (used, made) = z.run(text, &mut out, DeflateFlush::Finish).unwrap();
                assert!(z.is_done && used == text.len());
                assert_eq!(unpack(&mut Inflate::new(raw), &out[..made], 100, 100), text);
            }
        }
    }

    #[test]
    fn the_head_comes_with_the_first_byte() {
        let (mut z, mut out) = (Deflate::new(-1, 0, false), [0; 100]);
        assert_eq!(z.run(b"a", &mut out, DeflateFlush::NoFlush).unwrap(), (1, 2));
        assert_eq!((&out[..2], z.adler), (&[0x78, 0x9c][..], 0x0062_0062));
    }

    #[test]
    fn a_dictionary_is_named_by_its_sum() {
        let words = b"the words that a text has";
        let (mut z, mut out) = (Deflate::new(9, 0, false), [0; 200]);
        z.set_dictionary(words).unwrap();
        assert_eq!(z.adler, adler32(1, words));
        // Other settings before the first byte change nothing about it.
        assert!(z.change(5, 0, b"", &mut out).unwrap().is_done);
        let (_, made) = z.run(b"a text has the words", &mut out, DeflateFlush::Finish).unwrap();
        let mut back = Inflate::new(false);
        let mut text = [0; 100];
        let (used, _) = back.run(&out[..made], &mut text).unwrap();
        assert_eq!(back.wanted_dictionary, Some(adler32(1, words)));
        assert!(back.set_dictionary(words));
        let (_, n) = back.run(&out[used..made], &mut text).unwrap();
        assert_eq!(&text[..n], b"a text has the words");
    }

    #[test]
    fn a_stream_can_change_its_level() {
        let text: Vec<u8> = (0..60_000u32).map(|i| (i / 7 % 200) as u8).collect();
        let (mut z, mut all) = (Deflate::new(1, 0, false), Vec::new());
        let mut out = vec![0; 1000];
        let mut at = 0;
        while !z.is_done {
            let part = &text[at..(at + 20_000).min(text.len())];
            let (used, made) = if z.level == 1 && at > 0 {
                let change = z.change(9, 0, part, &mut out).unwrap();
                (change.used, change.made)
            } else {
                let how = if part.len() < 20_000 { DeflateFlush::Finish } else { DeflateFlush::NoFlush };
                z.run(part, &mut out, how).unwrap()
            };
            at += used;
            all.extend(&out[..made]);
        }
        assert_eq!(z.level, 9);
        assert!(unpack(&mut Inflate::new(false), &all, 777, 5000) == text);
    }

    #[test]
    fn pieces_of_any_size_give_the_same_text() {
        let text: Vec<u8> =
            (0..200_000u32).map(|i| (i.wrapping_mul(i) / 7 % 251) as u8 ^ (i / 1000) as u8).collect();
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&text, 6);
        for (step, room) in [(1, 7), (1000, 1), (packed.len(), 100_000), (13, 40_000)] {
            assert!(unpack(&mut Inflate::new(false), &packed, step, room) == text, "{step} {room}");
        }
        let raw = miniz_oxide::deflate::compress_to_vec(&text, 1);
        assert!(unpack(&mut Inflate::new(true), &raw, 500, 500) == text);
    }

    #[test]
    fn damaged_streams_have_the_texts_of_zlib() {
        let mut out = [0; 10];
        assert_eq!(Inflate::new(false).run(&[1, 2, 3], &mut out).unwrap_err(), "incorrect header check");
        let mut packed = miniz_oxide::deflate::compress_to_vec_zlib(b"hello", 6);
        *packed.last_mut().unwrap() ^= 1;
        assert_eq!(Inflate::new(false).run(&packed, &mut out).unwrap_err(), "incorrect data check");
    }
}
