//! Films of the screen, for `screenrecord`.

use std::sync::Arc;

use bareapk_media::codec::Codec;
use bareapk_media::codec::film::{Film as Shape, PictureEncoder};
use bareapk_media::container::write::Output;
use bareapk_media::container::{Pictures, Track};
use bareapk_os::{Fd, Os};
use bareapk_shell::{Film, FilmSize};

use super::images::to_planar;
use super::muxer;
use crate::natives::view::scale::scaled;
use crate::natives::view::surface::Frame;
use crate::screen::Picture;

/// Pictures in a second, for the encoder. The real times are in the file.
const RATE: f32 = 20.0;
/// Seconds between two pictures that stand for themselves.
const KEY_EVERY: f32 = 2.0;
/// `MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4`.
const MP4: i32 = 0;

struct ScreenFilm {
    encoder: PictureEncoder,
    /// The file with the number of its stream. Without it the pictures go to the caller.
    file: Option<(Box<dyn Output>, usize)>,
    has_begun: bool,
}

/// Begins a film. The file stays with the caller.
pub(crate) fn begin(os: &Arc<Os>, size: FilmSize, file: Option<Fd>) -> Result<Box<dyn Film>, String> {
    let (width, height) = (size.width as usize, size.height as usize);
    let shape = Shape { width, height, bits: size.bits, rate: RATE, key_every: KEY_EVERY };
    let encoder = PictureEncoder::new(Codec::H264, shape).map_err(|e| e.to_string())?;
    let file = match file {
        None => None,
        Some(fd) => {
            let mut out = muxer::begin(os, fd, MP4).map_err(|_| "the file cannot be written".to_owned())?;
            let track = Track {
                codec: Some(Codec::H264),
                mime: Codec::H264.mime().to_owned(),
                config: encoder.config(),
                bit_rate: Some(size.bits),
                picture: Some(Pictures { width, height, ..Pictures::default() }),
                ..Track::default()
            };
            let number = out.add(track).map_err(|e| e.to_string())?;
            Some((out, number))
        }
    };
    Ok(Box::new(ScreenFilm { encoder, file, has_begun: false }))
}

/// The picture in the middle of a film with another form, for example after the device was turned.
fn framed(from: Picture, width: u32, height: u32) -> Picture {
    let part = (f64::from(width) / f64::from(from.width)).min(f64::from(height) / f64::from(from.height));
    let fit = |length: u32, most: u32| ((f64::from(length) * part).round() as u32).clamp(1, most);
    let (w, h) = (fit(from.width, width), fit(from.height, height));
    let inner = if (w, h) == (from.width, from.height) { from } else { scaled(&from, w, h) };
    if (w, h) == (width, height) {
        return inner;
    }
    let mut pixels = [0u8, 0, 0, 255].repeat(width as usize * height as usize);
    let (left, top) = (((width - w) / 2) as usize, ((height - h) / 2) as usize);
    let (row, whole) = (w as usize * 4, width as usize * 4);
    for (y, line) in inner.pixels.chunks_exact(row).enumerate() {
        let at = (top + y) * whole + left * 4;
        pixels[at..at + row].copy_from_slice(line);
    }
    Picture { width, height, pixels }
}

impl Film for ScreenFilm {
    fn add(&mut self, width: u32, height: u32, pixels: Vec<u8>, time: i64) -> Result<Vec<u8>, String> {
        if width == 0 || height == 0 || pixels.len() != width as usize * height as usize * 4 {
            return Err(format!("a picture of {width}x{height} with {} bytes", pixels.len()));
        }
        let shape = *self.encoder.film();
        let picture = framed(Picture { width, height, pixels }, shape.width as u32, shape.height as u32);
        let picture = to_planar(&Frame::Pixels(Arc::new(picture), None), shape.width, shape.height);
        let drawn = self.encoder.encode(&picture).map_err(|e| e.to_string())?;
        let is_first = !std::mem::replace(&mut self.has_begun, true);
        match &mut self.file {
            Some((file, track)) => {
                file.write(*track, &drawn.data, time, drawn.key).map_err(|e| e.to_string())?;
                Ok(Vec::new())
            }
            // Whoever reads the stream alone finds the headers at its start.
            None if is_first => Ok([self.encoder.config().concat(), drawn.data].concat()),
            None => Ok(drawn.data),
        }
    }

    fn finish(self: Box<Self>) -> Result<(), String> {
        match self.file {
            Some((file, _)) if self.has_begun => file.finish().map_err(|e| e.to_string()),
            Some(_) => Err("the app has drawn nothing".into()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turned_picture_has_black_bars() {
        let wide = Picture { width: 8, height: 4, pixels: vec![255; 8 * 4 * 4] };
        let tall = framed(wide, 4, 8);
        let row = |y: usize| &tall.pixels[y * 16..y * 16 + 4];
        assert_eq!((tall.width, tall.height, tall.pixels.len()), (4, 8, 128));
        assert_eq!([row(0), row(2), row(3), row(4), row(5)].map(|p| p[0]), [0, 0, 255, 255, 0]);
        assert_eq!(row(7), [0, 0, 0, 255]);
    }
}
