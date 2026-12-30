//! `Paint` and the heights of lines.

use bareapk_gfx::text::Metrics;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::measure::Piece;
use super::paint::State;
use super::{PaintPeer, chars, units};

/// Heights of a line for `Paint.setElegantTextHeight`, in parts of 2048 of an em.
const ELEGANT_TOP: f32 = 2500.0;
const ELEGANT_BOTTOM: f32 = 1000.0;
const ELEGANT_ASCENT: f32 = 1900.0;
const ELEGANT_DESCENT: f32 = 500.0;

/// Lines below and through text, in parts of an em. Only the one below can have other values in a font.
const LINE_THICKNESS: f32 = 1.0 / 18.0;
const UNDERLINE_TOP: f32 = 1.0 / 9.0 - LINE_THICKNESS / 2.0;
const STRIKE_TOP: f32 = -6.0 / 21.0 - LINE_THICKNESS / 2.0;

/// The metrics of the first font of a paint.
fn of(state: &State) -> Metrics {
    let (size, scale_x, skew, bold, linear) = state.font_style();
    let primary = state.typeface().and_then(|t| t.primary());
    let mut out = primary.map(|f| f.scaled(size, scale_x, skew, bold, linear).metrics()).unwrap_or_default();
    if state.elegant {
        let part = |v: f32| size * v / 2048.0;
        (out.top, out.bottom) = (-part(ELEGANT_TOP), part(ELEGANT_BOTTOM));
        (out.ascent, out.descent) = (-part(ELEGANT_ASCENT), part(ELEGANT_DESCENT));
        out.leading = 0.0;
    }
    out
}

fn round(v: f32) -> i32 {
    (v + 0.5).floor() as i32
}

/// Fills a `Paint.FontMetrics` and gives the distance between lines.
pub(super) fn fill(env: &Env, m: &Metrics, out: Ref) -> Result<f32, Thrown> {
    if !out.is_null() {
        let all = [
            ("top", m.top),
            ("ascent", m.ascent),
            ("descent", m.descent),
            ("bottom", m.bottom),
            ("leading", m.leading),
        ];
        all.into_iter().try_for_each(|(name, value)| env.set_field(out, name, value))?;
    }
    Ok(m.descent - m.ascent + m.leading)
}

/// Fills a `Paint.FontMetricsInt` and gives the distance between lines.
fn fill_int(env: &Env, m: &Metrics, out: Ref) -> Result<i32, Thrown> {
    let (ascent, descent, leading) = (round(m.ascent), round(m.descent), round(m.leading));
    if !out.is_null() {
        let all = [
            ("top", m.top.floor() as i32),
            ("ascent", ascent),
            ("descent", descent),
            ("bottom", m.bottom.ceil() as i32),
            ("leading", leading),
        ];
        all.into_iter().try_for_each(|(name, value)| env.set_field(out, name, value))?;
    }
    Ok(descent - ascent + leading)
}

type P = Peer<PaintPeer>;

/// The heights of the fonts that a text needs, which can be more than those of the first font.
fn for_text(env: &Env, paint: &PaintPeer, text: Vec<u16>, piece: Piece, out: Ref) -> Result<(), Thrown> {
    let extent = piece.extent(env, &text, &paint.text())?;
    let mut m = of(&paint.0.lock());
    (m.ascent, m.descent) = (extent.ascent, extent.descent);
    (m.top, m.bottom) = (m.top.min(m.ascent), m.bottom.max(m.descent));
    fill_int(env, &m, out).map(|_| ())
}

pub(super) fn register(reg: &mut Registry) {
    let or = |value: f32, standard: f32, paint: &P| {
        if value == 0.0 { standard * paint.0.lock().size } else { value }
    };
    reg.class("android/graphics/Paint")
        .method("nAscent", "(J)F", |_: &Env, paint: P| of(&paint.0.lock()).ascent)
        .method("nDescent", "(J)F", |_: &Env, paint: P| of(&paint.0.lock()).descent)
        .method(
            "nGetFontMetrics",
            "(JLandroid/graphics/Paint$FontMetrics;)F",
            |env: &Env, paint: P, out: Ref| {
                let m = of(&paint.0.lock());
                fill(env, &m, out)
            },
        )
        .method(
            "nGetFontMetricsInt",
            "(JLandroid/graphics/Paint$FontMetricsInt;)I",
            |env: &Env, paint: P, out: Ref| {
                let m = of(&paint.0.lock());
                fill_int(env, &m, out)
            },
        )
        .method(
            "nGetFontMetricsIntForText",
            "(J[CIIIIZLandroid/graphics/Paint$FontMetricsInt;)V",
            |env: &Env,
             paint: P,
             text: Ref,
             start: i32,
             count: i32,
             from: i32,
             all: i32,
             rtl: bool,
             out: Ref| {
                let text = chars(env, text, from, all)?;
                for_text(env, &paint, text, Piece::run(start - from, count, rtl), out)
            },
        )
        .method(
            "nGetFontMetricsIntForText",
            "(JLjava/lang/String;IIIIZLandroid/graphics/Paint$FontMetricsInt;)V",
            |env: &Env,
             paint: P,
             text: Ref,
             start: i32,
             count: i32,
             from: i32,
             all: i32,
             rtl: bool,
             out: Ref| {
                let text = units(env, text, from, all)?;
                for_text(env, &paint, text, Piece::run(start - from, count, rtl), out)
            },
        )
        .method("nGetUnderlinePosition", "(J)F", move |_: &Env, paint: P| {
            let m = of(&paint.0.lock());
            or(m.underline_position, UNDERLINE_TOP, &paint)
        })
        .method("nGetUnderlineThickness", "(J)F", move |_: &Env, paint: P| {
            let m = of(&paint.0.lock());
            or(m.underline_thickness, LINE_THICKNESS, &paint)
        })
        .method("nGetStrikeThruPosition", "(J)F", |_: &Env, paint: P| STRIKE_TOP * paint.0.lock().size)
        .method("nGetStrikeThruThickness", "(J)F", |_: &Env, paint: P| LINE_THICKNESS * paint.0.lock().size);
}
