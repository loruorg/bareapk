//! `android.media.MediaExtractor`: the packets of the streams that the app has chosen, by time.

use std::sync::Arc;

use bareapk_media::codec::Codec;
use bareapk_media::container::{Container, Packet, Seek, Source, open};
use bareapk_media::pcm::Sample;
use bareapk_os::user;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::format::Format;
use super::source::{Callback, Download, File, headers};
use crate::raw::nothing;

const CLASS: &str = "android/media/MediaExtractor";
const CONTEXT: &str = "mNativeContext";
/// `SAMPLE_FLAG_SYNC`.
const SYNC: i32 = 1;
/// `AudioFormat.ENCODING_PCM_16BIT`.
const PCM_16: i32 = 2;
const WAV: &str = "audio/x-wav";

/// The packets of a file, with one that waits for each chosen stream.
pub(crate) struct Reader {
    file: Box<dyn Container>,
    chosen: Vec<(usize, Option<Packet>)>,
}

impl Reader {
    pub fn new(file: Box<dyn Container>) -> Reader {
        Reader { file, chosen: Vec::new() }
    }

    pub fn file(&self) -> &dyn Container {
        &*self.file
    }

    fn load(&mut self, n: usize) -> Option<Packet> {
        // A damaged end is an end.
        let packet = self.file.read(n).ok().flatten()?;
        let data = match (self.file.tracks()[n].codec, self.changed_sample(n)) {
            // The decoder of the platform wants the length of the page behind each packet. -1 is "not known".
            (Some(Codec::Vorbis), _) => [packet.data, (-1i32).to_ne_bytes().to_vec()].concat(),
            (_, Some(sample)) => sample.to_16_bits(&packet.data),
            _ => packet.data,
        };
        Some(Packet { data, ..packet })
    }

    /// The samples of a WAV file, if they are not those that an app gets. The system gives it 16 bits, whatever the file has.
    fn changed_sample(&self, n: usize) -> Option<Sample> {
        match self.file.tracks()[n].codec {
            Some(Codec::Pcm(sample)) if sample != Sample::I16 && self.file.mime() == WAV => Some(sample),
            _ => None,
        }
    }

    /// What an app hears about a stream.
    pub fn format(&self, n: usize) -> Format {
        let track = &self.file.tracks()[n];
        let mut format = Format::of_track(n, track);
        if let Some(sample) = self.changed_sample(n) {
            format.int("pcm-encoding", PCM_16);
            format.int("max-input-size", track.longest / sample.size() * Sample::I16.size());
        }
        format
    }

    pub fn select(&mut self, n: usize) {
        if self.chosen.iter().all(|c| c.0 != n) {
            let packet = self.load(n);
            self.chosen.push((n, packet));
        }
    }

    pub fn unselect(&mut self, n: usize) {
        self.chosen.retain(|c| c.0 != n);
    }

    /// The packet that comes first, and its stream.
    pub fn current(&self) -> Option<(usize, &Packet)> {
        let ready = self.chosen.iter().filter_map(|(n, p)| Some((*n, p.as_ref()?)));
        ready.min_by_key(|(_, p)| p.time)
    }

    /// Goes to the next packet. False when there is none.
    pub fn advance(&mut self) -> bool {
        let Some(n) = self.current().map(|c| c.0) else { return false };
        let next = self.load(n);
        if let Some(c) = self.chosen.iter_mut().find(|c| c.0 == n) {
            c.1 = next;
        }
        self.current().is_some()
    }

    pub fn seek(&mut self, time: i64, how: Seek) {
        // Each stream goes to its own nearest place.
        for n in self.chosen.iter().map(|c| c.0).collect::<Vec<_>>() {
            let found = self.file.seek(n, time, how);
            let packet = if matches!(found, Ok(Some(_))) { self.load(n) } else { None };
            if let Some(c) = self.chosen.iter_mut().find(|c| c.0 == n) {
                c.1 = packet;
            }
        }
    }
}

type Slot = Mutex<Option<Reader>>;

fn extractor(env: &Env, this: Ref) -> Result<Peer<Slot>, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the MediaExtractor was released"))
}

/// Works with the file, when there is one.
fn with<R>(env: &Env, this: Ref, other: R, f: impl FnOnce(&mut Reader) -> R) -> Result<R, Thrown> {
    let slot = extractor(env, this)?;
    Ok(env.blocking(|| slot.lock().as_mut().map_or(other, f)))
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(slot) = Peer::<Slot>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        let old = slot.lock().take();
        drop(old);
        slot.free();
    }
    Ok(())
}

fn set(env: &Env, this: Ref, source: Arc<dyn Source>) -> Result<(), Thrown> {
    let slot = extractor(env, this)?;
    match env.blocking(|| open(source)) {
        Ok(file) => {
            *slot.lock() = Some(Reader::new(file));
            Ok(())
        }
        Err(_) => Err(env.throw("java/io/IOException", "Failed to instantiate extractor.")),
    }
}

fn set_file(env: &Env, this: Ref, descriptor: Ref, start: i64, size: i64) -> Result<(), Thrown> {
    if descriptor.is_null() {
        return Err(env.throw("java/lang/IllegalArgumentException", ""));
    }
    let fd = env.field::<i32>(descriptor, "descriptor")?;
    let file = File::new(env.vm().os(), fd, start, size)
        .map_err(|_| env.throw("java/io/IOException", "Failed to instantiate extractor."))?;
    set(env, this, Arc::new(file))
}

fn set_address(
    env: &Env,
    this: Ref,
    service: Ref,
    address: String,
    keys: Ref,
    values: Ref,
) -> Result<(), Thrown> {
    let bad = || env.throw("java/io/IOException", "Failed to instantiate extractor.");
    // The Java side makes a service only for addresses on the web.
    if service.is_null() {
        let file = env.blocking(|| File::open(env.vm().os(), &address)).map_err(|_| bad())?;
        return set(env, this, Arc::new(file));
    }
    let mut download = Download::new(env, service, &address, &headers(env, keys, values)?)?;
    let begun = env.blocking(|| download.begin());
    if begun.is_err() {
        return Err(bad());
    }
    set(env, this, Arc::new(download))
}

fn check(env: &Env, this: Ref, n: i32) -> Result<usize, Thrown> {
    let count = with(env, this, 0, |r| r.file.tracks().len())?;
    let bad = || env.throw("java/lang/IllegalArgumentException", "");
    usize::try_from(n).ok().filter(|n| *n < count).ok_or_else(bad)
}

/// Copies the present packet into a buffer, and sets its limit.
fn read(env: &Env, this: Ref, buffer: Ref, start: i32) -> Result<i32, Thrown> {
    let slot = extractor(env, this)?;
    let slot = slot.lock();
    let Some((_, packet)) = slot.as_ref().and_then(Reader::current) else { return Ok(-1) };
    let bad = || env.throw("java/lang/IllegalArgumentException", "");
    if buffer.is_null() || start < 0 {
        return Err(bad());
    }
    let room = env.field::<i32>(buffer, "capacity")?;
    let size = packet.data.len() as i32;
    if start.checked_add(size).is_none_or(|end| end > room) {
        return Err(bad());
    }
    let array = env.field::<Ref>(buffer, "hb")?;
    if array.is_null() {
        let address = env.field::<i64>(buffer, "address")? + i64::from(start);
        user::write_bytes(address as u64, &packet.data).map_err(|_| bad())?;
    } else {
        let from = env.field::<i32>(buffer, "offset")? + start;
        env.elements::<i8>(array)?.write(from as usize, bytemuck::cast_slice(&packet.data));
    }
    env.call::<Ref>(buffer, "limit", "(I)Ljava/nio/Buffer;", (start + size,))?;
    env.call::<Ref>(buffer, "position", "(I)Ljava/nio/Buffer;", (start,))?;
    Ok(size)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("native_setup", "()V", |env: &Env, this: Ref| {
            env.set_field(this, CONTEXT, Peer::new(env, Slot::default()).raw())
        })
        .method("native_finalize", "()V", release)
        .method("release", "()V", release)
        .method("setDataSource", "(Ljava/io/FileDescriptor;JJ)V", set_file)
        .method("setDataSource", "(Landroid/media/MediaDataSource;)V", |env: &Env, this: Ref, source: Ref| {
            if source.is_null() {
                return Err(env.throw("java/lang/IllegalArgumentException", ""));
            }
            set(env, this, Arc::new(Callback::new(env, source)?))
        })
        .method(
            "nativeSetDataSource",
            "(Landroid/os/IBinder;Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;)V",
            set_address,
        )
        .method("getTrackCount", "()I", |env: &Env, this: Ref| {
            with(env, this, 0, |r| r.file.tracks().len() as i32)
        })
        .method("getTrackFormatNative", "(I)Ljava/util/Map;", |env: &Env, this: Ref, n: i32| {
            let n = check(env, this, n)?;
            let format = with(env, this, Format::default(), |r| r.format(n))?;
            format.to_map(env)
        })
        .method("getFileFormatNative", "()Ljava/util/Map;", |env: &Env, this: Ref| {
            let mut format = Format::default();
            format.text("mime", with(env, this, "", |r| r.file.mime())?);
            format.to_map(env)
        })
        .method("selectTrack", "(I)V", |env: &Env, this: Ref, n: i32| {
            let n = check(env, this, n)?;
            with(env, this, (), |r| r.select(n))
        })
        .method("unselectTrack", "(I)V", |env: &Env, this: Ref, n: i32| {
            let n = check(env, this, n)?;
            with(env, this, (), |r| r.unselect(n))
        })
        .method("seekTo", "(JI)V", |env: &Env, this: Ref, time: i64, mode: i32| {
            let how = match mode {
                0 => Seek::Before,
                1 => Seek::After,
                2 => Seek::Closest,
                _ => return Err(env.throw("java/lang/IllegalArgumentException", "")),
            };
            with(env, this, (), |r| r.seek(time, how))
        })
        .method("advance", "()Z", |env: &Env, this: Ref| with(env, this, false, Reader::advance))
        .method("readSampleData", "(Ljava/nio/ByteBuffer;I)I", read)
        .method("getSampleTrackIndex", "()I", |env: &Env, this: Ref| {
            with(env, this, -1, |r| r.current().map_or(-1, |c| c.0 as i32))
        })
        .method("getSampleTime", "()J", |env: &Env, this: Ref| {
            with(env, this, -1, |r| r.current().map_or(-1, |c| c.1.time))
        })
        .method("getSampleSize", "()J", |env: &Env, this: Ref| {
            with(env, this, -1, |r| r.current().map_or(-1, |c| c.1.data.len() as i64))
        })
        .method("getSampleFlags", "()I", |env: &Env, this: Ref| {
            with(env, this, -1, |r| r.current().map_or(-1, |c| if c.1.key { SYNC } else { 0 }))
        })
        // Everything of a local file is there.
        .method("getCachedDuration", "()J", |_: &Env, _: Ref| -1i64)
        .method("hasCacheReachedEndOfStream", "()Z", |_: &Env, _: Ref| true);
    // No stream is encrypted, and nobody measures the app.
    nothing(
        reg,
        CLASS,
        &[
            ("getSampleCryptoInfo", "(Landroid/media/MediaCodec$CryptoInfo;)Z"),
            ("native_getMetrics", "()Landroid/os/PersistableBundle;"),
            ("native_setLogSessionId", "(Ljava/lang/String;)V"),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV file with one channel and 8000 frames in a second.
    fn wav(kind: u8, bits: u8, data: &[u8]) -> Reader {
        let rate = 8000 * u32::from(bits) / 8;
        let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0".to_vec();
        file.extend([kind, 0, 1, 0]);
        file.extend([8000u32.to_le_bytes(), rate.to_le_bytes(), [bits / 8, 0, bits, 0]].concat());
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        let mut reader = Reader::new(open(Arc::new(file)).unwrap());
        reader.select(0);
        reader
    }

    #[test]
    fn an_app_gets_16_bits_of_each_wav_file() {
        for (kind, bits) in [(1, 8), (1, 16), (1, 24), (1, 32), (3, 32)] {
            let mut reader = wav(kind, bits, &vec![0; 1500 * usize::from(bits) / 8]);
            let format = reader.format(0);
            assert_eq!(format.get_int("pcm-encoding"), Some(2), "{bits}");
            assert_eq!(format.get_int("bits-per-sample"), Some(bits.into()));
            let first = reader.current().unwrap().1;
            // Silence is in the middle of samples without a sign, and 0 is the lowest one.
            let quiet = if bits == 8 { i16::MIN } else { 0 };
            assert_eq!(first.data, quiet.to_ne_bytes().repeat(1024));
            assert_eq!(format.get_int("max-input-size"), Some(first.data.len() as i32));
            assert!(reader.advance());
            let (_, last) = reader.current().unwrap();
            assert_eq!((last.time, last.data.len()), (128_000, 476 * 2));
        }
    }
}
