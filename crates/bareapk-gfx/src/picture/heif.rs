//! Pictures in HEIF and AVIF files. Each one is a frame of a video, or a grid of frames.

use super::isobmff::{Coding, Container, grid};
use super::{Depth, FileFormat, PictureError, PictureInfo, Pixels, Raw, sequence};

/// A decoded frame: light, then blue and red, which can have fewer numbers.
struct Frame {
    planes: [Vec<u16>; 3],
    width: usize,
    height: usize,
    /// By how much blue and red are smaller, as powers of two. `None` for shades of gray.
    small: Option<(u32, u32)>,
    depth: u8,
    coding: Option<Coding>,
}

fn hevc(record: &[u8], data: &[u8]) -> Result<Frame, String> {
    use rust_h265::{DecodeLimits, Decoder, PixelData, parse_hvcc, parse_nal};
    const LIMITS: DecodeLimits =
        DecodeLimits { max_picture_pixels: 1 << 27, max_picture_memory_bytes: 1 << 31 };
    let text = |e: rust_h265::DecodeError| e.to_string();
    let mut decoder = Decoder::with_limits(LIMITS).with_threads(1);
    let short = || "the record of the decoder is too short".to_string();
    let length = record.get(21).ok_or_else(short)? & 3;
    let mut at = 23;
    let mut coding = None;
    let number = |at: usize| {
        let pair = record.get(at..at + 2).ok_or_else(short)?;
        Ok::<usize, String>(usize::from(u16::from_be_bytes([pair[0], pair[1]])))
    };
    for _ in 0..*record.get(22).ok_or_else(short)? {
        let count = number(at + 1)?;
        at += 3;
        for _ in 0..count {
            let size = number(at)?;
            let unit = record.get(at + 2..at + 2 + size).ok_or_else(short)?;
            coding = coding.or_else(|| sequence::coding(unit));
            decoder.decode_nal(&parse_nal(unit).ok_or_else(short)?).map_err(text)?;
            at += 2 + size;
        }
    }
    let mut frame = None;
    for unit in parse_hvcc(data, length + 1) {
        frame = frame.or(decoder.decode_nal(&unit).map_err(text)?);
    }
    let frame = match frame {
        Some(frame) => frame,
        None => decoder.flush().ok_or("there is no frame")?,
    };
    let plane = |p: PixelData| match p {
        PixelData::U8(v) => v.into_iter().map(u16::from).collect(),
        PixelData::U16(v) => v,
    };
    Ok(Frame {
        planes: [plane(frame.y), plane(frame.u), plane(frame.v)],
        width: frame.width as usize,
        height: frame.height as usize,
        small: match frame.chroma_format_idc {
            0 => None,
            1 => Some((1, 1)),
            2 => Some((1, 0)),
            _ => Some((0, 0)),
        },
        depth: frame.bit_depth,
        coding: Some(coding.unwrap_or(VIDEO)),
    })
}

fn av1(record: &[u8], data: &[u8]) -> Result<Frame, String> {
    use gamut_av1::Av1Decoder;
    let decoder = Av1Decoder::new();
    // The head of the sequence is in the data of the frame, or only in the record.
    let whole;
    let data = match decoder.inspect(data) {
        Ok(_) => data,
        Err(_) => {
            whole = [record.get(4..).unwrap_or_default(), data].concat();
            &whole
        }
    };
    let color = decoder.inspect(data).map_err(|e| e.to_string())?.sequence.color;
    let frame = decoder.decode16(data).map_err(|e| e.to_string())?;
    let sizes = frame.plane_extents();
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    let shift = |whole: usize, part: u32| u32::from((part as usize) < whole);
    let small = (sizes[1].0 > 0).then(|| (shift(width, sizes[1].0), shift(height, sizes[1].1)));
    Ok(Frame {
        planes: frame.planes().map(<[u16]>::to_vec),
        width,
        height,
        small,
        depth: frame.bit_depth() as u8,
        coding: Some(Coding { matrix: color.cicp.matrix_coefficients, full: color.cicp.full_range }),
    })
}

/// All frames of a picture.
struct Tiles {
    /// How many frames are next to each other.
    columns: usize,
    /// Width and height of the whole.
    size: (u32, u32),
    /// Row after row. Not empty.
    frames: Vec<Frame>,
}

impl Container<'_> {
    fn frame(&self, item: u32) -> Result<Frame, String> {
        let data = self.data(item).ok_or("a part of the picture is missing")?;
        if let Some(record) = self.property(item, b"hvcC") {
            return hevc(record, &data);
        }
        match self.property(item, b"av1C") {
            Some(record) => av1(record, &data),
            None => Err("the picture has no known coding".into()),
        }
    }

    fn tiles(&self, item: u32) -> Result<Tiles, String> {
        if self.kind(item) != Some(*b"grid") {
            let frame = self.frame(item)?;
            let size = self.size(item).unwrap_or((frame.width as u32, frame.height as u32));
            return Ok(Tiles { columns: 1, size, frames: vec![frame] });
        }
        let form = self.data(item).and_then(|d| grid(&d)).ok_or("the grid is broken")?;
        let (columns, rows, width, height) = form;
        let parts = self.parts(item);
        if parts.len() != (columns * rows) as usize {
            return Err("the grid has the wrong count of parts".into());
        }
        Ok(Tiles { columns: columns as usize, size: (width, height), frames: decode_all(self, parts)? })
    }
}

/// Decodes the parts of a grid on all processors.
fn decode_all(file: &Container<'_>, parts: &[u32]) -> Result<Vec<Frame>, String> {
    let threads = if cfg!(target_family = "wasm") {
        1
    } else {
        std::thread::available_parallelism().map_or(1, usize::from).min(8)
    };
    if threads == 1 || parts.len() == 1 {
        return parts.iter().map(|p| file.frame(*p)).collect();
    }
    let run = |list: &[u32]| list.iter().map(|p| file.frame(*p)).collect::<Result<Vec<_>, _>>();
    std::thread::scope(|scope| {
        let chunks = parts.chunks(parts.len().div_ceil(threads));
        let work: Vec<_> = chunks.map(|list| scope.spawn(move || run(list))).collect();
        let mut all = Vec::with_capacity(parts.len());
        for one in work {
            all.extend(one.join().map_err(|_| "a part of the picture cannot be decoded")??);
        }
        Ok(all)
    })
}

/// Numbers of a frame as red, green and blue from zero to one.
struct Decoder {
    /// Black, and the steps from there to white, for light and for colours.
    black: f32,
    light: f32,
    middle: f32,
    color: f32,
    /// Shares of red and blue in the light. `None` when the planes are green, blue and red.
    shares: Option<(f32, f32)>,
}

impl Decoder {
    fn new(depth: u8, coding: Coding) -> Decoder {
        let one = f32::from(1u16 << (depth - 8));
        let most = f32::from(((1u32 << depth) - 1) as u16);
        let shares = match coding.matrix {
            0 => None,
            1 => Some((0.2126, 0.0722)),
            9 | 10 => Some((0.2627, 0.0593)),
            _ => Some((0.299, 0.114)),
        };
        let middle = 128.0 * one;
        if coding.full {
            Decoder { black: 0.0, light: 1.0 / most, middle, color: 1.0 / most, shares }
        } else {
            Decoder {
                black: 16.0 * one,
                light: 1.0 / (219.0 * one),
                middle,
                color: 1.0 / (224.0 * one),
                shares,
            }
        }
    }

    fn light(&self, y: u16) -> f32 {
        ((f32::from(y) - self.black) * self.light).clamp(0.0, 1.0)
    }

    fn rgb(&self, y: u16, u: u16, v: u16) -> [f32; 3] {
        let Some((red, blue)) = self.shares else { return [self.light(v), self.light(y), self.light(u)] };
        let light = (f32::from(y) - self.black) * self.light;
        let (u, v) = ((f32::from(u) - self.middle) * self.color, (f32::from(v) - self.middle) * self.color);
        let (r, b) = (light + 2.0 * (1.0 - red) * v, light + 2.0 * (1.0 - blue) * u);
        let g = (light - red * r - blue * b) / (1.0 - red - blue);
        [r, g, b].map(|c| c.clamp(0.0, 1.0))
    }
}

/// Calls `f` with each place of the whole picture, the frame there, and the place in the frame.
fn each_pixel(tiles: &Tiles, mut f: impl FnMut(usize, &Frame, usize, usize)) {
    let Tiles { columns, size, frames } = tiles;
    let (width, height) = (size.0 as usize, size.1 as usize);
    let (tile_w, tile_h) = (frames[0].width.max(1), frames[0].height.max(1));
    for (i, frame) in frames.iter().enumerate() {
        let (left, top) = (i % columns * tile_w, i / columns * tile_h);
        for y in 0..frame.height.min(height.saturating_sub(top)) {
            for x in 0..frame.width.min(width.saturating_sub(left)) {
                f((top + y) * width + left + x, frame, x, y);
            }
        }
    }
}

/// What holds for frames that say nothing: the range of videos, and the numbers of small ones, as parts of a grid are.
const VIDEO: Coding = Coding { matrix: 6, full: false };

pub(super) fn info(b: &[u8], format: FileFormat) -> Result<PictureInfo, PictureError> {
    let broken = |text: &str| PictureError::Broken(format, text.into());
    let file = Container::open(b).ok_or_else(|| broken("there is no main picture"))?;
    let (width, height) = file.size(file.main).ok_or_else(|| broken("the picture has no size"))?;
    let first = file.parts(file.main).first().copied().unwrap_or(file.main);
    Ok(PictureInfo {
        format,
        width,
        height,
        has_alpha: file.alpha(file.main).is_some(),
        depth: if file.depth(first) > 8 { Depth::Ten } else { Depth::Eight },
        gray: false,
        space: file.space(file.main),
        animated: false,
    })
}

pub(super) fn decode(b: &[u8], format: FileFormat) -> Result<Raw, PictureError> {
    let broken = |text: String| PictureError::Broken(format, text);
    let file = Container::open(b).ok_or_else(|| broken("there is no main picture".into()))?;
    let picture = file.tiles(file.main).map_err(broken)?;
    let (width, height) = picture.size;
    let count = width as usize * height as usize;
    // Each part must hold what it says, because places in it are computed from its size.
    let fits = |f: &Frame| {
        let small = |v: usize, by: u32| v.div_ceil(1 << by);
        let colors = f.small.map_or(0, |(x, y)| small(f.width, x) * small(f.height, y));
        f.planes[0].len() >= f.width * f.height && f.planes[1].len() >= colors && f.planes[2].len() >= colors
    };
    if count == 0 || picture.frames.is_empty() || !picture.frames.iter().all(fits) {
        return Err(broken("the frame has no pixels".into()));
    }
    let coding = file.coding(file.main).or(picture.frames[0].coding).unwrap_or(VIDEO);
    let depth = picture.frames[0].depth.clamp(8, 16);
    let to_rgb = Decoder::new(depth, coding);
    let color = |f: &Frame, x: usize, y: usize| {
        let light = f.planes[0][y * f.width + x];
        match f.small {
            None => [to_rgb.light(light); 3],
            Some((by_x, by_y)) => {
                let at = (y >> by_y) * f.width.div_ceil(1 << by_x) + (x >> by_x);
                to_rgb.rgb(light, f.planes[1][at], f.planes[2][at])
            }
        }
    };
    let alpha =
        file.alpha(file.main).map(|id| file.tiles(id).map(|p| (id, p))).transpose().map_err(broken)?;
    let has_alpha = alpha.is_some();
    let is_deep = depth > 8;
    let mut bytes = vec![255u8; if is_deep { 0 } else { count * 4 }];
    let mut words = vec![u16::MAX; if is_deep { count * 4 } else { 0 }];
    each_pixel(&picture, |at, f, x, y| {
        let rgb = color(f, x, y);
        if is_deep {
            words[at * 4..at * 4 + 3].copy_from_slice(&rgb.map(|v| (v * 65535.0).round() as u16));
        } else {
            bytes[at * 4..at * 4 + 3].copy_from_slice(&rgb.map(|v| (v * 255.0).round() as u8));
        }
    });
    if let Some((id, alpha)) = alpha.filter(|(_, p)| p.size == picture.size && p.frames.iter().all(fits)) {
        let coding = file.coding(id).or(alpha.frames[0].coding).unwrap_or(VIDEO);
        let to_alpha = Decoder::new(alpha.frames[0].depth.clamp(8, 16), coding);
        each_pixel(&alpha, |at, f, x, y| {
            let v = to_alpha.light(f.planes[0][y * f.width + x]);
            if is_deep {
                words[at * 4 + 3] = (v * 65535.0).round() as u16;
            } else {
                bytes[at * 4 + 3] = (v * 255.0).round() as u8;
            }
        });
    }
    let pixels = if is_deep { Pixels::Words(words) } else { Pixels::Bytes(bytes) };
    Ok(Raw { width, height, pixels, has_alpha, space: file.space(file.main), flaw: None })
}
