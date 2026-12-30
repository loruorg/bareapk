//! `java.util.zip`: checksums, `Inflater` and `Deflater`.

use std::sync::Mutex;

use miniz_oxide::deflate::core::{
    CompressorOxide, TDEFLFlush, TDEFLStatus, compress, create_comp_flags_from_zip_params,
};
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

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
            Peer::new(env, Mutex::new(Deflate::new(level, strategy, raw)))
        })
        .method("end", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("reset", "(J)V", |_: &Env, z: Peer<Mutex<Deflate>>| {
            let mut z = lock(&z);
            *z = Deflate::new(z.level, z.strategy, z.raw);
        })
        .method("getAdler", "(J)I", |_: &Env, z: Peer<Mutex<Deflate>>| lock(&z).adler as i32)
        .method("setDictionary", "(J[BII)V", |env: &Env, _: i64, _: Ref, _: i32, _: i32| {
            env.vm().note_missing("java.util.zip.Deflater.setDictionary");
            Err::<(), _>(env.throw("java/lang/UnsupportedOperationException", "Deflater.setDictionary"))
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
    core: Box<CompressorOxide>,
    adler: u32,
}

fn flags_of(level: i32, strategy: i32, raw: bool) -> u32 {
    // Java has -1 for the default, which is 6.
    let level = if level < 0 { 6 } else { level };
    create_comp_flags_from_zip_params(level, if raw { -15 } else { 15 }, strategy)
}

impl Deflate {
    fn new(level: i32, strategy: i32, raw: bool) -> Deflate {
        Deflate {
            level,
            strategy,
            raw,
            core: Box::new(CompressorOxide::new(flags_of(level, strategy, raw))),
            adler: 1,
        }
    }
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
    if env.field::<bool>(this, "setParams")? {
        (z.level, z.strategy) = (env.field(this, "level")?, env.field(this, "strategy")?);
        env.set_field(this, "setParams", false)?;
        if z.adler == 1 {
            // Nothing was written yet, so a new start is the same as a change.
            *z = Deflate::new(z.level, z.strategy, z.raw);
        }
        // A call that changes the settings does nothing else, as with zlib.
        return Ok(0);
    }
    if z.core.prev_return_status() == TDEFLStatus::Done {
        // The streams of Android ask once more after the end.
        env.set_field(this, "finished", true)?;
        return Ok(0);
    }
    let how = match flush {
        _ if env.field::<bool>(this, "finish")? => TDEFLFlush::Finish,
        2 => TDEFLFlush::Sync,
        3 => TDEFLFlush::Full,
        _ => TDEFLFlush::None,
    };
    let mut out = vec![0; n.max(0) as usize];
    let (status, used, made) = compress(&mut z.core, &input, &mut out, how);
    if matches!(status, TDEFLStatus::BadParam | TDEFLStatus::PutBufFailed) {
        let text =
            format!("the compressor failed: {status:?}, {} bytes in, room for {}", input.len(), out.len());
        return Err(env.throw("java/lang/InternalError", &text));
    }
    z.adler = adler32(z.adler, &input[..used]);
    env.array_range::<i8>(to, at, n)?.write(0, bytemuck::cast_slice(&out[..made]));
    env.set_field(this, "off", start + used as i32)?;
    env.set_field(this, "len", (input.len() - used) as i32)?;
    if status == TDEFLStatus::Done {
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
                let (status, _, made) = compress(&mut z.core, text, &mut out, TDEFLFlush::Finish);
                assert_eq!(status, TDEFLStatus::Done);
                assert_eq!(unpack(&mut Inflate::new(raw), &out[..made], 100, 100), text);
            }
        }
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
