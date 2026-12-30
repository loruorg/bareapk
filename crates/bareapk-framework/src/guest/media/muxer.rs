//! `AMediaMuxer`.

use std::sync::Arc;

use bareapk_media::container::write::Mp4;
use bareapk_native::{Thread, user};
use parking_lot::Mutex;

use super::{Answer, Guest, INVALID_OBJECT, INVALID_PARAMETER, Library, OK, UNKNOWN, status};
use crate::natives::media::muxer::{File, begin, stream_of, write_packet};

/// `AMEDIAMUXER_OUTPUT_FORMAT_MPEG_4` and `THREE_GPP`, which have the same form here.
const MP4: i32 = 0;
const GPP: i32 = 2;

pub(in crate::guest) struct Writing(Mutex<Option<Mp4<File>>>);

fn new(g: &Guest, t: &mut Thread) -> Answer {
    let kind = t.argument(1) as i32;
    if !matches!(kind, MP4 | GPP) {
        t.process().note_missing(format!("libmediandk.so: the file kind {kind} of AMediaMuxer"));
        return Ok(0);
    }
    let file = begin(t.os(), t.argument(0) as i32);
    Ok(file.map_or(0, |file| g.muxers.lend(Arc::new(Writing(Mutex::new(Some(file)))))))
}

/// Works with the file of the first argument, as long as it is not finished.
fn with(g: &Guest, t: &Thread, f: impl FnOnce(&mut Mp4<File>) -> i64) -> Answer {
    let Some(m) = g.muxers.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
    let mut slot = m.0.lock();
    Ok(slot.as_mut().map_or(UNKNOWN.into(), f) as u64)
}

fn write(g: &Guest, t: &mut Thread) -> Answer {
    // `AMediaCodecBufferInfo`: offset, size, the time in two words, flags.
    let Ok([start, size, low, high, flags]) = user::read::<[u32; 5]>(t.argument(3)) else {
        return Ok(INVALID_PARAMETER as u64);
    };
    let time = (u64::from(high) << 32 | u64::from(low)) as i64;
    let Ok(bytes) = user::read_bytes(t.argument(2) + u64::from(start), size as usize) else {
        return Ok(INVALID_PARAMETER as u64);
    };
    let track = t.argument(1) as usize;
    with(g, t, |file| status(write_packet(file, track, bytes, time, flags)).into())
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AMediaMuxer_new", new),
        ("AMediaMuxer_delete", |g, t| {
            Ok(if g.muxers.release(t.argument(0)) { OK } else { INVALID_OBJECT } as u64)
        }),
        ("AMediaMuxer_addTrack", |g, t| {
            let Some(format) = g.formats.get(t.argument(1)) else { return Ok(INVALID_PARAMETER as u64) };
            with(g, t, |file| file.add(stream_of(&format.get())).map_or(UNKNOWN.into(), |n| n as i64))
        }),
        ("AMediaMuxer_start", |g, t| with(g, t, |_| OK.into())),
        ("AMediaMuxer_writeSampleData", write),
        ("AMediaMuxer_stop", |g, t| {
            let Some(m) = g.muxers.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
            let file = m.0.lock().take();
            Ok(status(file.is_some_and(|f| f.finish().is_ok())) as u64)
        }),
        ("AMediaMuxer_setOrientationHint", |g, t| {
            let degrees = t.argument(1) as i32;
            with(g, t, |file| {
                file.rotation = degrees.rem_euclid(360) as u32;
                OK.into()
            })
        }),
        ("AMediaMuxer_setLocation", |g, t| {
            let place = (t.float_argument(0), t.float_argument(1));
            with(g, t, |file| {
                file.location = Some(place);
                OK.into()
            })
        }),
    ])
}
