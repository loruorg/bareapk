//! `android.media.MediaMetadataRetriever`: facts about a file, its cover, and single pictures of a video.

use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::picture::{EncodeFormat, encode};
use bareapk_media::codec::{Codec, Picture as Decoded, picture_decoder};
use bareapk_media::container::{Container, Result as Media, Seek, Source, open};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::source::{Callback, Download, File, headers};
use super::{picture_to_bitmap, screen};
use crate::dates::date_of;
use crate::natives::view::scale::scaled;
use crate::screen::Picture;

const CLASS: &str = "android/media/MediaMetadataRetriever";
const CONTEXT: &str = "mNativeContext";

#[derive(Default)]
struct Retriever(Mutex<Option<Box<dyn Container>>>);

type R = Peer<Retriever>;

fn retriever(env: &Env, this: Ref) -> Result<R, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("No retriever available"))
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(r) = Peer::<Retriever>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        let file = r.0.lock().take();
        drop(file);
        r.free();
    }
    Ok(())
}

fn set(env: &Env, this: Ref, source: Arc<dyn Source>) -> Result<(), Thrown> {
    let r = retriever(env, this)?;
    let opened = env.blocking(|| open(source));
    match opened {
        Ok(file) => {
            *r.0.lock() = Some(file);
            Ok(())
        }
        Err(_) => Err(env.throw("java/lang/RuntimeException", "setDataSource failed: status = 0x80000000")),
    }
}

fn set_file(env: &Env, this: Ref, descriptor: Ref, start: i64, size: i64) -> Result<(), Thrown> {
    let bad = |text: &str| env.throw("java/lang/IllegalArgumentException", text);
    if descriptor.is_null() || start < 0 || size < 0 {
        return Err(bad("Invalid file descriptor"));
    }
    let fd = env.field::<i32>(descriptor, "descriptor")?;
    let file = File::new(env.vm().os(), fd, start, size).map_err(|_| bad("Invalid file descriptor"))?;
    set(env, this, Arc::new(file))
}

fn set_callback(env: &Env, this: Ref, object: Ref) -> Result<(), Thrown> {
    if object.is_null() {
        return Err(env.throw("java/lang/IllegalArgumentException", ""));
    }
    set(env, this, Arc::new(Callback::new(env, object)?))
}

fn set_address(
    env: &Env,
    this: Ref,
    service: Ref,
    address: String,
    keys: Ref,
    values: Ref,
) -> Result<(), Thrown> {
    if service.is_null() {
        return Err(env.throw("java/lang/RuntimeException", "setDataSource failed: status = 0x80000000"));
    }
    let mut download = Download::new(env, service, &address, &headers(env, keys, values)?)?;
    let begun = env.blocking(|| download.begin());
    if begun.is_err() {
        return Err(env.throw("java/lang/RuntimeException", "setDataSource failed: status = 0x80000000"));
    }
    set(env, this, Arc::new(download))
}

/// A time in seconds as `20240229T101500.000Z`.
fn written(time: i64) -> String {
    let ((year, month, day), of_day) = (date_of(time.div_euclid(86_400)), time.rem_euclid(86_400));
    let (hour, minute, second) = (of_day / 3600, of_day / 60 % 60, of_day % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}.000Z")
}

/// `METADATA_KEY_*`.
fn fact(file: &dyn Container, key: i32) -> Option<String> {
    let (tags, tracks) = (file.tags(), file.tracks());
    let sound = tracks.iter().find(|t| t.sound.is_some());
    let video = tracks.iter().find(|t| t.picture.is_some());
    let picture = video.and_then(|t| t.picture);
    let yes = |v: bool| v.then(|| "yes".to_owned());
    match key {
        0 | 14 => tags.track_number,
        1 => tags.album,
        2 => tags.artist,
        3 | 11 => tags.artist,
        4 => tags.composer,
        5 => tags.made.map(written).or(tags.date),
        8 => tags.date,
        6 => tags.genre,
        7 => tags.title,
        9 => tracks.iter().filter_map(|t| t.duration).max().map(|d| (d / 1000).to_string()),
        10 => Some(tracks.len().to_string()),
        12 => Some(file.mime().to_owned()),
        13 => tags.album_artist,
        16 => yes(sound.is_some()),
        17 => yes(video.is_some()),
        18 => picture.map(|p| p.width.to_string()),
        19 => picture.map(|p| p.height.to_string()),
        20 => {
            let sum: u64 = tracks.iter().filter_map(|t| t.bit_rate).map(u64::from).sum();
            (sum > 0).then(|| sum.to_string())
        }
        23 => tags.location,
        24 => picture.map(|p| p.rotation.to_string()),
        25 => None,
        32 => picture
            .zip(video)
            .and_then(|(p, t)| Some((f64::from(p.rate?) * t.duration? as f64 / 1e6).round().to_string())),
        35 => picture.and_then(|p| p.colors).map(|c| match c.primaries {
            9 => "6".into(),
            1 => "1".into(),
            5 => "2".into(),
            _ => "4".into(),
        }),
        38 => sound.and_then(|t| t.sound).map(|s| s.rate.to_string()),
        39 => sound.and_then(|t| t.sound).filter(|s| s.bits > 0).map(|s| s.bits.to_string()),
        _ => None,
    }
    .filter(|t| !t.is_empty())
}

/// The stream with pictures that can be decoded.
fn film(file: &dyn Container) -> Option<usize> {
    file.tracks().iter().position(|t| t.picture.is_some() && t.codec.is_some())
}

/// Decodes the pictures from the present place on, in the order in which they are shown, until `take` has enough.
fn decode(file: &mut dyn Container, n: usize, mut take: impl FnMut(Decoded) -> bool) -> Media<()> {
    let stream = file.tracks()[n].clone();
    let codec = stream.codec.unwrap_or(Codec::H264);
    let mut decoder = picture_decoder(codec)?;
    let mut out = Vec::new();
    if codec != Codec::Av1 {
        for part in &stream.config {
            decoder.decode(part, 0, &mut out)?;
        }
    }
    let colors = stream.picture.unwrap_or_default().colors;
    loop {
        let packet = file.read(n)?;
        let over = packet.is_none();
        match packet {
            Some(p) => decoder.decode(&p.data, p.time, &mut out)?,
            None => decoder.finish(&mut out)?,
        }
        for mut p in out.drain(..) {
            p.colors = colors.unwrap_or(p.colors);
            if take(p) {
                return Ok(());
            }
        }
        if over {
            return Ok(());
        }
    }
}

/// Degrees by which pictures must be turned.
fn turn(file: &dyn Container, n: usize) -> u32 {
    file.tracks()[n].picture.unwrap_or_default().rotation
}

/// The picture that is shown at a time, or the one with a start for the decoder that is nearest.
fn picture_at(file: &mut dyn Container, time: i64, how: Seek, exact: bool) -> Media<Option<(Decoded, u32)>> {
    let Some(n) = film(file) else { return Ok(None) };
    if file.seek(n, time.max(0), how)?.is_none() {
        file.seek(n, 0, Seek::Before)?;
    }
    let mut best = None;
    decode(file, n, |p| {
        let late = exact && p.time > time;
        if !late || best.is_none() {
            best = Some(p);
        }
        late || !exact
    })?;
    Ok(best.map(|p| (p, turn(file, n))))
}

/// Pictures by their numbers. Only the start of a film has a known number, so it is decoded from there.
fn pictures_from(file: &mut dyn Container, first: usize, count: usize) -> Media<Vec<(Decoded, u32)>> {
    let Some(n) = film(file) else { return Ok(Vec::new()) };
    file.seek(n, 0, Seek::Before)?;
    let (mut number, mut all) = (0, Vec::new());
    decode(file, n, |p| {
        if number >= first {
            all.push(p);
        }
        number += 1;
        all.len() >= count
    })?;
    let turned = turn(file, n);
    Ok(all.into_iter().map(|p| (p, turned)).collect())
}

fn frames(env: &Env, this: Ref, first: i32, count: i32, _params: Ref) -> Result<Ref, Thrown> {
    let r = retriever(env, this)?;
    let (first, count) = (first.max(0) as usize, count.max(1) as usize);
    let found = env.blocking(|| match &mut *r.0.lock() {
        Some(file) => on_own_stack(|| pictures_from(&mut **file, first, count)),
        None => Ok(Vec::new()),
    });
    let list = env.new_object("java/util/ArrayList", "()V", ())?;
    for (picture, turned) in found.unwrap_or_default() {
        let bitmap = picture_to_bitmap(env, screen::to_picture(&picture, turned))?;
        env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (bitmap,))?;
    }
    Ok(list)
}

fn frame(
    env: &Env,
    this: Ref,
    time: i64,
    option: i32,
    width: i32,
    height: i32,
    _params: Ref,
) -> Result<Ref, Thrown> {
    let r = retriever(env, this)?;
    // `OPTION_PREVIOUS_SYNC`, `NEXT_SYNC`, `CLOSEST_SYNC` and `CLOSEST`.
    let (how, exact) = match option {
        0 => (Seek::Before, false),
        1 => (Seek::After, false),
        2 => (Seek::Closest, false),
        _ => (Seek::Before, true),
    };
    let found = env.blocking(|| match &mut *r.0.lock() {
        // The decoders have a part of their numbers on the stack, more than a small thread has.
        Some(file) => on_own_stack(|| picture_at(&mut **file, time.max(0), how, exact)),
        None => Ok(None),
    });
    let Ok(Some((picture, turned))) = found else { return Ok(Ref::NULL) };
    let picture = screen::to_picture(&picture, turned);
    let picture = if width > 0 && height > 0 { fit(picture, width as u32, height as u32) } else { picture };
    picture_to_bitmap(env, picture)
}

fn on_own_stack<T: Send>(f: impl FnOnce() -> Media<T> + Send) -> Media<T> {
    std::thread::scope(|s| {
        let failed = || bareapk_media::codec::BadMedia("the decoder has failed".into());
        let thread = std::thread::Builder::new().name("video frame".into()).stack_size(8 << 20);
        thread.spawn_scoped(s, f).map_err(|_| failed())?.join().map_err(|_| failed())?
    })
}

/// Makes a picture smaller or larger until it fits, without another form.
fn fit(picture: Picture, width: u32, height: u32) -> Picture {
    let scale =
        f64::min(f64::from(width) / f64::from(picture.width), f64::from(height) / f64::from(picture.height));
    let size = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    let (w, h) = (size(picture.width), size(picture.height));
    scaled(&picture, w, h)
}

/// What a film shows in the middle, as a JPEG file whose sides are at most `largest`.
pub(crate) fn still(mut file: Box<dyn Container>, largest: u32) -> Option<Vec<u8>> {
    let middle = file.tracks().iter().filter_map(|t| t.duration).max().unwrap_or(0) / 2;
    let found = on_own_stack(|| picture_at(&mut *file, middle, Seek::Closest, false)).ok()?;
    let (picture, turned) = found?;
    let picture = screen::to_picture(&picture, turned);
    let is_large = picture.width.max(picture.height) > largest;
    let picture = if is_large { fit(picture, largest, largest) } else { picture };
    let bitmap = Bitmap::from_bytes(ImageInfo::rgba(picture.width, picture.height), &picture.pixels)?;
    let mut out = Vec::new();
    encode(&bitmap, EncodeFormat::Jpeg(90), &mut out).then_some(out)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("native_setup", "()V", |env: &Env, this: Ref| {
            env.set_field(this, CONTEXT, Peer::new(env, Retriever::default()).raw())
        })
        .method("native_finalize", "()V", release)
        .method("release", "()V", release)
        .method("_setDataSource", "(Ljava/io/FileDescriptor;JJ)V", set_file)
        .method("_setDataSource", "(Landroid/media/MediaDataSource;)V", set_callback)
        .method(
            "_setDataSource",
            "(Landroid/os/IBinder;Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;)V",
            set_address,
        )
        .method("nativeExtractMetadata", "(I)Ljava/lang/String;", |env: &Env, this: Ref, key: i32| {
            let r = retriever(env, this)?;
            let file = r.0.lock();
            Ok::<_, Thrown>(file.as_ref().and_then(|f| fact(&**f, key)))
        })
        .method("getEmbeddedPicture", "(I)[B", |env: &Env, this: Ref, _kind: i32| {
            let r = retriever(env, this)?;
            let cover = r.0.lock().as_ref().and_then(|f| f.tags().cover);
            cover.map_or(Ok(Ref::NULL), |c| env.new_array_from::<i8>(bytemuck::cast_slice(&c)))
        })
        .method(
            "_getFrameAtTime",
            "(JIIILandroid/media/MediaMetadataRetriever$BitmapParams;)Landroid/graphics/Bitmap;",
            frame,
        )
        .method(
            "_getFrameAtIndex",
            "(IILandroid/media/MediaMetadataRetriever$BitmapParams;)Ljava/util/List;",
            frames,
        );
}
