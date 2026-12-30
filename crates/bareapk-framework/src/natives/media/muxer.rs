//! `android.media.MediaMuxer`: writes MP4 files.

use std::io;
use std::sync::Arc;

use bareapk_media::codec::Codec;
use bareapk_media::container::write::{Mp4, Sink};
use bareapk_media::container::{Pictures, Sound, Track};
use bareapk_os::{Fd, Os};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::format::Format;

const CLASS: &str = "android/media/MediaMuxer";
/// `OutputFormat.MUXER_OUTPUT_MPEG_4` and `MUXER_OUTPUT_3GPP`, which have the same form here.
const MP4: i32 = 0;
const GPP: i32 = 2;
const KEY: i32 = 1;
const CONFIG: i32 = 2;
const END: i32 = 4;

/// A file of the app that is written.
struct File {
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

type Slot = Mutex<Option<Mp4<File>>>;
type M = Peer<Slot>;

fn set_up(env: &Env, descriptor: Ref, kind: i32) -> Result<M, Thrown> {
    if !matches!(kind, MP4 | GPP) {
        env.vm().note_missing(&format!("the file kind {kind} of MediaMuxer"));
        return Err(env.throw("java/lang/IllegalArgumentException", "Invalid argument"));
    }
    let bad = || env.throw("java/io/IOException", "the file cannot be written");
    let os = env.vm().os().clone();
    let fd = env.field::<i32>(descriptor, "descriptor")?;
    let fd = os.dup_from(fd, 0, true).map_err(|_| bad())?;
    let file = Mp4::new(File { os, fd }).map_err(|_| bad())?;
    Ok(Peer::new(env, Mutex::new(Some(file))))
}

fn add(env: &Env, muxer: M, names: Ref, values: Ref) -> Result<i32, Thrown> {
    let f = Format::from_arrays(env, names, values)?;
    let number = |name: &str| f.get_int(name).unwrap_or(0).max(0) as usize;
    let mime = f.get_text("mime").unwrap_or_default().to_owned();
    let codec = Codec::from_mime(&mime);
    let sound = codec.is_some_and(Codec::is_sound);
    let track = Track {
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
    };
    let mut slot = muxer.lock();
    let Some(file) = slot.as_mut() else { return Err(env.throw_state("Muxer has been released!")) };
    file.add(track).map(|n| n as i32).map_err(|_| env.throw_state("Failed to add the track to the muxer"))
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
    let mut slot = muxer.lock();
    let Some(file) = slot.as_mut() else { return Err(env.throw_state("Muxer has been released!")) };
    if flags & CONFIG != 0 {
        file.set_config(track, vec![bytes]);
        return Ok(());
    }
    // An empty end only tells how long the last packet is.
    if bytes.is_empty() && flags & END != 0 {
        return Ok(());
    }
    let done = env.blocking(|| file.write(track, &bytes, time, flags & KEY != 0));
    done.map_err(|_| env.throw_state("writeSampleData returned an error"))
}

fn stop(env: &Env, muxer: M) -> Result<(), Thrown> {
    let file = muxer.lock().take();
    let done = env.blocking(|| file.map(Mp4::finish).transpose());
    done.map(|_| ()).map_err(|_| env.throw_state("Error during stop(), muxer would have stopped already"))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nativeSetup", "(Ljava/io/FileDescriptor;I)J", set_up)
        .method("nativeRelease", "(J)V", |_: &Env, muxer: M| {
            muxer.lock().take();
            muxer.free();
        })
        // The Java side knows the order of the calls.
        .method("nativeStart", "(J)V", |_: &Env, _: M| {})
        .method("nativeStop", "(J)V", stop)
        .method("nativeAddTrack", "(J[Ljava/lang/String;[Ljava/lang/Object;)I", add)
        .method("nativeWriteSampleData", "(JILjava/nio/ByteBuffer;IIJI)V", write)
        .method("nativeSetOrientationHint", "(JI)V", |_: &Env, muxer: M, degrees: i32| {
            if let Some(file) = muxer.lock().as_mut() {
                file.rotation = degrees.rem_euclid(360) as u32;
            }
        })
        .method("nativeSetLocation", "(JII)V", |_: &Env, muxer: M, north: i32, east: i32| {
            if let Some(file) = muxer.lock().as_mut() {
                file.location = Some((north as f32 / 10_000.0, east as f32 / 10_000.0));
            }
        });
}
