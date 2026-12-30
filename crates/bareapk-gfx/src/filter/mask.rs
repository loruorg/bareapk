//! `BlurMaskFilter`, `EmbossMaskFilter` and `TableMaskFilter`.

use std::sync::Arc;

use super::blur::{self, Plane};
use super::sigma_of_radius;
use crate::bitmap::{Bitmap, ImageInfo};
use crate::geom::{IRect, Matrix};
use crate::raster::scene::Mask;
use crate::raster::{PixelFormat, Pool};

/// `BlurMaskFilter.Blur`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlurStyle {
    /// Blurred inside and outside.
    Normal,
    /// Solid inside, blurred outside.
    Solid,
    /// Nothing inside, blurred outside.
    Outer,
    /// Blurred inside, nothing outside.
    Inner,
}

/// A change of the coverage of a shape.
#[derive(Clone, Debug, PartialEq)]
pub enum MaskFilter {
    Blur {
        sigma: f32,
        style: BlurStyle,
    },
    /// Light from a direction on edges that look raised.
    Emboss {
        direction: [f32; 3],
        ambient: f32,
        specular: f32,
        sigma: f32,
    },
    /// A new value for each value of the coverage.
    Table(Arc<[u8; 256]>),
}

impl MaskFilter {
    pub fn blur(radius: f32, style: BlurStyle) -> Option<MaskFilter> {
        (radius > 0.0 && radius.is_finite())
            .then(|| MaskFilter::Blur { sigma: sigma_of_radius(radius), style })
    }

    /// `ambient` runs from 0 to 1, `specular` is an exponent.
    pub fn emboss(direction: [f32; 3], ambient: f32, specular: f32, radius: f32) -> Option<MaskFilter> {
        let l = direction.iter().map(|v| v * v).sum::<f32>().sqrt();
        (l > 0.0 && radius > 0.0).then(|| MaskFilter::Emboss {
            direction: direction.map(|v| v / l),
            ambient: ambient.clamp(0.0, 1.0),
            specular: specular.max(0.0),
            sigma: sigma_of_radius(radius),
        })
    }

    pub fn gamma(exponent: f32) -> MaskFilter {
        let table = std::array::from_fn(|i| ((i as f32 / 255.0).powf(exponent) * 255.0).round() as u8);
        MaskFilter::Table(Arc::new(table))
    }

    /// 0 up to `min`, 255 from `max`, and a line between them.
    pub fn clip(min: u8, max: u8) -> MaskFilter {
        let max = u32::from(max.max(1));
        let min = u32::from(min).min(max - 1);
        let scale = (255 << 16) / (max - min);
        let table = std::array::from_fn(|i| match i as u32 {
            i if i <= min => 0,
            i if i >= max => 255,
            i => ((scale * (i - min) + 0x8000) >> 16) as u8,
        });
        MaskFilter::Table(Arc::new(table))
    }

    /// The standard deviation in pixels of the target.
    pub(crate) fn device_sigma(&self, m: &Matrix) -> f32 {
        let (MaskFilter::Blur { sigma, .. } | MaskFilter::Emboss { sigma, .. }) = self else { return 0.0 };
        // Android never blurs more than this.
        m.map_radius(*sigma).min(128.0)
    }
}

/// How a mask is blurred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// As a graphics card does it, for screens.
    Smooth,
    /// As canvases for bitmaps do it: three boxes with whole numbers of pixels, which end a little earlier.
    Boxes,
}

impl Way {
    /// How far a blur reaches in whole pixels.
    pub fn reach(self, sigma: f32) -> usize {
        match self {
            Way::Boxes if sigma >= blur::SMALL => {
                let window = window(sigma);
                if window % 2 == 1 { 3 * (window - 1) / 2 } else { 3 * window / 2 - 1 }
            }
            _ => blur::reach(sigma),
        }
    }
}

/// The width of the boxes for a blur.
fn window(sigma: f32) -> usize {
    let width = f64::from(sigma) * 3.0 * (2.0 * std::f64::consts::PI).sqrt() / 4.0 + 0.5;
    (width as usize).max(1)
}

/// Three boxes along the rows of a mask, which gets wider by twice their reach.
fn box_rows(src: &Mask, window: usize, pad: usize, pool: &Pool) -> Mask {
    let (w, h) = (src.width as usize, src.height);
    let mut out = Mask::new(src.width + 2 * pad as i32, h);
    let wide = out.width as usize;
    // Two boxes with an even width lie half a pixel to the left and to the right, and the third one is wider by one.
    let last = if window % 2 == 1 { window } else { window + 1 };
    let total = (window * window * last) as u64;
    blur::each_part(pool, &mut out.data, wide, |y, row| {
        let from = src.row(y as i32);
        let (mut a, mut b) = (vec![0u32; wide], vec![0u32; wide]);
        let sums = |from: &dyn Fn(usize) -> u32, to: &mut [u32], width: usize| {
            let mut sum = 0u32;
            for (x, to) in to.iter_mut().enumerate() {
                sum += from(x);
                if x >= width {
                    sum -= from(x - width);
                }
                *to = sum;
            }
        };
        sums(&|x| if x < w { u32::from(from[x]) } else { 0 }, &mut a, window);
        sums(&|x| a[x], &mut b, window);
        sums(&|x| b[x], &mut a, last);
        for (to, sum) in row.iter_mut().zip(&a) {
            *to = ((u64::from(*sum) * 2 + total) / (total * 2)) as u8;
        }
    });
    out
}

fn turned(m: &Mask) -> Mask {
    let mut out = Mask::new(m.height, m.width);
    let width = m.height as usize;
    for y in 0..m.height {
        for (x, v) in m.row(y).iter().enumerate() {
            out.data[x * width + y as usize] = *v;
        }
    }
    out
}

fn boxes(src: &Mask, sigma: f32, pool: &Pool) -> Mask {
    let (window, pad) = (window(sigma), Way::Boxes.reach(sigma));
    let rows = box_rows(src, window, pad, pool);
    turned(&box_rows(&turned(&rows), window, pad, pool))
}

/// A mask that a filter made, with light for embossed shapes.
pub(crate) struct Filtered {
    pub mask: Mask,
    pub bounds: IRect,
    /// Factor and addend for the colour of each pixel.
    pub light: Option<Vec<[u8; 2]>>,
}

/// Applies a filter to the coverage of a shape, which lies in `bounds`.
pub(crate) fn apply(
    filter: &MaskFilter,
    sigma: f32,
    src: &Mask,
    bounds: IRect,
    (way, pool): (Way, &Pool),
) -> Filtered {
    let pad = way.reach(sigma) as i32;
    let blurred = |src: &Mask| match way {
        Way::Boxes if sigma >= blur::SMALL => boxes(src, sigma, pool),
        _ => blurred(src, sigma, pad, pool),
    };
    match filter {
        MaskFilter::Blur { style, .. } => {
            let out = bounds.outset(pad, pad);
            let mut m = blurred(src);
            if *style != BlurStyle::Normal {
                for y in 0..src.height {
                    let from = ((y + pad) * m.width + pad) as usize;
                    let row = &mut m.data[from..from + src.width as usize];
                    for (b, s) in row.iter_mut().zip(src.row(y)) {
                        let (v, k) = (*b as u32, *s as u32);
                        *b = match style {
                            BlurStyle::Solid => v + k - mul(v, k),
                            BlurStyle::Outer => mul(v, 255 - k),
                            _ => mul(v, k),
                        } as u8;
                    }
                }
                if *style == BlurStyle::Inner {
                    let mut inner = Mask::new(src.width, src.height);
                    for y in 0..src.height {
                        let from = ((y + pad) * m.width + pad) as usize;
                        let w = src.width as usize;
                        inner.data[y as usize * w..][..w].copy_from_slice(&m.data[from..from + w]);
                    }
                    return Filtered { mask: inner, bounds, light: None };
                }
            }
            Filtered { mask: m, bounds: out, light: None }
        }
        MaskFilter::Table(table) => {
            let data = src.data.iter().map(|v| table[usize::from(*v)]).collect();
            Filtered { mask: Mask { width: src.width, height: src.height, data }, bounds, light: None }
        }
        MaskFilter::Emboss { direction, ambient, specular, .. } => {
            // The blurred mask is a height field. Its slope decides how much light a pixel gets.
            let mut h = blurred(src);
            for y in 0..src.height {
                let from = ((y + pad) * h.width + pad) as usize;
                let row = &mut h.data[from..from + src.width as usize];
                for (b, s) in row.iter_mut().zip(src.row(y)) {
                    *b = mul(*b as u32, *s as u32) as u8;
                }
            }
            let at = |x: i32, y: i32| {
                let (x, y) = ((x + pad).clamp(0, h.width - 1), (y + pad).clamp(0, h.height - 1));
                h.data[(y * h.width + x) as usize] as f32
            };
            let [lx, ly, lz] = *direction;
            let mut light = Vec::with_capacity(src.data.len());
            for y in 0..src.height {
                for x in 0..src.width {
                    let nx = at((x + 1).min(src.width - 1), y) - at((x - 1).max(0), y);
                    let ny = at(x, (y + 1).min(src.height - 1)) - at(x, (y - 1).max(0));
                    const NZ: f32 = 32.0;
                    let numer = lx * nx + ly * ny + lz * NZ;
                    let (mut m, mut a) = (*ambient, 0.0);
                    if numer > 0.0 {
                        let dot = numer / (nx * nx + ny * ny + NZ * NZ).sqrt();
                        m = (m + dot).min(1.0);
                        let hilite = ((2.0 * dot - lz) * lz).clamp(0.0, 1.0);
                        a = hilite.powf((specular * 16.0).max(1.0 / 16.0));
                    }
                    light.push([(m * 255.0 + 0.5) as u8, (a * 255.0 + 0.5) as u8]);
                }
            }
            let mask = Mask { width: src.width, height: src.height, data: src.data.clone() };
            Filtered { mask, bounds, light: Some(light) }
        }
    }
}

/// `Bitmap.extractAlpha`: the alpha of a bitmap, changed by a filter, and where it lies from the corner of the bitmap.
/// None when there is no memory.
pub fn extract_alpha(b: &Bitmap, filter: Option<&MaskFilter>) -> Option<(Bitmap, (i32, i32))> {
    let shape = b.converted(b.info().with_format(PixelFormat::Alpha8))?;
    let Some(filter) = filter else { return Some((shape, (0, 0))) };
    let bounds = b.info().bounds();
    let mask = Mask { width: bounds.right, height: bounds.bottom, data: shape.read().bytes().to_vec() };
    let made =
        apply(filter, filter.device_sigma(&Matrix::IDENTITY), &mask, bounds, (Way::Boxes, Pool::global()));
    let info = ImageInfo { width: made.mask.width as u32, height: made.mask.height as u32, ..*shape.info() };
    Some((Bitmap::from_bytes(info, &made.mask.data)?, (made.bounds.left, made.bounds.top)))
}

fn mul(a: u32, b: u32) -> u32 {
    crate::raster::blit::mul255(a, b)
}

/// A blurred copy with `pad` more pixels on each side.
fn blurred(src: &Mask, sigma: f32, pad: i32, pool: &Pool) -> Mask {
    let mut out = Mask::new(src.width + 2 * pad, src.height + 2 * pad);
    if src.data.is_empty() {
        return out;
    }
    let (w, h) = (out.width as usize, out.height as usize);
    let mut p: Plane<1> = Plane::new(w, h);
    for y in 0..src.height {
        let row = &mut p.data[(y + pad) as usize * w + pad as usize..][..src.width as usize];
        for (o, s) in row.iter_mut().zip(src.row(y)) {
            *o = [*s as f32];
        }
    }
    let f = blur::shrink_factor(sigma);
    let mut small = if f > 1 { blur::shrink(&p, f, f, pool) } else { p };
    let s = sigma / f as f32;
    blur::blur(&mut small, s, s, pool);
    let grow = blur::Enlarged::new(&small, (0.0, f as f32), w);
    blur::each_part(pool, &mut out.data, w, |y, row| {
        if f == 1 {
            for (o, v) in row.iter_mut().zip(small.row(y)) {
                *o = (v[0] + 0.5) as u8;
            }
        } else {
            let mut line = vec![[0.0f32; 1]; w];
            grow.row((y as f32 + 0.5) / f as f32, &mut line);
            for (o, v) in row.iter_mut().zip(&line) {
                *o = (v[0] + 0.5) as u8;
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> Mask {
        let mut m = Mask::new(20, 20);
        m.data.fill(255);
        m
    }

    #[test]
    fn styles() {
        let pool = Pool::new(0);
        let b = IRect::new(10, 10, 30, 30);
        let run =
            |style| apply(&MaskFilter::Blur { sigma: 2.0, style }, 2.0, &square(), b, (Way::Smooth, &pool));
        let n = run(BlurStyle::Normal);
        assert_eq!(n.bounds, IRect::new(4, 4, 36, 36));
        let at = |f: &Filtered, x: i32, y: i32| f.mask.row(y - f.bounds.top)[(x - f.bounds.left) as usize];
        assert_eq!(at(&n, 20, 20), 255);
        let edge = (at(&n, 9, 20) as i32 + at(&n, 10, 20) as i32) / 2;
        assert!((edge - 128).abs() <= 1, "{edge}");
        let s = run(BlurStyle::Solid);
        assert_eq!((at(&s, 10, 20), at(&s, 9, 20)), (255, at(&n, 9, 20)));
        let o = run(BlurStyle::Outer);
        assert_eq!((at(&o, 10, 20), at(&o, 9, 20)), (0, at(&n, 9, 20)));
        let i = run(BlurStyle::Inner);
        assert_eq!((i.bounds, at(&i, 10, 20)), (b, at(&n, 10, 20)));
    }

    #[test]
    fn tables() {
        let MaskFilter::Table(clip) = MaskFilter::clip(100, 200) else { panic!() };
        assert_eq!([clip[100], clip[150], clip[200], clip[255]], [0, 127, 255, 255]);
        let MaskFilter::Table(gamma) = MaskFilter::gamma(2.0) else { panic!() };
        assert_eq!([gamma[0], gamma[128], gamma[255]], [0, 64, 255]);
    }

    #[test]
    fn alpha_of_a_bitmap() {
        let b = Bitmap::new(ImageInfo::rgba(20, 20)).unwrap();
        b.erase(crate::color::Color::new(1.0, 0.0, 0.0, 0.5));
        let (plain, at) = extract_alpha(&b, None).unwrap();
        assert_eq!((plain.width(), at, plain.read().bytes()[0]), (20, (0, 0), 128));
        let blur = MaskFilter::blur(5.0, BlurStyle::Normal).unwrap();
        let (soft, at) = extract_alpha(&b, Some(&blur)).unwrap();
        assert_eq!((soft.width() as i32 - 20) / 2, -at.0);
        assert_eq!(soft.pixel(soft.width() / 2, soft.height() / 2).unwrap().to_argb() >> 24, 128);
    }

    #[test]
    fn a_large_blur_is_smooth_and_centred() {
        let pool = Pool::new(0);
        let b = IRect::new(0, 0, 20, 20);
        let filter = MaskFilter::Blur { sigma: 15.0, style: BlurStyle::Normal };
        let f = apply(&filter, 15.0, &square(), b, (Way::Smooth, &pool));
        let row = f.mask.row(10 + 45);
        for i in 0..row.len() {
            assert!(row[i].abs_diff(row[row.len() - 1 - i]) <= 2, "{i}");
        }
        let sum: f64 = f.mask.data.iter().map(|v| *v as f64).sum();
        assert!((sum / (400.0 * 255.0) - 1.0).abs() < 0.03);
    }

    #[test]
    fn boxes_end_where_the_platform_ends() {
        let pool = Pool::new(2);
        let b = IRect::new(40, 40, 60, 60);
        let filter = MaskFilter::blur(5.0, BlurStyle::Normal).unwrap();
        let sigma = filter.device_sigma(&Matrix::IDENTITY);
        let f = apply(&filter, sigma, &square(), b, (Way::Boxes, &pool));
        assert_eq!(f.bounds, IRect::new(32, 32, 68, 68));
        // The weights of a window of 6 are 1, 3, 6, 10 ... of 252 in all.
        assert_eq!(f.mask.row(50 - 32)[..4], [1, 4, 10, 20]);
        assert_eq!(f.mask.row(46 - 32)[46 - 32], 247);
        // Rows come before columns, which can change the last bit.
        let turned = turned(&f.mask);
        assert!(turned.data.iter().zip(&f.mask.data).all(|(a, b)| a.abs_diff(*b) <= 1));
    }

    #[test]
    fn emboss_lights_one_side() {
        let f = MaskFilter::emboss([-1.0, 0.0, 1.0], 0.2, 1.0, 5.0).unwrap();
        let out = apply(&f, 3.4, &square(), IRect::new(0, 0, 20, 20), (Way::Smooth, &Pool::new(0)));
        let light = out.light.unwrap();
        assert!(light[10 * 20 + 18][0] > light[10 * 20 + 1][0]);
    }
}
