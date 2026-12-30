//! Pictures that move: GIF and WebP.

use std::io::Cursor;

use super::{FileFormat, PictureError, PictureInfo, Pixels, Raw, formats};
use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::color::ColorSpace;

fn broken(f: FileFormat, e: impl ToString) -> PictureError {
    PictureError::Broken(f, e.to_string())
}

/// One picture of an animation, complete.
#[derive(Clone, Debug)]
pub struct Frame {
    pub bitmap: Bitmap,
    pub millis: u32,
}

enum Source {
    Gif(Box<Gif>),
    Webp { decoder: Box<image_webp::WebPDecoder<Cursor<Vec<u8>>>>, left: u32 },
}

/// Decodes frames one after the other.
pub struct Animation {
    source: Source,
    bytes: std::sync::Arc<[u8]>,
    width: u32,
    height: u32,
    /// How often it runs after the first time. `None` is without end.
    pub repeats: Option<u32>,
    pub frames: u32,
    space: ColorSpace,
}

impl Animation {
    /// Works for every GIF file and for WebP files that move.
    pub fn new(bytes: &[u8]) -> Result<Animation, PictureError> {
        let shared: std::sync::Arc<[u8]> = bytes.into();
        match FileFormat::detect(bytes) {
            Some(FileFormat::Gif) => {
                let (frames, repeats) = gif_frames(bytes)?;
                let g = Gif::new(&shared)?;
                let (width, height) = (g.width, g.height);
                Ok(Animation {
                    source: Source::Gif(Box::new(g)),
                    bytes: shared,
                    width,
                    height,
                    repeats,
                    frames,
                    space: ColorSpace::SRGB,
                })
            }
            Some(FileFormat::Webp) => {
                let mut d = formats::webp_decoder(bytes)?;
                let (width, height) = d.dimensions();
                let repeats = match d.loop_count() {
                    image_webp::LoopCount::Forever => None,
                    image_webp::LoopCount::Times(n) => Some(u32::from(n.get()) - 1),
                };
                let frames = d.num_frames().max(1);
                let space = formats::webp_space(&mut d);
                let source = webp_source(&shared, frames)?;
                Ok(Animation { source, bytes: shared, width, height, repeats, frames, space })
            }
            Some(f) => Err(PictureError::Unsupported(f, "animation")),
            None => Err(PictureError::UnknownFormat),
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Starts again with the first frame.
    pub fn rewind(&mut self) -> Result<(), PictureError> {
        self.source = match &self.source {
            Source::Gif(_) => Source::Gif(Box::new(Gif::new(&self.bytes)?)),
            Source::Webp { .. } => webp_source(&self.bytes, self.frames)?,
        };
        Ok(())
    }

    /// The next frame, or `None` after the last one. A broken frame ends the animation.
    pub fn next_frame(&mut self) -> Option<Frame> {
        let info = ImageInfo {
            alpha: AlphaType::Unpremultiplied,
            space: self.space,
            ..ImageInfo::rgba(self.width, self.height)
        };
        let (pixels, millis) = match &mut self.source {
            Source::Gif(g) => g.next()?,
            Source::Webp { decoder, left } => {
                *left = left.checked_sub(1)?;
                let mut buffer = vec![0; decoder.output_buffer_size()?];
                let millis = decoder.read_frame(&mut buffer).ok()?;
                if !decoder.has_alpha() {
                    buffer = buffer.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                }
                (buffer, millis)
            }
        };
        let straight = Bitmap::from_bytes(info, &pixels)?;
        let bitmap = straight.converted(ImageInfo { alpha: AlphaType::Premultiplied, ..info })?;
        Some(Frame { bitmap, millis })
    }
}

fn webp_source(bytes: &std::sync::Arc<[u8]>, frames: u32) -> Result<Source, PictureError> {
    let mut decoder =
        image_webp::WebPDecoder::new(Cursor::new(bytes.to_vec())).map_err(|e| broken(FileFormat::Webp, e))?;
    decoder.set_memory_limit(1 << 31);
    Ok(Source::Webp { decoder: Box::new(decoder), left: frames })
}

fn gif_decoder(
    bytes: std::sync::Arc<[u8]>,
) -> Result<gif::Decoder<Cursor<std::sync::Arc<[u8]>>>, PictureError> {
    let mut o = gif::DecodeOptions::new();
    o.set_color_output(gif::ColorOutput::RGBA);
    o.allow_unknown_blocks(true);
    o.read_info(Cursor::new(bytes)).map_err(|e| broken(FileFormat::Gif, e))
}

/// Puts the frames of a GIF file together. Each one changes only a part.
struct Gif {
    decoder: gif::Decoder<Cursor<std::sync::Arc<[u8]>>>,
    width: u32,
    height: u32,
    canvas: Vec<u8>,
    /// What happens to the last frame before the next one is drawn.
    before: Option<Undo>,
}

enum Undo {
    Clear { x: usize, y: usize, w: usize, h: usize },
    Back(Vec<u8>),
}

impl Gif {
    fn new(bytes: &std::sync::Arc<[u8]>) -> Result<Gif, PictureError> {
        let decoder = gif_decoder(bytes.clone())?;
        let (width, height) = (u32::from(decoder.width()), u32::from(decoder.height()));
        let canvas = vec![0; width as usize * height as usize * 4];
        Ok(Gif { decoder, width, height, canvas, before: None })
    }

    fn next(&mut self) -> Option<(Vec<u8>, u32)> {
        let f = self.decoder.read_next_frame().ok()??;
        let stride = self.width as usize * 4;
        match self.before.take() {
            Some(Undo::Clear { x, y, w, h }) => {
                for row in self.canvas.chunks_exact_mut(stride).skip(y).take(h) {
                    let end = ((x + w) * 4).min(stride);
                    row[(x * 4).min(end)..end].fill(0);
                }
            }
            Some(Undo::Back(old)) => self.canvas = old,
            None => {}
        }
        let (x, y) = (f.left as usize, f.top as usize);
        let (w, h) = (f.width as usize, f.height as usize);
        self.before = match f.dispose {
            gif::DisposalMethod::Background => Some(Undo::Clear { x, y, w, h }),
            gif::DisposalMethod::Previous => Some(Undo::Back(self.canvas.clone())),
            _ => None,
        };
        for (row, src) in
            self.canvas.chunks_exact_mut(stride).skip(y).zip(f.buffer.chunks_exact((w * 4).max(1)))
        {
            let (to, _) = row.as_chunks_mut::<4>();
            for (t, s) in to.iter_mut().skip(x).zip(src.as_chunks::<4>().0) {
                if s[3] != 0 {
                    *t = *s;
                }
            }
        }
        // Browsers and Android show very short frames longer.
        let millis = u32::from(f.delay) * 10;
        Some((self.canvas.clone(), if millis <= 10 { 100 } else { millis }))
    }
}

/// The count of frames and how often they repeat.
fn gif_frames(bytes: &[u8]) -> Result<(u32, Option<u32>), PictureError> {
    let mut o = gif::DecodeOptions::new();
    o.skip_frame_decoding(true);
    o.allow_unknown_blocks(true);
    let mut d = o.read_info(Cursor::new(bytes)).map_err(|e| broken(FileFormat::Gif, e))?;
    let mut n = 0;
    while let Ok(Some(_)) = d.next_frame_info() {
        n += 1;
    }
    let repeats = match d.repeat() {
        gif::Repeat::Infinite => None,
        gif::Repeat::Finite(n) => Some(u32::from(n)),
    };
    Ok((n.max(1), repeats))
}

pub(super) fn gif_info(bytes: &[u8]) -> Result<PictureInfo, PictureError> {
    let d = gif_decoder(bytes.into())?;
    let (width, height) = (u32::from(d.width()), u32::from(d.height()));
    let (frames, _) = gif_frames(bytes)?;
    Ok(PictureInfo {
        format: FileFormat::Gif,
        width,
        height,
        has_alpha: true,
        deep: false,
        gray: false,
        space: ColorSpace::SRGB,
        animated: frames > 1,
    })
}

pub(super) fn gif_first(bytes: &[u8]) -> Result<Raw, PictureError> {
    let mut g = Gif::new(&bytes.into())?;
    let (pixels, _) = g.next().ok_or_else(|| broken(FileFormat::Gif, "no frame"))?;
    let has_alpha = pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
    Ok(Raw {
        width: g.width,
        height: g.height,
        pixels: Pixels::Bytes(pixels),
        has_alpha,
        space: ColorSpace::SRGB,
    })
}
