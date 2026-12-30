//! Colour filters: functions from one colour to another.

use std::sync::Arc;

use super::{Color, ColorSpace, Transfer, Xform};
use crate::raster::BlendMode;
use crate::raster::blend::blend;
use crate::raster::lanes::Quad;
use crate::shader::runtime::RuntimeEffect;

/// `android.graphics.ColorFilter` and its subclasses.
#[derive(Clone, Debug)]
pub enum ColorFilter {
    /// Four rows of five numbers for red, green, blue, alpha and one. Works on colours without premultiplied alpha.
    Matrix([f32; 20]),
    /// `PorterDuffColorFilter` and `BlendModeColorFilter`: the colour is the source.
    Blend(Color, BlendMode),
    /// `LightingColorFilter`: multiply and add, alpha stays.
    Lighting { mul: Color, add: Color },
    /// Runs the matrix on light instead of encoded values.
    LinearMatrix([f32; 20]),
    /// The filter `inner` runs first.
    Compose { outer: Arc<ColorFilter>, inner: Arc<ColorFilter> },
    /// `RuntimeColorFilter`.
    Runtime(Arc<RuntimeEffect>),
    /// Light colours get dark and dark ones light, with the same hue. It works on light values.
    InvertLightness,
}

impl ColorFilter {
    /// Changes a colour that is given in sRGB.
    pub fn color(&self, c: Color) -> Color {
        let mut q = Quad::default();
        q.set(0, c.premultiplied());
        self.apply(&mut q, 1, &ColorSpace::SRGB);
        Color::from_premultiplied(q.get(0))
    }

    /// True when an opaque colour stays opaque.
    pub fn keeps_opaque(&self) -> bool {
        match self {
            ColorFilter::Matrix(m) | ColorFilter::LinearMatrix(m) => {
                m[15..18] == [0.0; 3] && m[18] + m[19] >= 1.0
            }
            ColorFilter::Lighting { .. } | ColorFilter::InvertLightness => true,
            ColorFilter::Blend(c, mode) => {
                matches!(mode, BlendMode::SrcOver | BlendMode::SrcAtop | BlendMode::Dst | BlendMode::DstOver)
                    || (c.is_opaque()
                        && matches!(mode, BlendMode::Src | BlendMode::DstAtop | BlendMode::SrcIn))
            }
            ColorFilter::Compose { outer, inner } => outer.keeps_opaque() && inner.keeps_opaque(),
            ColorFilter::Runtime(_) => false,
        }
    }

    /// Changes `n` premultiplied colours that are given in the space `space`.
    pub(crate) fn apply(&self, q: &mut Quad, n: usize, space: &ColorSpace) {
        match self {
            ColorFilter::Matrix(m) => {
                q.unpremultiply(n);
                matrix(m, q, n);
                q.clamp01(n);
                q.premultiply(n);
            }
            ColorFilter::LinearMatrix(m) => {
                q.unpremultiply(n);
                let light = ColorSpace { transfer: Transfer::LINEAR, ..*space };
                Xform::new(space, &light).apply(q, n);
                matrix(m, q, n);
                q.clamp01(n);
                Xform::new(&light, space).apply(q, n);
                q.premultiply(n);
            }
            ColorFilter::Lighting { mul, add } => {
                #[rustfmt::skip]
                let m = [
                    mul.r, 0.0, 0.0, 0.0, add.r,
                    0.0, mul.g, 0.0, 0.0, add.g,
                    0.0, 0.0, mul.b, 0.0, add.b,
                    0.0, 0.0, 0.0, 1.0, 0.0,
                ];
                q.unpremultiply(n);
                matrix(&m, q, n);
                q.clamp01(n);
                q.premultiply(n);
            }
            ColorFilter::Blend(c, mode) => {
                let mut src = Quad::splat(Xform::new(&ColorSpace::SRGB, space).color(*c).premultiplied());
                blend(*mode, &mut src, q, n);
                *q = src;
            }
            ColorFilter::Compose { outer, inner } => {
                inner.apply(q, n, space);
                outer.apply(q, n, space);
            }
            ColorFilter::Runtime(e) => e.filter(q, n, space),
            ColorFilter::InvertLightness => {
                q.unpremultiply(n);
                let light = ColorSpace { transfer: Transfer::LINEAR, ..*space };
                Xform::new(space, &light).apply(q, n);
                for i in 0..n {
                    let turned = invert_lightness([q.r.0[i], q.g.0[i], q.b.0[i]]);
                    [q.r.0[i], q.g.0[i], q.b.0[i]] = turned;
                }
                q.clamp01(n);
                Xform::new(&light, space).apply(q, n);
                q.premultiply(n);
            }
        }
    }
}

/// With hue and saturation the same, the lightness `l` becomes `1 - l`. This moves all three values by the same amount, after
/// the range between them has the size that the saturation gives it.
fn invert_lightness(c: [f32; 3]) -> [f32; 3] {
    let (high, low) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let turned = 1.0 - (high + low) * 0.5;
    // The saturation is the range divided by `1 - |2l - 1|`, which is the same for both lightnesses. So the range stays.
    c.map(|v| v - (high + low) * 0.5 + turned)
}

fn matrix(m: &[f32; 20], q: &mut Quad, n: usize) {
    for i in 0..n {
        let (r, g, b, a) = (q.r.0[i], q.g.0[i], q.b.0[i], q.a.0[i]);
        q.r.0[i] = m[0] * r + m[1] * g + m[2] * b + m[3] * a + m[4];
        q.g.0[i] = m[5] * r + m[6] * g + m[7] * b + m[8] * a + m[9];
        q.b.0[i] = m[10] * r + m[11] * g + m[12] * b + m[13] * a + m[14];
        q.a.0[i] = m[15] * r + m[16] * g + m[17] * b + m[18] * a + m[19];
    }
}
