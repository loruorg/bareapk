//! `android.media.MediaExtractor`: the packets of the streams that the app has chosen, by time.

use std::sync::Arc;

use bareapk_media::codec::Codec;
use bareapk_media::container::{Container, Packet, Seek, Source, open};
use bareapk_native::user;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::format::Format;
use super::source::{Callback, Download, File, headers};
use crate::raw::nothing;

const CLASS: &str = "android/media/MediaExtractor";
const CONTEXT: &str = "mNativeContext";
/// `SAMPLE_FLAG_SYNC`.
const SYNC: i32 = 1;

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
        let vorbis = self.file.tracks()[n].codec == Some(Codec::Vorbis);
        Some(Packet {
            // The decoder of the platform wants the length of the page behind each packet. -1 is "not known".
            data: if vorbis { [packet.data, (-1i32).to_ne_bytes().to_vec()].concat() } else { packet.data },
            ..packet
        })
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
            let format = with(env, this, Format::default(), |r| Format::of_track(n, &r.file.tracks()[n]))?;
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
