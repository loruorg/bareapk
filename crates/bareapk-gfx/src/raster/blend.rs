//! The blend modes of Android on premultiplied colours.

use super::lanes::{N, Quad};
use super::simd::{kernels, larger, smaller};

/// `android.graphics.BlendMode`. The numbers are those of the native interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum BlendMode {
    Clear = 0,
    Src = 1,
    Dst = 2,
    #[default]
    SrcOver = 3,
    DstOver = 4,
    SrcIn = 5,
    DstIn = 6,
    SrcOut = 7,
    DstOut = 8,
    SrcAtop = 9,
    DstAtop = 10,
    Xor = 11,
    Plus = 12,
    Modulate = 13,
    Screen = 14,
    Overlay = 15,
    Darken = 16,
    Lighten = 17,
    ColorDodge = 18,
    ColorBurn = 19,
    HardLight = 20,
    SoftLight = 21,
    Difference = 22,
    Exclusion = 23,
    Multiply = 24,
    Hue = 25,
    Saturation = 26,
    Color = 27,
    Luminosity = 28,
}

impl BlendMode {
    pub const ALL: [BlendMode; 29] = {
        use BlendMode::*;
        [
            Clear, Src, Dst, SrcOver, DstOver, SrcIn, DstIn, SrcOut, DstOut, SrcAtop, DstAtop, Xor, Plus,
            Modulate, Screen, Overlay, Darken, Lighten, ColorDodge, ColorBurn, HardLight, SoftLight,
            Difference, Exclusion, Multiply, Hue, Saturation, Color, Luminosity,
        ]
    };

    pub fn from_index(i: u32) -> Option<BlendMode> {
        BlendMode::ALL.get(i as usize).copied()
    }

    /// True when a transparent source changes nothing. Then only pixels under the shape matter.
    pub fn transparent_keeps_dst(self) -> bool {
        use BlendMode::*;
        !matches!(self, Clear | Src | SrcIn | DstIn | SrcOut | DstAtop | Modulate)
    }
}

/// Blends `src` onto `dst`. The result is in `src`.
pub fn blend(mode: BlendMode, src: &mut Quad, dst: &Quad, n: usize) {
    use BlendMode::*;
    match mode {
        Src => {}
        Clear => *src = Quad::default(),
        Dst => *src = *dst,
        SrcOver => src_over(src, dst),
        DstOver => coefficients(src, dst, |_, da| (1.0 - da, 1.0)),
        SrcIn => coefficients(src, dst, |_, da| (da, 0.0)),
        DstIn => coefficients(src, dst, |sa, _| (0.0, sa)),
        SrcOut => coefficients(src, dst, |_, da| (1.0 - da, 0.0)),
        DstOut => coefficients(src, dst, |sa, _| (0.0, 1.0 - sa)),
        SrcAtop => coefficients(src, dst, |sa, da| (da, 1.0 - sa)),
        DstAtop => coefficients(src, dst, |sa, da| (1.0 - da, sa)),
        Xor => coefficients(src, dst, |sa, da| (1.0 - da, 1.0 - sa)),
        Plus => plus(src, dst),
        Modulate => modulate(src, dst),
        Screen => screen(src, dst),
        Multiply => multiply(src, dst),
        Darken => darken(src, dst),
        Lighten => lighten(src, dst),
        Difference => difference(src, dst),
        Exclusion => exclusion(src, dst),
        Overlay => overlay(src, dst),
        HardLight => hard_light(src, dst),
        ColorDodge => separable(src, dst, n, color_dodge),
        ColorBurn => separable(src, dst, n, color_burn),
        SoftLight => separable(src, dst, n, soft_light),
        Hue | Saturation | Color | Luminosity => non_separable(mode, src, dst, n),
    }
}

/// Blends one premultiplied colour onto another.
pub fn blend_one(mode: BlendMode, src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
    let mut s = Quad::default();
    let mut d = Quad::default();
    s.set(0, src);
    d.set(0, dst);
    blend(mode, &mut s, &d, 1);
    s.get(0)
}

#[inline(always)]
fn coefficients(s: &mut Quad, d: &Quad, f: impl Fn(f32, f32) -> (f32, f32)) {
    for i in 0..N {
        let (ks, kd) = f(s.a.0[i], d.a.0[i]);
        s.r.0[i] = s.r.0[i] * ks + d.r.0[i] * kd;
        s.g.0[i] = s.g.0[i] * ks + d.g.0[i] * kd;
        s.b.0[i] = s.b.0[i] * ks + d.b.0[i] * kd;
        s.a.0[i] = s.a.0[i] * ks + d.a.0[i] * kd;
    }
}

/// Runs a function of source, destination and both alphas on the colours. Alpha is that of source over.
#[inline(always)]
fn on_colors(s: &mut Quad, d: &Quad, f: impl Fn(f32, f32, f32, f32) -> f32) {
    for i in 0..N {
        let (sa, da) = (s.a.0[i], d.a.0[i]);
        s.r.0[i] = f(s.r.0[i], d.r.0[i], sa, da);
        s.g.0[i] = f(s.g.0[i], d.g.0[i], sa, da);
        s.b.0[i] = f(s.b.0[i], d.b.0[i], sa, da);
        s.a.0[i] = sa + da * (1.0 - sa);
    }
}

kernels! {
    fn src_over(s: &mut Quad, d: &Quad) {
        for i in 0..N {
            let k = 1.0 - s.a.0[i];
            s.r.0[i] += d.r.0[i] * k;
            s.g.0[i] += d.g.0[i] * k;
            s.b.0[i] += d.b.0[i] * k;
            s.a.0[i] += d.a.0[i] * k;
        }
    }

    fn plus(s: &mut Quad, d: &Quad) {
        for i in 0..N {
            s.r.0[i] = smaller(s.r.0[i] + d.r.0[i], 1.0);
            s.g.0[i] = smaller(s.g.0[i] + d.g.0[i], 1.0);
            s.b.0[i] = smaller(s.b.0[i] + d.b.0[i], 1.0);
            s.a.0[i] = smaller(s.a.0[i] + d.a.0[i], 1.0);
        }
    }

    fn modulate(s: &mut Quad, d: &Quad) {
        for i in 0..N {
            s.r.0[i] *= d.r.0[i];
            s.g.0[i] *= d.g.0[i];
            s.b.0[i] *= d.b.0[i];
            s.a.0[i] *= d.a.0[i];
        }
    }

    fn screen(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, _, _| s + d - s * d);
    }

    fn multiply(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, sa, da| s * (1.0 - da) + d * (1.0 - sa) + s * d);
    }

    fn darken(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, sa, da| s + d - larger(s * da, d * sa));
    }

    fn lighten(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, sa, da| s + d - smaller(s * da, d * sa));
    }

    fn difference(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, sa, da| s + d - 2.0 * smaller(s * da, d * sa));
    }

    fn exclusion(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, _, _| s + d - 2.0 * s * d);
    }

    fn hard_light(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, sa, da| {
            let low = 2.0 * s * d;
            let high = sa * da - 2.0 * (da - d) * (sa - s);
            s * (1.0 - da) + d * (1.0 - sa) + if 2.0 * s <= sa { low } else { high }
        });
    }

    fn overlay(s: &mut Quad, d: &Quad) {
        on_colors(s, d, |s, d, sa, da| {
            let low = 2.0 * s * d;
            let high = sa * da - 2.0 * (da - d) * (sa - s);
            s * (1.0 - da) + d * (1.0 - sa) + if 2.0 * d <= da { low } else { high }
        });
    }
}

fn separable(s: &mut Quad, d: &Quad, n: usize, f: fn(f32, f32, f32, f32) -> f32) {
    for i in 0..n {
        let (sa, da) = (s.a.0[i], d.a.0[i]);
        s.r.0[i] = f(s.r.0[i], d.r.0[i], sa, da);
        s.g.0[i] = f(s.g.0[i], d.g.0[i], sa, da);
        s.b.0[i] = f(s.b.0[i], d.b.0[i], sa, da);
        s.a.0[i] = sa + da * (1.0 - sa);
    }
}

fn color_dodge(s: f32, d: f32, sa: f32, da: f32) -> f32 {
    if d == 0.0 {
        s * (1.0 - da)
    } else if s == sa {
        s + d * (1.0 - sa)
    } else {
        sa * da.min((d * sa) / (sa - s)) + s * (1.0 - da) + d * (1.0 - sa)
    }
}

fn color_burn(s: f32, d: f32, sa: f32, da: f32) -> f32 {
    if d == da {
        d + s * (1.0 - da)
    } else if s == 0.0 {
        d * (1.0 - sa)
    } else {
        sa * (da - da.min((da - d) * sa / s)) + s * (1.0 - da) + d * (1.0 - sa)
    }
}

fn soft_light(s: f32, d: f32, sa: f32, da: f32) -> f32 {
    let m = if da > 0.0 { d / da } else { 0.0 };
    let (s2, m4) = (2.0 * s, 4.0 * m);
    let inner = if s2 <= sa {
        d * (sa + (s2 - sa) * (1.0 - m))
    } else {
        let k = if 4.0 * d <= da { (m4 * m4 + m4) * (m - 1.0) + 7.0 * m } else { m.sqrt() - m };
        d * sa + da * (s2 - sa) * k
    };
    s * (1.0 - da) + d * (1.0 - sa) + inner
}

fn luminosity(c: [f32; 3]) -> f32 {
    c[0] * 0.30 + c[1] * 0.59 + c[2] * 0.11
}

fn saturation(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_saturation(c: [f32; 3], s: f32) -> [f32; 3] {
    let low = c[0].min(c[1]).min(c[2]);
    let range = c[0].max(c[1]).max(c[2]) - low;
    if range == 0.0 { [0.0; 3] } else { c.map(|v| (v - low) * s / range) }
}

/// Gives the colour a luminosity, then pulls it back into the range from zero to `a`.
fn set_luminosity(c: [f32; 3], l: f32, a: f32) -> [f32; 3] {
    let diff = l - luminosity(c);
    let c = c.map(|v| v + diff);
    let low = c[0].min(c[1]).min(c[2]);
    let high = c[0].max(c[1]).max(c[2]);
    let l = luminosity(c);
    c.map(|mut v| {
        if low < 0.0 && l != low {
            v = l + (v - l) * l / (l - low);
        }
        if high > a && high != l {
            v = l + (v - l) * (a - l) / (high - l);
        }
        v.max(0.0)
    })
}

fn non_separable(mode: BlendMode, s: &mut Quad, d: &Quad, n: usize) {
    for i in 0..n {
        let ([sr, sg, sb, sa], [dr, dg, db, da]) = (s.get(i), d.get(i));
        let (sc, dc) = ([sr, sg, sb], [dr, dg, db]);
        let mixed = match mode {
            BlendMode::Hue => {
                let c = set_saturation(sc.map(|v| v * sa), saturation(dc) * sa);
                set_luminosity(c, luminosity(dc) * sa, sa * da)
            }
            BlendMode::Saturation => {
                let c = set_saturation(dc.map(|v| v * sa), saturation(sc) * da);
                set_luminosity(c, luminosity(dc) * sa, sa * da)
            }
            BlendMode::Color => set_luminosity(sc.map(|v| v * da), luminosity(dc) * sa, sa * da),
            _ => set_luminosity(dc.map(|v| v * sa), luminosity(sc) * da, sa * da),
        };
        let c: [f32; 3] = std::array::from_fn(|k| sc[k] * (1.0 - da) + dc[k] * (1.0 - sa) + mixed[k]);
        s.set(i, [c[0], c[1], c[2], sa + da - sa * da]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_colours_follow_the_plain_formulas() {
        let (s, d) = ([0.8, 0.3, 0.1, 1.0], [0.2, 0.6, 0.9, 1.0]);
        let check = |mode, f: fn(f32, f32) -> f32| {
            let out = blend_one(mode, s, d);
            for k in 0..3 {
                assert!((out[k] - f(s[k], d[k])).abs() < 1e-5, "{mode:?}: {out:?}");
            }
            assert_eq!(out[3], 1.0);
        };
        check(BlendMode::Multiply, |s, d| s * d);
        check(BlendMode::Screen, |s, d| 1.0 - (1.0 - s) * (1.0 - d));
        check(BlendMode::Darken, f32::min);
        check(BlendMode::Lighten, f32::max);
        check(BlendMode::Difference, |s, d| (s - d).abs());
        check(BlendMode::Exclusion, |s, d| s + d - 2.0 * s * d);
        check(BlendMode::ColorDodge, |s, d| (d / (1.0 - s)).min(1.0));
        check(BlendMode::ColorBurn, |s, d| 1.0 - ((1.0 - d) / s).min(1.0));
        check(
            BlendMode::HardLight,
            |s, d| {
                if s <= 0.5 { 2.0 * s * d } else { 1.0 - 2.0 * (1.0 - s) * (1.0 - d) }
            },
        );
        check(
            BlendMode::Overlay,
            |s, d| {
                if d <= 0.5 { 2.0 * s * d } else { 1.0 - 2.0 * (1.0 - s) * (1.0 - d) }
            },
        );
        let lum = |c: [f32; 4]| luminosity([c[0], c[1], c[2]]);
        assert!((lum(blend_one(BlendMode::Color, s, d)) - lum(d)).abs() < 1e-4);
        assert!((lum(blend_one(BlendMode::Luminosity, s, d)) - lum(s)).abs() < 1e-4);
    }

    #[test]
    fn porter_duff_alpha() {
        let (s, d) = ([0.3, 0.0, 0.0, 0.6], [0.0, 0.2, 0.0, 0.5]);
        let a = |m| blend_one(m, s, d)[3];
        assert!((a(BlendMode::SrcOver) - 0.8).abs() < 1e-6);
        assert!((a(BlendMode::Xor) - 0.5).abs() < 1e-6);
        assert!((a(BlendMode::SrcAtop) - 0.5).abs() < 1e-6);
        assert!((a(BlendMode::DstAtop) - 0.6).abs() < 1e-6);
        assert!((a(BlendMode::SrcOut) - 0.3).abs() < 1e-6);
        assert_eq!(a(BlendMode::Clear), 0.0);
        for m in BlendMode::ALL {
            assert_eq!(BlendMode::from_index(m as u32), Some(m));
            if m.transparent_keeps_dst() {
                let out = blend_one(m, [0.0; 4], d);
                assert!((0..4).all(|k| (out[k] - d[k]).abs() < 1e-6), "{m:?}");
            }
        }
    }
}
