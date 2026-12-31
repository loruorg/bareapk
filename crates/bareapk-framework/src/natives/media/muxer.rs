//! `android.media.MediaMuxer`: writes MP4, WebM and Ogg files.

use std::io;
use std::sync::Arc;

use bareapk_media::codec::Codec;
use bareapk_media::container::write::{Mp4, Ogg, Output, Sink, Web};
use bareapk_media::container::{Pictures, Sound, Track};
use bareapk_os::{Fd, Os};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::format::Format;

const CLASS: &str = "android/media/MediaMuxer";
/// `OutputFormat.MUXER_OUTPUT_MPEG_4` and `MUXER_OUTPUT_3GPP`, which have the same form here.
const MP4: i32 = 0;
const WEB: i32 = 1;
const GPP: i32 = 2;
const OGG: i32 = 4;
const KEY: u32 = 1;
const CONFIG: u32 = 2;
const END: u32 = 4;

/// A file of the app that is written.
pub(crate) struct File {
    os: Arc<Os>,
    fd: Fd,
}

impl Sink for File {
    fn write_at(&mut self, at: u64, data: &[u8]) -> io::Result<()> {
        let mut done = 0;
        while done < data.len() {
            let count = self.os.pwrite(self.fd, &data[done..], (at + done as u64) as i64);
            match count.map_err(|e| io::Error::other(e.message().to_owned()))? {
                0 => return Err(io::Error::other("the disk is full")),
                n => done += n,
            }
        }
        Ok(())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        // The copy of the descriptor belongs to nobody else.
        let _ = self.os.close(self.fd);
    }
}

impl File {
    /// The descriptor stays with the caller.
    pub fn copy_of(os: &Arc<Os>, fd: Fd) -> Option<File> {
        Some(File { os: os.clone(), fd: os.dup_from(fd, 0, true).ok()? })
    }
}

/// Why no file was started.
pub(crate) enum Refusal {
    /// This program does not write such files.
    Kind,
    File,
}

/// Starts a file of a kind, with the numbers of `MediaMuxer.OutputFormat`. The descriptor stays with the caller.
pub(crate) fn begin(os: &Arc<Os>, fd: Fd, kind: i32) -> Result<Box<dyn Output>, Refusal> {
    let file = || File::copy_of(os, fd).ok_or(Refusal::File);
    Ok(match kind {
        MP4 | GPP => Box::new(Mp4::new(file()?).map_err(|_| Refusal::File)?),
        WEB => Box::new(Web::new(file()?)),
        OGG => Box::new(Ogg::new(file()?)),
        _ => return Err(Refusal::Kind),
    })
}

/// The stream that a format describes.
pub(crate) fn stream_of(f: &Format) -> Track {
    let number = |name: &str| f.get_int(name).unwrap_or(0).max(0) as usize;
    let mime = f.get_text("mime").unwrap_or_default().to_owned();
    let codec = Codec::from_mime(&mime);
    let sound = codec.is_some_and(Codec::is_sound);
    Track {
        codec,
        config: f.config(),
        bit_rate: f.get_int("bitrate").map(|b| b.max(0) as u32),
        sound: sound.then(|| Sound {
            rate: number("sample-rate") as u32,
            channels: number("channel-count"),
            ..Sound::default()
        }),
        picture: (!sound).then(|| Pictures {
            width: number("width"),
            height: number("height"),
            ..Pictures::default()
        }),
        mime,
        ..Track::default()
    }
}

/// Writes what a codec has made: a packet, or what a decoder needs before the first one.
pub(crate) fn write_packet(
    file: &mut dyn Output,
    track: usize,
    bytes: Vec<u8>,
    time: i64,
    flags: u32,
) -> bool {
    if flags & CONFIG != 0 {
        file.set_config(track, vec![bytes]);
        return true;
    }
    // An empty end only tells how long the last packet is.
    (bytes.is_empty() && flags & END != 0) || file.write(track, &bytes, time, flags & KEY != 0).is_ok()
}

type Slot = Mutex<Option<Box<dyn Output>>>;
type M = Peer<Slot>;

/// Works with the file of a muxer, if it has one. An app writes from several threads, and the disk can take long. So a thread that
/// has the lock, or waits for it, holds no collection up.
fn with<R>(env: &Env, muxer: &M, f: impl FnOnce(&mut dyn Output) -> R) -> Result<R, Thrown> {
    let done = env.blocking(|| muxer.lock().as_mut().map(|file| f(&mut **file)));
    done.ok_or_else(|| env.throw_state("Muxer has been released!"))
}

fn set_up(env: &Env, descriptor: Ref, kind: i32) -> Result<M, Thrown> {
    let fd = env.field::<i32>(descriptor, "descriptor")?;
    match env.blocking(|| begin(env.vm().os(), fd, kind)) {
        Ok(file) => Ok(Peer::new(env, Mutex::new(Some(file)))),
        Err(Refusal::File) => Err(env.throw("java/io/IOException", "the file cannot be written")),
        Err(Refusal::Kind) => {
            env.vm().note_missing(&format!("the file kind {kind} of MediaMuxer"));
            Err(env.throw("java/lang/IllegalArgumentException", "Invalid argument"))
        }
    }
}

fn add(env: &Env, muxer: M, names: Ref, values: Ref) -> Result<i32, Thrown> {
    let track = stream_of(&Format::from_arrays(env, names, values)?);
    let added = with(env, &muxer, |file| file.add(track))?;
    added.map(|n| n as i32).map_err(|_| env.throw_state("Failed to add the track to the muxer"))
}

#[allow(clippy::too_many_arguments)] // Java code gives them all.
fn write(
    env: &Env,
    muxer: M,
    track: i32,
    buffer: Ref,
    start: i32,
    size: i32,
    time: i64,
    flags: i32,
) -> Result<(), Thrown> {
    let bytes = super::buffer_bytes(env, buffer, start, size)?;
    let bad = || env.throw("java/lang/IllegalArgumentException", "Invalid argument");
    let (bytes, track) = (bytes.ok_or_else(bad)?, usize::try_from(track).map_err(|_| bad())?);
    if with(env, &muxer, |file| write_packet(file, track, bytes, time, flags as u32))? {
        Ok(())
    } else {
        Err(env.throw_state("writeSampleData returned an error"))
    }
}

fn stop(env: &Env, muxer: M) -> Result<(), Thrown> {
    let done = env.blocking(|| {
        let file = muxer.lock().take();
        file.map(|f| f.finish()).transpose()
    });
    done.map(|_| ()).map_err(|_| env.throw_state("Error during stop(), muxer would have stopped already"))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nativeSetup", "(Ljava/io/FileDescriptor;I)J", set_up)
        .method("nativeRelease", "(J)V", |env: &Env, muxer: M| {
            env.blocking(|| drop(muxer.lock().take()));
            muxer.free();
        })
        // The Java side knows the order of the calls.
        .method("nativeStart", "(J)V", |_: &Env, _: M| {})
        .method("nativeStop", "(J)V", stop)
        .method("nativeAddTrack", "(J[Ljava/lang/String;[Ljava/lang/Object;)I", add)
        .method("nativeWriteSampleData", "(JILjava/nio/ByteBuffer;IIJI)V", write)
        .method("nativeSetOrientationHint", "(JI)V", |env: &Env, muxer: M, degrees: i32| {
            with(env, &muxer, |file| file.set_rotation(degrees.rem_euclid(360) as u32))
        })
        .method("nativeSetLocation", "(JII)V", |env: &Env, muxer: M, north: i32, east: i32| {
            with(env, &muxer, |file| file.set_location(north as f32 / 10_000.0, east as f32 / 10_000.0))
        });
}
