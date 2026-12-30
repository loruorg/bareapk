//! Pictures that an app reads from a surface, for `ImageReader` in Java code and `AImageReader` in machine code.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock, Weak};

use bareapk_os::Os;
use bareapk_vm::Vm;
use parking_lot::Mutex;

use super::screen;
use crate::natives::view::surface::{Frame, Layer, Target};
use crate::screen::Picture;

/// Formats of the platform that a reader can have: `RGBA_8888`, `RGBX_8888`, `RGB_565`, `YUV_420_888`, and pixels that only
/// other surfaces and the graphics chip can read.
const RGBA: i32 = 1;
const RGBX: i32 = 2;
const RGB_565: i32 = 4;
const YUV: i32 = 0x23;
const PRIVATE: i32 = 0x22;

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
    /// `None` when the session has ended. Pictures in other formats come only from a camera, which nobody has.
    pub fn new(vm: &Arc<Vm>, width: i32, height: i32, format: i32, most: usize) -> Option<Arc<Images>> {
        let target = Target::new(vm, &Layer::new(vm, width, height))?;
        let state = Mutex::new(State { ready: VecDeque::new(), taken: 0, tell: None });
        let images = Arc::new(Images { format, most, target, state });
        let (own, vm) = (Arc::downgrade(&images), Arc::downgrade(vm));
        *images.target.layer.taker.lock() = Some(Arc::new(move |frame| {
            let (Some(images), Some(vm)) = (Weak::upgrade(&own), vm.upgrade()) else { return };
            if matches!(images.format, RGBA | RGBX | RGB_565 | YUV | PRIVATE) {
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
        let time = match &frame {
            Frame::Pixels(_) => os.monotonic_nanos(),
            Frame::Decoded(p) => p.time * 1000,
        };
        let tell = {
            let mut s = self.state.lock();
            // An app that is too slow misses the oldest ones.
            if s.ready.len() >= self.most {
                s.ready.pop_front();
            }
            s.ready.push_back(Arc::new(Image { frame, time, format: self.format, memory: OnceLock::new() }));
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

    /// The app has given a picture back.
    pub fn give_back(&self) {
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
    frame: Frame,
    /// In nanoseconds.
    pub time: i64,
    pub format: i32,
    /// The bytes in the form that the app wants. Made when it asks for them.
    memory: OnceLock<Vec<u8>>,
}

impl Image {
    pub fn size(&self) -> (usize, usize) {
        match &self.frame {
            Frame::Pixels(p) => (p.width as usize, p.height as usize),
            Frame::Decoded(p) => (p.width, p.height),
        }
    }

    /// Red, green, blue and how solid it is.
    pub fn pixels(&self) -> Arc<Picture> {
        match &self.frame {
            Frame::Pixels(p) => p.clone(),
            Frame::Decoded(p) => Arc::new(screen::to_picture(p, 0)),
        }
    }

    fn make(&self) -> Vec<u8> {
        match (self.format, &self.frame) {
            (YUV, Frame::Decoded(p)) => p.to_planar(),
            (YUV, Frame::Pixels(p)) => to_yuv(p),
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
        if self.format == PRIVATE {
            return Vec::new();
        }
        let start = self.memory.get_or_init(|| self.make()).as_ptr() as u64;
        let (width, height) = self.size();
        if self.format == YUV {
            let (half, rows) = (width.div_ceil(2), height.div_ceil(2));
            let light = width * height;
            let part = |at: usize, row: usize, rows: usize| Plane {
                address: start + at as u64,
                size: row * rows,
                row,
                pixel: 1,
            };
            return vec![
                part(0, width, height),
                part(light, half, rows),
                part(light + half * rows, half, rows),
            ];
        }
        let pixel = if self.format == RGB_565 { 2 } else { 4 };
        vec![Plane { address: start, size: width * height * pixel, row: width * pixel, pixel }]
    }
}

/// Brightness and color in the range of older video, one after the other.
pub(super) fn to_yuv(p: &Picture) -> Vec<u8> {
    let (width, height) = (p.width as usize, p.height as usize);
    let (half, rows) = (width.div_ceil(2), height.div_ceil(2));
    let pixels = p.pixels.as_chunks::<4>().0;
    let sum = |c: &[i32; 3], w: [i32; 3], plus: i32| {
        ((c[0] * w[0] + c[1] * w[1] + c[2] * w[2] + (plus << 8) + 128) >> 8).clamp(0, 255) as u8
    };
    let of = |p: &[u8; 4]| [i32::from(p[0]), i32::from(p[1]), i32::from(p[2])];
    let mut out: Vec<u8> = pixels.iter().map(|p| sum(&of(p), [66, 129, 25], 16)).collect();
    for weights in [[-38, -74, 112], [112, -94, -18]] {
        for y in 0..rows {
            for x in 0..half {
                let near = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(a, b)| {
                    let (x, y) = ((2 * x + a).min(width - 1), (2 * y + b).min(height - 1));
                    of(&pixels[y * width + x])
                });
                let mean = std::array::from_fn(|c| near.iter().map(|p| p[c]).sum::<i32>() / 4);
                out.push(sum(&mean, weights, 128));
            }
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
        Image { frame: Frame::Pixels(Arc::new(picture)), time: 0, format, memory: OnceLock::new() }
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
}
