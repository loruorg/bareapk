//! Pictures that an app reads from a surface or writes to one, for `ImageReader` and `ImageWriter` in Java code and
//! `AImageReader` in machine code.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::picture::{EncodeFormat, encode};
use bareapk_media::codec::{Colors, Picture as Decoded, Plane as Samples};
use bareapk_os::Os;
use bareapk_os::user;
use bareapk_vm::Vm;
use parking_lot::Mutex;

use super::screen;
use crate::camera::exif::Note;
use crate::natives::view::scale::{Rows, scaled};
use crate::natives::view::surface::{Frame, Layer, Target};
use crate::screen::Picture;

/// Formats of the platform that a reader can have: `RGBA_8888`, `RGBX_8888`, `RGB_565`, `YUV_420_888`, and pixels that only
/// other surfaces and the graphics chip can read. And files from a camera.
const RGBA: i32 = 1;
const RGBX: i32 = 2;
const RGB_565: i32 = 4;
pub(crate) const YUV: i32 = 0x23;
pub(crate) const PRIVATE: i32 = 0x22;
pub(crate) const JPEG: i32 = 0x21;
/// How good the files are, from 0 to 100.
const QUALITY: u8 = 95;

/// Hears that there is a new picture.
type Tell = Box<dyn Fn() + Send + Sync>;

struct State {
    ready: VecDeque<Arc<Image>>,
    /// Pictures that the app has.
    taken: usize,
    tell: Option<Arc<Tell>>,
}

/// The pictures of one surface.
pub(crate) struct Images {
    pub format: i32,
    /// Most pictures that the app can have at once.
    pub most: usize,
    pub target: Target,
    state: Mutex<State>,
}

/// Why there is no picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Without {
    Pictures,
    Room,
}

impl Images {
    /// `None` when the session has ended.
    pub fn new(vm: &Arc<Vm>, width: i32, height: i32, format: i32, most: usize) -> Option<Arc<Images>> {
        let target = Target::new(vm, &Layer::new(vm, width, height))?;
        target.layer.format.store(format, Ordering::Relaxed);
        let state = Mutex::new(State { ready: VecDeque::new(), taken: 0, tell: None });
        let images = Arc::new(Images { format, most, target, state });
        let (own, vm) = (Arc::downgrade(&images), Arc::downgrade(vm));
        *images.target.layer.taker.lock() = Some(Arc::new(move |frame| {
            let (Some(images), Some(vm)) = (Weak::upgrade(&own), vm.upgrade()) else { return };
            if matches!(images.format, RGBA | RGBX | RGB_565 | YUV | PRIVATE | JPEG) {
                images.add(vm.os(), frame);
            } else {
                vm.note_missing(&format!("pictures with format {:#x} for an ImageReader", images.format));
            }
        }));
        Some(images)
    }

    pub fn set_listener(&self, tell: Option<Tell>) {
        self.state.lock().tell = tell.map(Arc::new);
    }

    fn add(&self, os: &Os, frame: Frame) {
        let time = frame.time().unwrap_or_else(|| os.monotonic_nanos());
        let tell = {
            let mut s = self.state.lock();
            // An app that is too slow misses the oldest ones.
            if s.ready.len() >= self.most {
                s.ready.pop_front();
            }
            let mut image = Image::new(frame, time, self.format);
            if self.format == JPEG {
                // A file can have its sides turned. An app hears the size that it has asked for.
                let (width, height) = self.target.size();
                image.size = (width as usize, height as usize);
                image.note = self.target.layer.note.lock().take();
            }
            s.ready.push_back(Arc::new(image));
            s.tell.clone()
        };
        if let Some(tell) = tell {
            tell();
        }
    }

    /// Gives the app the oldest picture that waits.
    pub fn take(&self) -> Result<Arc<Image>, Without> {
        let mut s = self.state.lock();
        if s.taken >= self.most {
            return Err(Without::Room);
        }
        let image = s.ready.pop_front().ok_or(Without::Pictures)?;
        s.taken += 1;
        Ok(image)
    }

    /// Gives the app the newest picture. The others are gone.
    pub fn take_last(&self) -> Result<Arc<Image>, Without> {
        let mut s = self.state.lock();
        if s.taken >= self.most {
            return Err(Without::Room);
        }
        let image = s.ready.pop_back().ok_or(Without::Pictures)?;
        s.ready.clear();
        s.taken += 1;
        Ok(image)
    }

    /// The app has given a picture back, or taken it for another surface. One picture counts once.
    pub fn give_back(&self, image: &Image) {
        if image.is_apart.swap(true, Ordering::Relaxed) {
            return;
        }
        let mut s = self.state.lock();
        s.taken = s.taken.saturating_sub(1);
    }

    /// The reader is closed. Whoever still draws draws for nobody.
    pub fn close(&self) {
        let mut s = self.state.lock();
        s.tell = None;
        s.ready.clear();
    }
}

/// A part of a picture in the memory that the app reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plane {
    pub address: u64,
    pub size: usize,
    /// Bytes to the next row and to the next pixel.
    pub row: usize,
    pub pixel: usize,
}

pub(crate) struct Image {
    size: (usize, usize),
    /// `None` when only the app has written into it.
    frame: Option<Frame>,
    /// In nanoseconds.
    pub time: i64,
    pub format: i32,
    /// The bytes in the form that the app wants. Made when it asks for them.
    memory: OnceLock<Vec<u8>>,
    /// What a camera says about it.
    note: Option<Note>,
    /// Its reader does not count it any more.
    is_apart: AtomicBool,
}

impl Image {
    fn new(frame: Frame, time: i64, format: i32) -> Image {
        let size = match &frame {
            Frame::Pixels(p, _) => (p.width as usize, p.height as usize),
            Frame::Decoded(p, _) => (p.width, p.height),
        };
        Image {
            size,
            frame: Some(frame),
            time,
            format,
            memory: OnceLock::new(),
            note: None,
            is_apart: AtomicBool::new(false),
        }
    }

    /// Black, for an app that draws it. `None` for a format that an app cannot write here.
    pub fn blank(format: i32, width: usize, height: usize) -> Option<Image> {
        let is_known = matches!(format, RGBA | RGBX | RGB_565 | YUV | PRIVATE);
        let (size, is_apart) = ((width, height), AtomicBool::new(true));
        is_known.then(|| Image {
            size,
            frame: None,
            time: 0,
            format,
            memory: OnceLock::new(),
            note: None,
            is_apart,
        })
    }

    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    /// Red, green, blue and how solid it is.
    pub fn pixels(&self) -> Arc<Picture> {
        match &self.frame {
            Some(Frame::Pixels(p, _)) => p.clone(),
            Some(Frame::Decoded(p, _)) => Arc::new(screen::to_picture(p, 0)),
            None => match self.written(0, Colors::default()) {
                Frame::Pixels(p, _) => p,
                Frame::Decoded(p, _) => Arc::new(screen::to_picture(&p, 0)),
            },
        }
    }

    fn make(&self) -> Vec<u8> {
        match (self.format, &self.frame) {
            (format, None) => vec![0; layout(format, self.size).iter().map(|p| p.size).sum()],
            (JPEG, Some(_)) => to_file(&self.pixels(), self.note.as_ref()),
            (YUV, Some(Frame::Decoded(p, _))) => p.to_planar(),
            (YUV, Some(Frame::Pixels(p, _))) => to_yuv(p),
            (RGB_565, _) => {
                let one = |p: &[u8; 4]| {
                    let v = u16::from(p[0] >> 3) << 11 | u16::from(p[1] >> 2) << 5 | u16::from(p[2] >> 3);
                    v.to_le_bytes()
                };
                self.pixels().pixels.as_chunks::<4>().0.iter().flat_map(one).collect()
            }
            _ => self.pixels().pixels.clone(),
        }
    }

    /// The parts of the picture. A picture for the graphics chip has none.
    pub fn planes(&self) -> Vec<Plane> {
        if self.format == JPEG {
            // A file has no rows.
            let file = self.memory.get_or_init(|| self.make());
            return vec![Plane { address: file.as_ptr() as u64, size: file.len(), row: 0, pixel: 0 }];
        }
        let mut parts = layout(self.format, self.size);
        if !parts.is_empty() {
            let start = self.memory.get_or_init(|| self.make()).as_ptr() as u64;
            parts.iter_mut().for_each(|p| p.address += start);
        }
        parts
    }

    /// The picture for the next surface, with all that the app has written into it. The time is in nanoseconds.
    pub fn send(&self, time: i64, colors: Colors) -> Frame {
        match (&self.frame, self.memory.get()) {
            (Some(Frame::Pixels(p, _)), None) => Frame::Pixels(p.clone(), Some(time)),
            (Some(Frame::Decoded(p, _)), None) => {
                Frame::Decoded(Decoded { time: time / 1000, ..p.clone() }, Some(time))
            }
            _ => self.written(time, colors),
        }
    }

    /// What is in the memory of the app.
    fn written(&self, time: i64, colors: Colors) -> Frame {
        let (width, height) = self.size;
        let parts = self.planes();
        // The app may write there at the same time. The memory is as long as its parts.
        let bytes = |p: &Plane| user::read_bytes(p.address, p.size).unwrap_or_default();
        if let [light, blue, red] = parts.as_slice() {
            let planes = [light, blue, red].map(|p| Samples::new(bytes(p), p.row));
            let picture = Decoded { width, height, planes, colors, time: time / 1000 };
            return Frame::Decoded(picture, Some(time));
        }
        let mut pixels = parts.first().map(bytes).unwrap_or_default();
        match self.format {
            RGBX => pixels.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255),
            RGB_565 => {
                let wide =
                    |v: u16, bits: u32| ((u32::from(v) * 255 + (1 << bits) / 2) / ((1 << bits) - 1)) as u8;
                let one = |b: &[u8; 2]| {
                    let v = u16::from_le_bytes(*b);
                    [wide(v >> 11, 5), wide(v >> 5 & 63, 6), wide(v & 31, 5), 255]
                };
                pixels = pixels.as_chunks::<2>().0.iter().flat_map(one).collect();
            }
            _ => {}
        }
        // A picture that nobody can write into is black.
        pixels.resize(width * height * 4, 0);
        let picture = Picture { width: width as u32, height: height as u32, pixels };
        Frame::Pixels(Arc::new(picture), Some(time))
    }
}

/// A picture as a JPEG file, with what a camera says about it. Empty when there is no memory for it.
fn to_file(p: &Picture, note: Option<&Note>) -> Vec<u8> {
    let info = ImageInfo { alpha: AlphaType::Opaque, ..ImageInfo::rgba(p.width, p.height) };
    let quality = note.map_or(QUALITY, |note| note.quality);
    let mut out = Vec::new();
    if let Some(bitmap) = Bitmap::from_bytes(info, &p.pixels) {
        encode(&bitmap, EncodeFormat::Jpeg(quality), &mut out);
    }
    if let Some(note) = note { note.put(&out) } else { out }
}

/// The parts of a picture in one piece of memory. Their addresses count from its start.
fn layout(format: i32, (width, height): (usize, usize)) -> Vec<Plane> {
    let part = |at: usize, row: usize, rows: usize, pixel: usize| Plane {
        address: at as u64,
        size: row * rows,
        row,
        pixel,
    };
    match format {
        PRIVATE => Vec::new(),
        YUV => {
            let (half, rows) = (width.div_ceil(2), height.div_ceil(2));
            let light = width * height;
            vec![
                part(0, width, height, 1),
                part(light, half, rows, 1),
                part(light + half * rows, half, rows, 1),
            ]
        }
        _ => {
            let pixel = if format == RGB_565 { 2 } else { 4 };
            vec![part(0, width * pixel, height, pixel)]
        }
    }
}

/// A picture from a surface as an encoder wants it: the three planes one after the other, in the size of the film.
pub(super) fn to_planar(frame: &Frame, width: usize, height: usize) -> Vec<u8> {
    let size = (width as u32, height as u32);
    match frame {
        Frame::Pixels(p, _) if p.size() == size => to_yuv(p),
        Frame::Decoded(p, _) if p.size() == size => p.to_planar(),
        Frame::Pixels(p, _) => to_yuv(&scaled(&**p, size.0, size.1)),
        Frame::Decoded(p, _) => to_yuv(&scaled(p, size.0, size.1)),
    }
}

/// Brightness and color in the range of older video, one after the other. A film has 30 large pictures in a second, so the lines are
/// made in a way that a compiler turns into vectors.
fn to_yuv(p: &Picture) -> Vec<u8> {
    const LIGHT: [i32; 3] = [66, 129, 25];
    const BLUE: [i32; 3] = [-38, -74, 112];
    const RED: [i32; 3] = [112, -94, -18];
    let weigh = |c: [i32; 3], w: [i32; 3], plus: i32| {
        ((c[0] * w[0] + c[1] * w[1] + c[2] * w[2] + (plus << 8) + 128) >> 8).clamp(0, 255) as u8
    };
    let of = |p: &[u8; 4]| [i32::from(p[0]), i32::from(p[1]), i32::from(p[2])];
    let (width, height) = (p.width as usize, p.height as usize);
    let (half, rows) = (width.div_ceil(2), height.div_ceil(2));
    let pixels = p.pixels.as_chunks::<4>().0;
    let mut out = vec![0; width * height + 2 * half * rows];
    let (light, colors) = out.split_at_mut(width * height);
    let (blue, red) = colors.split_at_mut(half * rows);
    for (out, p) in light.iter_mut().zip(pixels) {
        *out = weigh(of(p), LIGHT, 16);
    }
    let mut means = vec![[0; 3]; half];
    let lines = blue.chunks_exact_mut(half.max(1)).zip(red.chunks_exact_mut(half.max(1)));
    for (pair, (blue, red)) in pixels.chunks(2 * width.max(1)).zip(lines) {
        let (upper, lower) = pair.split_at(width);
        // The last line of an odd height stands for both, and so does the last pixel of an odd width.
        let lower = if lower.is_empty() { upper } else { lower };
        for (mean, (a, b)) in means.iter_mut().zip(upper.chunks(2).zip(lower.chunks(2))) {
            let near = [&a[0], &a[a.len() - 1], &b[0], &b[b.len() - 1]].map(of);
            *mean = std::array::from_fn(|c| near.iter().map(|p| p[c]).sum::<i32>() / 4);
        }
        for ((blue, red), mean) in blue.iter_mut().zip(red).zip(&means) {
            (*blue, *red) = (weigh(*mean, BLUE, 128), weigh(*mean, RED, 128));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(format: i32, pixels: &[[u8; 4]], width: u32) -> Image {
        let height = pixels.len() as u32 / width;
        let picture = Picture { width, height, pixels: pixels.concat() };
        Image::new(Frame::Pixels(Arc::new(picture), None), 0, format)
    }

    #[test]
    fn colors_become_planes() {
        let (white, blue) = ([255; 4], [0, 0, 255, 255]);
        let i = image(YUV, &[white, white, blue, white, white, blue], 3);
        assert_eq!(i.make(), [235, 235, 41, 235, 235, 41, 128, 240, 128, 110]);
        let sizes: Vec<_> = i.planes().iter().map(|p| (p.size, p.row, p.pixel)).collect();
        assert_eq!(sizes, [(6, 3, 1), (2, 2, 1), (2, 2, 1)]);
        assert_eq!(i.planes()[1].address, i.planes()[0].address + 6);
    }

    #[test]
    fn small_pixels_have_two_bytes() {
        let i = image(RGB_565, &[[255, 0, 0, 255], [0, 255, 0, 255]], 2);
        assert_eq!(i.make(), [0x00, 0xf8, 0xe0, 0x07]);
        assert!(image(PRIVATE, &[[0; 4]], 1).planes().is_empty());
    }

    /// What an app writes into a picture, as the next surface gets it.
    fn written(format: i32, size: (usize, usize), bytes: &[u8]) -> Frame {
        let image = Image::blank(format, size.0, size.1).unwrap();
        let start = image.planes()[0].address;
        user::write_bytes(start, bytes).unwrap();
        image.send(7_000, Colors::default())
    }

    #[test]
    fn an_app_writes_pictures() {
        let Frame::Pixels(p, time) = written(RGB_565, (2, 1), &[0x00, 0xf8, 0xff, 0x07]) else { panic!() };
        assert_eq!((p.pixels.as_slice(), time), ([255, 0, 0, 255, 0, 255, 255, 255].as_slice(), Some(7_000)));
        let Frame::Pixels(p, _) = written(RGBX, (1, 1), &[1, 2, 3, 0]) else { panic!() };
        assert_eq!(p.pixels, [1, 2, 3, 255]);
        let Frame::Decoded(p, time) = written(YUV, (3, 1), &[1, 2, 3, 4, 5, 6, 7]) else { panic!() };
        assert_eq!((p.time, time), (7, Some(7_000)));
        assert_eq!(p.planes.map(|p| p.data.to_vec()), [vec![1, 2, 3], vec![4, 5], vec![6, 7]]);
        assert!(Image::blank(0x100, 1, 1).is_none());
    }

    #[test]
    fn a_picture_goes_on_with_its_changes() {
        let i = image(RGBA, &[[9; 4]], 1);
        let Frame::Pixels(p, time) = i.send(5, Colors::default()) else { panic!() };
        assert_eq!((p.pixels.as_slice(), time), ([9; 4].as_slice(), Some(5)));
        user::write_bytes(i.planes()[0].address + 1, &[1]).unwrap();
        let Frame::Pixels(p, _) = i.send(5, Colors::default()) else { panic!() };
        assert_eq!(p.pixels, [9, 1, 9, 9]);
    }

    #[test]
    fn a_film_has_one_size() {
        let grey = Picture { width: 2, height: 2, pixels: vec![128; 16] };
        let frame = Frame::Pixels(Arc::new(grey), None);
        let (own, other) = (to_planar(&frame, 2, 2), to_planar(&frame, 4, 6));
        assert_eq!((own.len(), other.len()), (6, 36));
        assert!(other[..24].iter().all(|y| *y == own[0]) && other[24..].iter().all(|c| *c == 128));
    }
}
