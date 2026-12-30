//! Gain maps: how much brighter each part of a picture becomes on a target with room above white.

use std::sync::Arc;

use parking_lot::Mutex;

use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::raster::format::{self, PixelFormat};
use crate::raster::lanes::{N, Quad};
use crate::shader::Filter;

/// The numbers of `android.graphics.Gainmap`, for red, green and blue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GainInfo {
    /// The ratios for black and for white in the map.
    pub ratio_min: [f32; 3],
    pub ratio_max: [f32; 3],
    pub gamma: [f32; 3],
    /// Added before the ratio, and taken away after it.
    pub epsilon_sdr: [f32; 3],
    pub epsilon_hdr: [f32; 3],
    /// The ratio of the display from which on the map has an effect, and where it has all of it.
    pub display_sdr: f32,
    pub display_hdr: f32,
}

impl Default for GainInfo {
    fn default() -> GainInfo {
        GainInfo {
            ratio_min: [1.0; 3],
            ratio_max: [2.0; 3],
            gamma: [1.0; 3],
            epsilon_sdr: [0.0; 3],
            epsilon_hdr: [0.0; 3],
            display_sdr: 1.0,
            display_hdr: 2.0,
        }
    }
}

/// A gain map. The bitmap that has it and the app share it, so later changes count.
#[derive(Debug, Default)]
pub struct GainMap(Mutex<(Option<Bitmap>, GainInfo)>);

impl GainMap {
    pub fn new(bitmap: Option<Bitmap>, info: GainInfo) -> GainMap {
        GainMap(Mutex::new((bitmap, info)))
    }

    pub fn bitmap(&self) -> Option<Bitmap> {
        self.0.lock().0.clone()
    }

    pub fn set_bitmap(&self, bitmap: Option<Bitmap>) {
        self.0.lock().0 = bitmap;
    }

    pub fn info(&self) -> GainInfo {
        self.0.lock().1
    }

    pub fn change(&self, f: impl FnOnce(&mut GainInfo)) {
        f(&mut self.0.lock().1);
    }

    /// The same numbers with another bitmap, which `f` makes from the present one.
    pub fn with(&self, f: impl FnOnce(&Bitmap) -> Option<Bitmap>) -> Option<Arc<GainMap>> {
        let bitmap = f(&self.bitmap()?)?;
        Some(Arc::new(GainMap::new(Some(bitmap), self.info())))
    }

    /// The picture as it looks on a target that shows `headroom` times the light of white. `None` when that is the same.
    /// The map is read with the filter that the picture gets.
    pub(crate) fn applied(&self, base: &Bitmap, headroom: f32, filter: Filter) -> Option<Bitmap> {
        let map = self.bitmap()?;
        let i = self.info();
        let share = (headroom.ln() - i.display_sdr.ln()) / (i.display_hdr.ln() - i.display_sdr.ln());
        let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
        if share == 0.0 || map.width() == 0 || map.height() == 0 {
            return None;
        }
        let to = ImageInfo {
            format: PixelFormat::RgbaF16,
            alpha: AlphaType::Unpremultiplied,
            space: base.info().space.linear(),
            ..*base.info()
        };
        let out = base.converted(to)?;
        let (low, high) = (i.ratio_min.map(f32::ln), i.ratio_max.map(f32::ln));
        let ways = [axis(out.width(), map.width(), filter), axis(out.height(), map.height(), filter)];
        {
            let light = Light::new(&map);
            let mut write = out.write();
            let stride = to.stride();
            let mut q = Quad::default();
            for (row, y) in write.bytes_mut().chunks_exact_mut(stride).zip(&ways[1]) {
                for (part, xs) in row.chunks_mut(N * 8).zip(ways[0].chunks(N)) {
                    format::load(to.format, part, xs.len(), &mut q);
                    for (k, x) in xs.iter().enumerate() {
                        let gain = light.at(x, y);
                        for (c, ch) in [&mut q.r, &mut q.g, &mut q.b].into_iter().enumerate() {
                            let l = low[c] + (high[c] - low[c]) * gain[c].powf(i.gamma[c]);
                            ch.0[k] = (ch.0[k] + i.epsilon_sdr[c]) * (l * share).exp() - i.epsilon_hdr[c];
                        }
                    }
                    format::store(to.format, part, xs.len(), &q);
                }
            }
        }
        out.converted(ImageInfo { alpha: AlphaType::Premultiplied, ..to })
    }
}

/// For each pixel of a side the two pixels of the map around it, and the share of the second one.
fn axis(own: u32, map: u32, filter: Filter) -> Vec<(usize, usize, f32)> {
    let last = map as usize - 1;
    (0..own)
        .map(|v| {
            let middle = (v as f32 + 0.5) * map as f32 / own as f32;
            let at = match filter {
                Filter::Nearest => middle.floor(),
                Filter::Linear => (middle - 0.5).max(0.0),
            };
            let first = (at as usize).min(last);
            (first, (first + 1).min(last), at - first as f32)
        })
        .collect()
}

/// The values of a map, red, green and blue.
struct Light {
    values: Vec<[f32; 3]>,
    width: usize,
}

impl Light {
    fn new(map: &Bitmap) -> Light {
        let i = map.info();
        let read = map.read();
        let bytes = i.format.bytes();
        let one = |pixel: &[u8]| {
            let [r, g, b, a] = format::load_one(i.format, pixel);
            if i.format == PixelFormat::Alpha8 { [a; 3] } else { [r, g, b] }
        };
        let rows = read.bytes().chunks(map.stride()).take(i.height as usize);
        let values = rows.flat_map(|row| row[..i.stride()].chunks_exact(bytes)).map(one).collect();
        Light { values, width: i.width as usize }
    }

    fn at(&self, x: &(usize, usize, f32), y: &(usize, usize, f32)) -> [f32; 3] {
        let get = |x: usize, y: usize| self.values[y * self.width + x];
        let mix = |a: [f32; 3], b: [f32; 3], t: f32| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        let (upper, lower) = (mix(get(x.0, y.0), get(x.1, y.0), x.2), mix(get(x.0, y.1), get(x.1, y.1), x.2));
        mix(upper, lower, y.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{Paint, Surface};
    use crate::color::{Color, ColorSpace, Transfer};
    use crate::shader::{Shader, TileMode};

    #[test]
    fn a_map_works_on_bright_targets_only() {
        let mut base = Bitmap::new(ImageInfo::rgba(2, 1)).unwrap();
        base.erase(Color::WHITE);
        let map = Bitmap::new(ImageInfo::rgba(1, 1).with_format(PixelFormat::Alpha8)).unwrap();
        base.gain = Some(Arc::new(GainMap::new(Some(map.clone()), GainInfo::default())));
        let shown = |space: ColorSpace| {
            let info = ImageInfo { space, ..ImageInfo::rgba(2, 1) }.with_format(PixelFormat::RgbaF16);
            let to = Bitmap::new(info).unwrap();
            let shader = Shader::Image {
                bitmap: base.clone(),
                tile: (TileMode::Clamp, TileMode::Clamp),
                filter: Filter::Linear,
                local: crate::geom::Matrix::IDENTITY,
            };
            Surface::new(&to)
                .draw(|c| c.draw_paint(&Paint { shader: Some(Arc::new(shader)), ..Paint::default() }));
            to.pixel(1, 0).unwrap().r
        };
        let hlg = ColorSpace { transfer: Transfer::HLG_CURVE, to_xyz: ColorSpace::BT2020.to_xyz };
        assert!((shown(hlg) - 0.75).abs() < 0.01);
        map.erase(Color::WHITE);
        assert!((shown(hlg) - 0.88).abs() < 0.01);
        assert!((shown(ColorSpace::SRGB) - 1.0).abs() < 0.01);
    }

    #[test]
    fn the_map_is_read_with_the_filter_of_the_picture() {
        let base = Bitmap::new(ImageInfo::rgba(4, 1)).unwrap();
        base.erase(Color::WHITE);
        let map = Bitmap::new(ImageInfo::rgba(2, 1)).unwrap();
        map.erase(Color::BLACK);
        map.write().bytes_mut()[4..].fill(255);
        let gain = GainMap::new(Some(map), GainInfo::default());
        let shown = |filter: Filter| {
            let out = gain.applied(&base, 5.0, filter).unwrap();
            [0, 1, 2, 3].map(|x| (out.pixel(x, 0).unwrap().r * 100.0).round())
        };
        assert_eq!(shown(Filter::Nearest), [100.0, 100.0, 200.0, 200.0]);
        assert_eq!(shown(Filter::Linear), [100.0, 119.0, 168.0, 200.0]);
    }
}
