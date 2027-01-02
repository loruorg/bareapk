//! A film as the view of a camera. It runs at its own speed from the moment at which the camera opens, and begins again at its end.

use std::fs::File;
use std::io::{self, Read, Seek as _, SeekFrom};
use std::sync::Arc;

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_media::codec::{Codec, Picture, PictureDecoder, picture_decoder};
use bareapk_media::container::{Container, Result, Seek, Source, Track, open};
use parking_lot::Mutex;

/// A file of this computer.
struct Bytes {
    file: Mutex<File>,
    size: u64,
}

impl Source for Bytes {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        let mut file = self.file.lock();
        file.seek(SeekFrom::Start(at))?;
        file.read(out)
    }

    fn size(&self) -> Option<u64> {
        Some(self.size)
    }
}

pub(super) struct Film {
    file: Box<dyn Container>,
    /// The number of its stream with pictures.
    stream: usize,
    decoder: Box<dyn PictureDecoder>,
    /// Pictures that the decoder has made before they are due, the last one first.
    ready: Vec<Picture>,
    is_over: bool,
    /// The moment at which its time was 0, in microseconds of the clock of the system. None before the first picture.
    began: Option<i64>,
}

/// A decoder that knows what the stream says before its first picture.
fn decoder_of(track: &Track) -> Result<Box<dyn PictureDecoder>> {
    let codec = track.codec.unwrap_or(Codec::H264);
    let mut decoder = picture_decoder(codec)?;
    if codec != Codec::Av1 {
        for part in &track.config {
            decoder.decode(part, 0, &mut Vec::new())?;
        }
    }
    Ok(decoder)
}

impl Film {
    /// None for a file that is no film.
    pub fn open(path: &str) -> std::result::Result<Option<Self>, String> {
        let file = File::open(path).and_then(|file| Ok((file.metadata()?.len(), file)));
        let (size, file) = file.map_err(|error| format!("cannot read {path}: {error}"))?;
        let Ok(file) = open(Arc::new(Bytes { file: Mutex::new(file), size })) else { return Ok(None) };
        let Some(stream) = file.tracks().iter().position(|track| track.picture.is_some()) else {
            return Ok(None);
        };
        let track = &file.tracks()[stream];
        if track.codec.is_none() {
            return Err(format!("{path} has pictures of the type {}, which BareAPK cannot read", track.mime));
        }
        let decoder = decoder_of(track).map_err(|error| format!("{path}: {error}"))?;
        Ok(Some(Self { file, stream, decoder, ready: Vec::new(), is_over: false, began: None }))
    }

    /// By how many degrees to the right its pictures must be turned.
    pub fn turned(&self) -> i32 {
        self.file.tracks()[self.stream].picture.map_or(0, |picture| picture.rotation as i32)
    }

    /// The time of the next picture. None at the end.
    fn next(&mut self) -> Result<Option<i64>> {
        loop {
            if let Some(picture) = self.ready.last() {
                return Ok(Some(picture.time));
            }
            if self.is_over {
                return Ok(None);
            }
            match self.file.read(self.stream)? {
                Some(packet) => self.decoder.decode(&packet.data, packet.time, &mut self.ready)?,
                None => {
                    self.is_over = true;
                    self.decoder.finish(&mut self.ready)?;
                }
            }
            self.ready.reverse();
        }
    }

    fn rewind(&mut self) -> Result<()> {
        self.file.seek(self.stream, 0, Seek::Before)?;
        self.decoder = decoder_of(&self.file.tracks()[self.stream])?;
        (self.is_over, self.began) = (false, None);
        Ok(())
    }

    /// The picture that is due at a time of the clock of the system, in nanoseconds. None when that is still the one before.
    pub fn at(&mut self, now: i64) -> Result<Option<Bitmap>> {
        /// What a computer decodes at most for one picture of the camera.
        const MOST: usize = 8;
        let now = now / 1000;
        let mut due: Option<Picture> = None;
        for _ in 0..MOST {
            let Some(time) = self.next()? else {
                if due.is_some() {
                    break;
                }
                self.rewind()?;
                continue;
            };
            let began = *self.began.get_or_insert(now - time);
            if time > now - began {
                return Ok(due.and_then(|picture| self.bitmap(picture)));
            }
            due = self.ready.pop();
        }
        // A computer that is too slow shows the film slower. Otherwise it would decode more and more for each picture.
        if let Some(picture) = &due {
            self.began = Some(now - picture.time);
        }
        Ok(due.and_then(|picture| self.bitmap(picture)))
    }

    fn bitmap(&self, mut picture: Picture) -> Option<Bitmap> {
        let facts = self.file.tracks()[self.stream].picture.unwrap_or_default();
        picture.colors = facts.colors.unwrap_or(picture.colors);
        let size = ImageInfo::rgba(picture.width as u32, picture.height as u32);
        let bitmap = Bitmap::new(ImageInfo { alpha: AlphaType::Opaque, ..size })?;
        let stride = bitmap.stride();
        picture.to_rgba(bitmap.write().bytes_mut(), stride);
        Some(bitmap)
    }
}
