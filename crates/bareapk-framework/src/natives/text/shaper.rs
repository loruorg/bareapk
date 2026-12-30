//! `TextRunShaper` and `GraphemeBreak`: glyphs with their places, and where a cursor can stand.

use bareapk_gfx::text::{Layout, is_grapheme_break};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::fonts::{Font, FontPeer};
use super::measure::Piece;
use super::{PaintPeer, chars, out_of_bounds, units};

/// The Rust side of `PositionedGlyphs`.
struct Shaped {
    layout: Layout,
    ascent: f32,
    descent: f32,
}

fn shape(env: &Env, paint: &PaintPeer, text: &[u16], piece: Piece) -> Result<Peer<Shaped>, Thrown> {
    let layout = piece.layout(env, text, paint)?;
    let extent = piece.extent(env, text, &paint.text())?;
    Ok(Peer::new(env, Shaped { layout, ascent: extent.ascent, descent: extent.descent }))
}

/// Sets for each unit of `start..end` if a cursor can stand before it.
fn find_breaks(env: &Env, advances: Ref, text: Ref, start: i32, end: i32, out: Ref) -> Result<(), Thrown> {
    let (widths, text) = (env.read_array::<f32>(advances)?, env.read_array::<u16>(text)?);
    let range = usize::try_from(start).ok().zip(usize::try_from(end).ok());
    let fits = |(start, end): &(usize, usize)| {
        start <= end && *end <= widths.len() && *end <= text.len() && end - start <= env.array_len(out)
    };
    let (start, end) = range.filter(fits).ok_or_else(|| out_of_bounds(env))?;
    let count = end - start;
    let breaks: Vec<bool> = (start..end)
        .map(|offset| is_grapheme_break(Some(&widths[start..end]), &text, start, count, offset))
        .collect();
    env.elements::<bool>(out)?.write(0, &breaks);
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    type P = Peer<PaintPeer>;
    type S = Peer<Shaped>;
    reg.class("android/graphics/text/TextRunShaper")
        .method(
            "nativeShapeTextRun",
            "([CIIIIZJ)J",
            |env: &Env, text: Ref, start: i32, count: i32, from: i32, all: i32, rtl: bool, paint: P| {
                let text = chars(env, text, from, all)?;
                shape(env, &paint, &text, Piece::run(start - from, count, rtl))
            },
        )
        .method(
            "nativeShapeTextRun",
            "(Ljava/lang/String;IIIIZJ)J",
            |env: &Env, text: Ref, start: i32, count: i32, from: i32, all: i32, rtl: bool, paint: P| {
                let text = units(env, text, from, all)?;
                shape(env, &paint, &text, Piece::run(start - from, count, rtl))
            },
        );
    let glyph = |env: &Env, shaped: &S, i: i32| {
        shaped.layout.glyphs.get(i as usize).copied().ok_or_else(|| out_of_bounds(env))
    };
    reg.class("android/graphics/text/PositionedGlyphs")
        .method("nReleaseFunc", "()J", |env: &Env| S::finalizer(env))
        .method("nGetGlyphCount", "(J)I", |_: &Env, s: S| s.layout.glyphs.len() as i32)
        .method("nGetTotalAdvance", "(J)F", |_: &Env, s: S| s.layout.advance)
        .method("nGetAscent", "(J)F", |_: &Env, s: S| s.ascent)
        .method("nGetDescent", "(J)F", |_: &Env, s: S| s.descent)
        .method("nGetGlyphId", "(JI)I", move |env: &Env, s: S, i: i32| {
            Ok::<_, Thrown>(glyph(env, &s, i)?.id as i32)
        })
        .method("nGetX", "(JI)F", move |env: &Env, s: S, i: i32| Ok::<_, Thrown>(glyph(env, &s, i)?.x))
        .method("nGetY", "(JI)F", move |env: &Env, s: S, i: i32| Ok::<_, Thrown>(glyph(env, &s, i)?.y))
        .method("nGetFont", "(JI)J", move |env: &Env, s: S, i: i32| {
            let font = &s.layout.fonts[usize::from(glyph(env, &s, i)?.font)];
            Ok::<_, Thrown>(Peer::new(env, FontPeer(Font::of_face(env, &font.face))))
        });
    reg.class("android/graphics/text/GraphemeBreak").method("nIsGraphemeBreak", "([F[CII[Z)V", find_breaks);
}
