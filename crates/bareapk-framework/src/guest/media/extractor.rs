//! `AMediaExtractor`.

use std::sync::Arc;

use bareapk_media::container::{Seek, Source, open};
use bareapk_native::{Thread, user};
use parking_lot::Mutex;

use super::{
    Answer, Guest, INVALID_OBJECT, INVALID_PARAMETER, IO, Library, MALFORMED, OK, UNSUPPORTED, text,
};
use crate::natives::media::extractor::Reader;
use crate::natives::media::format::Format;
use crate::natives::media::source::File;

#[derive(Default)]
pub(in crate::guest) struct Reading(Mutex<Option<Reader>>);

/// Works with the file of the first argument, when there is one.
fn with<R>(g: &Guest, t: &Thread, other: R, f: impl FnOnce(&mut Reader) -> R) -> R {
    let Some(e) = g.extractors.get(t.argument(0)) else { return other };
    let mut slot = e.0.lock();
    slot.as_mut().map_or(other, f)
}

fn set(g: &Guest, t: &Thread, source: Result<Arc<dyn Source>, i32>) -> Answer {
    let Some(e) = g.extractors.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
    let done = source.and_then(|s| open(s).map_err(|_| MALFORMED));
    Ok(match done {
        Ok(file) => {
            *e.0.lock() = Some(Reader::new(file));
            OK
        }
        Err(e) => e,
    } as u64)
}

fn set_file(g: &Guest, t: &mut Thread) -> Answer {
    let mut all = t.arguments();
    let (_, fd, start, size) = (all.integer(), all.integer(), all.long(), all.long());
    let (Ok(fd), Ok(start), Ok(size)) = (fd, start, size) else { return Ok(INVALID_PARAMETER as u64) };
    let (fd, start, size) = (fd as i32, start as i64, size as i64);
    let file = File::new(t.os(), fd, start, size);
    set(g, t, file.map(|f| Arc::new(f) as Arc<dyn Source>).map_err(|_| IO))
}

fn set_address(g: &Guest, t: &mut Thread) -> Answer {
    let name = text(t.argument(1)).unwrap_or_default();
    if let Some((kind, _)) = name.split_once("://").filter(|(kind, _)| *kind != "file") {
        t.process().note_missing(format!("libmediandk.so: a file from {kind}"));
        return Ok(UNSUPPORTED as u64);
    }
    let file = File::open(t.os(), &name);
    set(g, t, file.map(|f| Arc::new(f) as Arc<dyn Source>).map_err(|_| IO))
}

/// Does something with the stream that the second argument names.
fn stream<R>(g: &Guest, t: &Thread, other: R, f: impl FnOnce(&mut Reader, usize) -> R) -> R {
    let n = t.argument(1) as usize;
    let known = with(g, t, 0, |r| r.file().tracks().len()) > n;
    if known { with(g, t, other, |r| f(r, n)) } else { other }
}

fn choose(g: &Guest, t: &Thread, f: fn(&mut Reader, usize)) -> Answer {
    let done = stream(g, t, false, |r, n| {
        f(r, n);
        true
    });
    Ok(if done { OK } else { INVALID_PARAMETER } as u64)
}

fn read(g: &Guest, t: &mut Thread) -> Answer {
    let (at, room) = (t.argument(1), t.argument(2) as usize);
    let read = with(g, t, -1i64, |r| match r.current() {
        Some((_, p)) if p.data.len() <= room && user::write_bytes(at, &p.data).is_ok() => p.data.len() as i64,
        _ => -1,
    });
    Ok(read as u64)
}

fn seek(g: &Guest, t: &mut Thread) -> Answer {
    let mut all = t.arguments();
    let (_, time, how) = (all.integer(), all.long(), all.integer());
    let how = match how.unwrap_or(0) as i32 {
        0 => Seek::Before,
        1 => Seek::After,
        2 => Seek::Closest,
        _ => return Ok(INVALID_PARAMETER as u64),
    };
    with(g, t, (), |r| r.seek(time.unwrap_or(0) as i64, how));
    Ok(OK as u64)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AMediaExtractor_new", |g, _| Ok(g.extractors.lend(Arc::default()))),
        ("AMediaExtractor_delete", |g, t| {
            Ok(if g.extractors.release(t.argument(0)) { OK } else { INVALID_OBJECT } as u64)
        }),
        ("AMediaExtractor_setDataSourceFd", set_file),
        ("AMediaExtractor_setDataSource", set_address),
        ("AMediaExtractor_setDataSourceCustom", |g, t| {
            let source = g.custom_source(t, t.argument(1));
            set(g, t, source.ok_or(INVALID_PARAMETER))
        }),
        ("AMediaExtractor_getTrackCount", |g, t| Ok(with(g, t, 0, |r| r.file().tracks().len()) as u64)),
        ("AMediaExtractor_getTrackFormat", |g, t| {
            let format = stream(g, t, Format::default(), |r, n| Format::of_track(n, &r.file().tracks()[n]));
            Ok(g.lend_format(format))
        }),
        ("AMediaExtractor_getFileFormat", |g, t| {
            let mut format = Format::default();
            format.text("mime", with(g, t, "", |r| r.file().mime()));
            Ok(g.lend_format(format))
        }),
        ("AMediaExtractor_selectTrack", |g, t| choose(g, t, Reader::select)),
        ("AMediaExtractor_unselectTrack", |g, t| choose(g, t, Reader::unselect)),
        ("AMediaExtractor_readSampleData", read),
        ("AMediaExtractor_getSampleFlags", |g, t| {
            Ok(with(g, t, 0, |r| r.current().is_some_and(|c| c.1.key).into()))
        }),
        ("AMediaExtractor_getSampleTrackIndex", |g, t| {
            Ok(with(g, t, -1, |r| r.current().map_or(-1, |c| c.0 as i64)) as u64)
        }),
        ("AMediaExtractor_getSampleTime", |g, t| {
            Ok(with(g, t, -1, |r| r.current().map_or(-1, |c| c.1.time)) as u64)
        }),
        ("AMediaExtractor_getSampleSize", |g, t| {
            Ok(with(g, t, -1, |r| r.current().map_or(-1, |c| c.1.data.len() as i64)) as u64)
        }),
        ("AMediaExtractor_advance", |g, t| Ok(with(g, t, false, Reader::advance).into())),
        ("AMediaExtractor_seekTo", seek),
        // Everything of a local file is there, and no stream is encrypted.
        ("AMediaExtractor_getCachedDuration", |_, _| Ok(-1i64 as u64)),
        ("AMediaExtractor_getPsshInfo", |_, _| Ok(0)),
        ("AMediaExtractor_getSampleCryptoInfo", |_, _| Ok(0)),
    ])
}
