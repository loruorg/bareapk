//! A dark look for the views of a light app: backgrounds get dark and what is on them gets light. The hue of each colour
//! stays.

use std::sync::Arc;

use super::Paint;
use super::op::{DisplayList, Op};
use crate::bitmap::Bitmap;
use crate::color::{Color, ColorFilter, ColorSpace, Transfer, Xform};
use crate::geom::Rect;
use crate::shader::Shader;
use crate::shader::gradient::{Gradient, GradientKind};

/// The three numbers of XYZ as if they were red, green and blue.
const XYZ: ColorSpace =
    ColorSpace { transfer: Transfer::LINEAR, to_xyz: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] };
/// D50, the white of the Lab space.
const WHITE: [f32; 3] = [0.964_212, 1.0, 0.825_188];
/// Lightness that a colour and its opposite have together. It is more than 100, so that a black background is never
/// completely black.
const LIGHTNESS: f32 = 110.0;
/// More colours than this are left as they are.
const MOST_COLORS: usize = 10;

/// What a list of drawing calls becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Look {
    Light,
    Dark,
}

/// Lightness and the two axes of colour.
fn to_lab(c: Color) -> [f32; 3] {
    let xyz = Xform::new(&ColorSpace::SRGB, &XYZ).color(c);
    let f = |v: f32| if v > 216.0 / 24_389.0 { v.cbrt() } else { 841.0 / 108.0 * v + 4.0 / 29.0 };
    let [x, y, z] = [f(xyz.r / WHITE[0]), f(xyz.g / WHITE[1]), f(xyz.b / WHITE[2])];
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

fn from_lab([l, a, b]: [f32; 3], alpha: f32) -> Color {
    let y = (l + 16.0) / 116.0;
    let g = |f: f32| if f > 6.0 / 29.0 { f * f * f } else { 108.0 / 841.0 * (f - 4.0 / 29.0) };
    let xyz = Color::new(g(y + a / 500.0) * WHITE[0], g(y) * WHITE[1], g(y - b / 200.0) * WHITE[2], alpha);
    let c = Xform::new(&XYZ, &ColorSpace::SRGB).color(xyz);
    Color::new(c.r.clamp(0.0, 1.0), c.g.clamp(0.0, 1.0), c.b.clamp(0.0, 1.0), alpha)
}

impl Look {
    fn color(self, c: Color) -> Color {
        let [l, a, b] = to_lab(c);
        let opposite = (LIGHTNESS - l).min(100.0);
        let changes = match self {
            Look::Light => opposite > l,
            Look::Dark => opposite < l,
        };
        if changes { from_lab([opposite, a, b], c.a) } else { c }
    }

    fn inverse(self) -> Look {
        match self {
            Look::Light => Look::Dark,
            Look::Dark => Look::Light,
        }
    }

    fn filter(self, filter: &Option<Arc<ColorFilter>>) -> Option<Arc<ColorFilter>> {
        match filter.as_deref() {
            Some(ColorFilter::Blend(color, mode)) => {
                Some(Arc::new(ColorFilter::Blend(self.color(*color), *mode)))
            }
            _ => filter.clone(),
        }
    }

    fn shader(self, shader: &Arc<Shader>) -> Arc<Shader> {
        let Shader::Gradient(g, local) = &**shader else { return shader.clone() };
        if !matches!(g.kind(), GradientKind::Linear { .. }) || g.colors().len() > MOST_COLORS {
            return shader.clone();
        }
        let colors: Vec<Color> = g.colors().iter().map(|c| self.color(*c)).collect();
        match Gradient::new(g.kind().clone(), &colors, g.stops(), *g.space(), g.tile()) {
            Some(new) => Arc::new(Shader::Gradient(Arc::new(new), *local)),
            None => shader.clone(),
        }
    }

    fn paint(self, p: &Paint) -> Arc<Paint> {
        Arc::new(Paint {
            color: self.color(p.color),
            shader: p.shader.as_ref().map(|s| self.shader(s)),
            color_filter: self.filter(&p.color_filter),
            ..p.clone()
        })
    }

    /// Pictures with few colours, such as signs in black, change too. Photos stay.
    fn bitmap_paint(self, bitmap: &Bitmap, p: &Arc<Paint>) -> Arc<Paint> {
        let Some(light) = is_light(bitmap) else { return p.clone() };
        // A filter can give the picture another colour.
        let light = p.color_filter.as_ref().map_or(light, |f| {
            let c = f.color(if light { Color::WHITE } else { Color::BLACK });
            c.r.max(c.g).max(c.b) >= 0.5
        });
        if light != (self == Look::Dark) {
            return p.clone();
        }
        let turned = Arc::new(ColorFilter::InvertLightness);
        let color_filter = match &p.color_filter {
            Some(inner) => Arc::new(ColorFilter::Compose { outer: turned, inner: inner.clone() }),
            None => turned,
        };
        Arc::new(Paint { color_filter: Some(color_filter), ..(**p).clone() })
    }
}

/// Whether a picture is light or dark. None for one with several colours, or with nearly no pixels.
fn is_light(bitmap: &Bitmap) -> Option<bool> {
    const STEPS: u32 = 10;
    const FEWEST: usize = 5;
    /// Pixels with less alpha say nothing.
    const VISIBLE: f32 = 75.0 / 255.0;
    let (width, height) = (bitmap.width(), bitmap.height());
    let (step_x, step_y) = ((width / STEPS).max(1), (height / STEPS).max(1));
    let points = (0..width).step_by(step_x as usize);
    let points = points.flat_map(|x| (0..height).step_by(step_y as usize).map(move |y| (x, y)));
    let mut seen = Vec::new();
    for (x, y) in points {
        let c = bitmap.pixel(x, y)?;
        if c.a >= VISIBLE {
            seen.push(hue_saturation_value(c));
        }
    }
    let range = |i: usize| {
        let all = seen.iter().map(|c| c[i]);
        all.clone().fold(f32::MIN, f32::max) - all.fold(f32::MAX, f32::min)
    };
    if seen.len() < FEWEST || range(0) > 20.0 || range(1) > 0.1 {
        return None;
    }
    Some(seen.iter().map(|c| c[2]).sum::<f32>() / seen.len() as f32 >= 0.5)
}

fn hue_saturation_value(c: Color) -> [f32; 3] {
    let (high, low) = (c.r.max(c.g).max(c.b), c.r.min(c.g).min(c.b));
    let range = high - low;
    if range <= 0.0 {
        return [0.0, 0.0, high];
    }
    let sector = if c.r == high {
        (c.g - c.b) / range
    } else if c.g == high {
        2.0 + (c.b - c.r) / range
    } else {
        4.0 + (c.r - c.g) / range
    };
    [(sector * 60.0).rem_euclid(360.0), range / high, high]
}

/// Changes all colours of a list. Nodes in it have their own turn.
pub(super) fn recolor(list: &DisplayList, look: Look) -> DisplayList {
    let ops = list.ops.iter().map(|op| {
        let mut op = op.clone();
        match &mut op {
            Op::Color(color, _) => *color = look.color(*color),
            Op::SaveLayer(_, paint) => {
                let color_filter = look.filter(&paint.color_filter);
                *paint = Arc::new(super::LayerPaint { color_filter, ..(**paint).clone() });
            }
            Op::Fill(paint)
            | Op::Rect(_, paint)
            | Op::RRect(_, paint)
            | Op::DoubleRRect(_, paint)
            | Op::Oval(_, paint)
            | Op::Circle(_, _, paint)
            | Op::Arc { paint, .. }
            | Op::Path(_, paint)
            | Op::Points(_, _, paint)
            | Op::Vertices(_, _, paint)
            | Op::Mesh(_, _, paint)
            | Op::Text(_, _, paint)
            | Op::TextOnPath { paint, .. } => *paint = look.paint(paint),
            Op::Bitmap { bitmap, paint, .. }
            | Op::BitmapMatrix(bitmap, _, paint)
            | Op::BitmapMesh { bitmap, paint, .. }
            | Op::BitmapGrid { bitmap, paint, .. } => *paint = look.bitmap_paint(bitmap, paint),
            // A ripple has to differ from the background below it.
            Op::Live(live) => {
                if let Some(new) = live.recolored(&|c| look.inverse().color(c)) {
                    *live = new;
                }
            }
            _ => {}
        }
        op
    });
    DisplayList { ops: ops.collect(), nodes: list.nodes.clone(), live: list.live }
}

/// Finds out whether a list is a background or something in front, and tells its nodes when they are backgrounds. `behind`
/// is true when the app says that it is one.
pub(super) fn look_of(list: &DisplayList, behind: bool) -> Look {
    let nodes = list.nodes.iter().filter_map(|(at, _)| match &list.ops[*at] {
        Op::Node(node) => Some(node),
        _ => None,
    });
    let nodes: Vec<_> = nodes.collect();
    let look = if list.ops.iter().any(|op| matches!(op, Op::Text(..) | Op::TextOnPath { .. })) {
        Look::Light
    } else if behind || nodes.len() > 1 || nodes.first().is_some_and(|n| !n.read(|p| p.background)) {
        Look::Dark
    } else {
        Look::Light
    };
    if nodes.len() > 1 {
        let mut above = Rect::EMPTY;
        for node in nodes.iter().rev() {
            let bounds = node.read(|p| {
                p.bounds().offset(p.left as f32 + p.translation[0], p.top as f32 + p.translation[1])
            });
            if !above.is_empty() && bounds.contains(&above) {
                // Everything that comes after it lies on it.
                node.mark_background();
            }
            above = above.union(&bounds);
        }
    }
    look
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::ImageInfo;

    fn close(a: Color, b: Color) -> bool {
        [a.r - b.r, a.g - b.g, a.b - b.b, a.a - b.a].iter().all(|d| d.abs() < 0.01)
    }

    #[test]
    fn lab_and_back() {
        for c in [0xff00_0000, 0xffff_ffff, 0x80ff_0000, 0xff12_c43a, 0xff30_30f0].map(Color::from_argb) {
            assert!(close(from_lab(to_lab(c), c.a), c), "{c:?}");
        }
        assert!((to_lab(Color::WHITE)[0] - 100.0).abs() < 0.01);
    }

    #[test]
    fn backgrounds_get_dark_and_text_gets_light() {
        // White becomes a dark grey, and black becomes white.
        let dark = Look::Dark.color(Color::WHITE);
        assert!(close(dark, Color::from_argb(0xff1b_1b1b)), "{dark:?}");
        assert!(close(Look::Light.color(Color::BLACK), Color::WHITE));
        // What fits already stays.
        assert_eq!(Look::Dark.color(Color::BLACK), Color::BLACK);
        assert_eq!(Look::Light.color(Color::WHITE), Color::WHITE);
        // Alpha stays, and a colour without a light twin takes the nearest one.
        let blue = Look::Light.color(Color::from_argb(0x8000_0080));
        assert_eq!(blue.a, Color::from_argb(0x8000_0080).a);
        assert!(to_lab(blue)[0] > 80.0 && [blue.r, blue.g, blue.b].iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn black_signs_turn_and_photos_stay() {
        let sign = Bitmap::new(ImageInfo::rgba(20, 20)).unwrap();
        sign.erase(Color::BLACK);
        assert_eq!(is_light(&sign), Some(false));
        let paint = Arc::new(Paint::default());
        assert!(Look::Light.bitmap_paint(&sign, &paint).color_filter.is_some());
        assert!(Look::Dark.bitmap_paint(&sign, &paint).color_filter.is_none());
        // White after its filter, so nothing has to turn.
        let white = ColorFilter::Blend(Color::WHITE, crate::raster::BlendMode::SrcIn);
        let tinted = Arc::new(Paint { color_filter: Some(Arc::new(white)), ..Paint::default() });
        assert!(Arc::ptr_eq(&Look::Light.bitmap_paint(&sign, &tinted), &tinted));
        sign.erase(Color::TRANSPARENT);
        assert_eq!(is_light(&sign), None);
    }

    #[test]
    fn lightness_turns_around() {
        let turn = |c: u32| ColorFilter::InvertLightness.color(Color::from_argb(c)).to_argb();
        assert_eq!([turn(0xff00_0000), turn(0xffff_ffff)], [0xffff_ffff, 0xff00_0000]);
        // A pure colour has half of the lightness, so it stays.
        assert_eq!(turn(0xffff_0000), 0xffff_0000);
    }
}
