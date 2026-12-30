//! `MeasuredText` and `LineBreaker`: paragraphs.

use std::sync::Arc;

use bareapk_gfx::text::{
    Hyphenation, Line, LineBreakStyle, LineOptions, MeasuredText, Run, RunKind, Strategy, break_lines,
};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::measure::set_rect;
use super::{PaintPeer, out_of_bounds, shared};
use crate::raw::nothing;

/// The Rust side of a `MeasuredText`.
pub(crate) struct MeasuredPeer(Arc<MeasuredText>);

impl MeasuredPeer {
    #[allow(dead_code)] // The natives of the canvas call it.
    pub fn measured(&self) -> Arc<MeasuredText> {
        self.0.clone()
    }
}

type Builder = Mutex<Vec<Run>>;
type M = Peer<MeasuredPeer>;

fn range(env: &Env, start: i32, end: i32) -> Result<std::ops::Range<usize>, Thrown> {
    let found = usize::try_from(start).ok().zip(usize::try_from(end).ok()).filter(|(s, e)| s <= e);
    found.map(|(s, e)| s..e).ok_or_else(|| out_of_bounds(env))
}

#[allow(clippy::too_many_arguments)] // The native method has them.
fn add_style(
    env: &Env,
    builder: Peer<Builder>,
    paint: Peer<PaintPeer>,
    style: i32,
    _words: i32,
    start: i32,
    end: i32,
    rtl: bool,
) -> Result<(), Thrown> {
    let breaks = LineBreakStyle::from_index(style as u32).unwrap_or_default();
    let kind = RunKind::Text { style: Arc::new(paint.text()), rtl, breaks };
    builder.lock().push(Run { range: range(env, start, end)?, kind });
    Ok(())
}

fn add_replacement(
    env: &Env,
    builder: Peer<Builder>,
    paint: Peer<PaintPeer>,
    start: i32,
    end: i32,
    width: f32,
) -> Result<(), Thrown> {
    let kind = RunKind::Replacement { width, locales: paint.0.lock().locales.clone() };
    builder.lock().push(Run { range: range(env, start, end)?, kind });
    Ok(())
}

fn build(
    env: &Env,
    builder: Peer<Builder>,
    _hint: Option<M>,
    text: Ref,
    hyphenate: bool,
    _layout: bool,
    fast: bool,
) -> Result<M, Thrown> {
    let text = env.read_array::<u16>(text)?;
    let runs = std::mem::take(&mut *builder.lock());
    if runs.iter().any(|r| r.range.end > text.len()) {
        return Err(out_of_bounds(env));
    }
    let shared = shared(env);
    let made = env.blocking(|| MeasuredText::new(&text, runs, shared.rules(), hyphenate, fast));
    Ok(Peer::new(env, MeasuredPeer(Arc::new(made))))
}

/// Checks a part of the text that was measured.
fn part(
    env: &Env,
    measured: &M,
    text: &[u16],
    start: i32,
    end: i32,
) -> Result<std::ops::Range<usize>, Thrown> {
    let range = range(env, start, end)?;
    if range.end > text.len() || range.end > measured.0.widths.len() {
        return Err(out_of_bounds(env));
    }
    Ok(range)
}

fn round(v: f32) -> i64 {
    (v + 0.5).floor() as i64
}

struct Breaker {
    strategy: Strategy,
    hyphenation: Hyphenation,
    justified: bool,
    indents: Vec<f32>,
}

fn new_breaker(
    env: &Env,
    strategy: i32,
    hyphenation: i32,
    justified: bool,
    indents: Ref,
) -> Result<Peer<Breaker>, Thrown> {
    let strategy = match strategy {
        1 => Strategy::HighQuality,
        2 => Strategy::Balanced,
        _ => Strategy::Simple,
    };
    let hyphenation = match hyphenation {
        1 => Hyphenation::Normal,
        2 => Hyphenation::Full,
        _ => Hyphenation::None,
    };
    let indents = if indents.is_null() { Vec::new() } else { env.read_array::<i32>(indents)? };
    let indents = indents.into_iter().map(|i| i as f32).collect();
    Ok(Peer::new(env, Breaker { strategy, hyphenation, justified, indents }))
}

#[allow(clippy::too_many_arguments)] // The native method has them.
fn compute(
    env: &Env,
    breaker: Peer<Breaker>,
    text: Ref,
    measured: M,
    length: i32,
    first_width: f32,
    first_lines: i32,
    width: f32,
    tabs: Ref,
    tab_width: f32,
    indent_offset: i32,
) -> Result<Peer<Vec<Line>>, Thrown> {
    let text = env.array_range::<u16>(text, 0, length)?.to_vec();
    if text.len() > measured.0.widths.len() {
        return Err(out_of_bounds(env));
    }
    let options = LineOptions {
        strategy: breaker.strategy,
        hyphenation: breaker.hyphenation,
        justified: breaker.justified,
        first_width,
        first_lines: first_lines.max(0) as usize,
        width,
        indents: breaker.indents.clone(),
        indent_offset: indent_offset.max(0) as usize,
        tabs: if tabs.is_null() { Vec::new() } else { env.read_array::<f32>(tabs)? },
        tab_width,
    };
    let (shared, measured) = (shared(env), measured.0.clone());
    Ok(Peer::new(env, env.blocking(|| break_lines(&text, &measured, shared.rules(), &options))))
}

fn line(env: &Env, lines: &[Line], index: i32) -> Result<Line, Thrown> {
    lines.get(index as usize).copied().ok_or_else(|| out_of_bounds(env))
}

pub(super) fn register(reg: &mut Registry) {
    type L = Peer<Vec<Line>>;
    reg.class("android/graphics/text/MeasuredText$Builder")
        .method("nInitBuilder", "()J", |env: &Env| Peer::new(env, Builder::default()))
        .method("nAddStyleRun", "(JJIIIIZ)V", add_style)
        .method("nAddReplacementRun", "(JJIIF)V", add_replacement)
        .method("nBuildMeasuredText", "(JJ[CZZZ)J", build)
        .method("nFreeBuilder", "(J)V", |_: &Env, builder: Peer<Builder>| builder.free());
    reg.class("android/graphics/text/MeasuredText")
        .method("nGetReleaseFunc", "()J", |env: &Env| M::finalizer(env))
        .method("nGetWidth", "(JII)F", |env: &Env, m: M, start: i32, end: i32| {
            let range = range(env, start, end)?;
            m.0.widths.get(range).map(|w| w.iter().sum::<f32>()).ok_or_else(|| out_of_bounds(env))
        })
        .method("nGetCharWidthAt", "(JI)F", |env: &Env, m: M, at: i32| {
            m.0.widths.get(at as usize).copied().ok_or_else(|| out_of_bounds(env))
        })
        .method("nGetMemoryUsage", "(J)I", |_: &Env, m: M| (m.0.widths.len() * 4) as i32)
        .method(
            "nGetBounds",
            "(J[CIILandroid/graphics/Rect;)V",
            |env: &Env, m: M, text: Ref, start: i32, end: i32, out: Ref| {
                let text = env.read_array::<u16>(text)?;
                let range = part(env, &m, &text, start, end)?;
                set_rect(env, out, &m.0.bounds(&text, range))
            },
        )
        .method("nGetExtent", "(J[CII)J", |env: &Env, m: M, text: Ref, start: i32, end: i32| {
            let text = env.read_array::<u16>(text)?;
            let extent = m.0.extent(&text, part(env, &m, &text, start, end)?);
            Ok::<i64, Thrown>(round(extent.ascent) << 32 | (round(extent.descent) & 0xffff_ffff))
        });
    const BREAKER: &str = "android/graphics/text/LineBreaker";
    reg.class(BREAKER)
        .method("nInit", "(IIZ[I)J", new_breaker)
        .method("nGetReleaseFunc", "()J", |env: &Env| Peer::<Breaker>::finalizer(env))
        .method("nGetReleaseResultFunc", "()J", |env: &Env| L::finalizer(env))
        .method("nComputeLineBreaks", "(J[CJIFIF[FFI)J", compute)
        .method("nGetLineCount", "(J)I", |_: &Env, lines: L| lines.len() as i32)
        .method("nGetLineBreakOffset", "(JI)I", |env: &Env, l: L, i: i32| {
            Ok::<_, Thrown>(line(env, &l, i)?.end as i32)
        })
        .method("nGetLineWidth", "(JI)F", |env: &Env, l: L, i: i32| Ok::<_, Thrown>(line(env, &l, i)?.width))
        .method("nGetLineAscent", "(JI)F", |env: &Env, l: L, i: i32| {
            Ok::<_, Thrown>(line(env, &l, i)?.ascent)
        })
        .method("nGetLineDescent", "(JI)F", |env: &Env, l: L, i: i32| {
            Ok::<_, Thrown>(line(env, &l, i)?.descent)
        })
        .method("nGetLineFlag", "(JI)I", |env: &Env, l: L, i: i32| {
            Ok::<_, Thrown>(line(env, &l, i)?.flags())
        });
    // The patterns are read when a text needs them.
    nothing(reg, "android/text/Hyphenator", &[("nInit", "()V")]);
}
