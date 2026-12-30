//! `Paint` and the widths of text.

use std::ops::Range;

use bareapk_gfx::text::{
    self as gfx, Bidi, CursorMove, Extent, Layout, TextStyle, advance_to, distribute, move_cursor, offset_for,
};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::{PaintPeer, chars, out_of_bounds, units};

/// A part of a text and its direction. What is around it counts where letters join.
#[derive(Clone, Copy)]
pub(super) struct Piece {
    start: i32,
    count: i32,
    bidi: Bidi,
}

impl Piece {
    pub fn new(start: i32, count: i32, bidi: i32) -> Self {
        Self { start, count, bidi: Bidi::from_index(bidi as u32).unwrap_or(Bidi::Ltr) }
    }

    /// Text whose direction is known.
    pub fn run(start: i32, count: i32, rtl: bool) -> Self {
        Self { start, count, bidi: if rtl { Bidi::ForceRtl } else { Bidi::ForceLtr } }
    }

    pub fn range(&self, env: &Env, text: &[u16]) -> Result<Range<usize>, Thrown> {
        let range = usize::try_from(self.start).ok().zip(usize::try_from(self.count).ok());
        let range = range.and_then(|(start, count)| Some(start..start.checked_add(count)?));
        range.filter(|r| r.end <= text.len()).ok_or_else(|| out_of_bounds(env))
    }

    pub fn extent(&self, env: &Env, text: &[u16], style: &TextStyle) -> Result<Extent, Thrown> {
        Ok(gfx::extent(text, self.range(env, text)?, self.bidi, style))
    }

    pub fn layout(&self, env: &Env, text: &[u16], paint: &PaintPeer) -> Result<Layout, Thrown> {
        let range = self.range(env, text)?;
        let (style, start, end) = parts(paint);
        Ok(Layout::new(text, range, self.bidi, &style, start, end))
    }

    fn width(&self, env: &Env, text: &[u16], paint: &PaintPeer) -> Result<f32, Thrown> {
        let range = self.range(env, text)?;
        let (style, start, end) = parts(paint);
        Ok(gfx::measure(text, range, self.bidi, &style, (start, end), None))
    }

    /// The width of each unit, and of all.
    fn widths(&self, env: &Env, text: &[u16], paint: &PaintPeer) -> Result<(Vec<f32>, f32), Thrown> {
        let range = self.range(env, text)?;
        let (style, start, end) = parts(paint);
        let mut out = vec![0.0; range.len()];
        let all = gfx::measure(text, range, self.bidi, &style, (start, end), Some(&mut out));
        Ok((out, all))
    }
}

fn parts(paint: &PaintPeer) -> (TextStyle, gfx::StartEdit, gfx::EndEdit) {
    let state = paint.0.lock();
    (state.text(), state.start_edit, state.end_edit)
}

/// Copies values into a `float[]` from an index on.
fn store(env: &Env, to: Ref, index: i32, values: &[f32]) -> Result<(), Thrown> {
    let array = env.elements::<f32>(to)?;
    match usize::try_from(index).ok().filter(|i| i + values.len() <= array.len()) {
        Some(index) => {
            array.write(index, values);
            Ok(())
        }
        None => Err(out_of_bounds(env)),
    }
}

/// How many units fit into a width. `forward` starts at the first one, else the last one is first.
fn break_text(
    env: &Env,
    paint: &PaintPeer,
    text: &[u16],
    forward: bool,
    most: f32,
    bidi: i32,
    measured: Ref,
) -> Result<i32, Thrown> {
    let (widths, _) = Piece::new(0, text.len() as i32, bidi).widths(env, text, paint)?;
    let (count, sum) = fitting(&widths, forward, most);
    if !measured.is_null() && env.array_len(measured) > 0 {
        store(env, measured, 0, &[sum])?;
    }
    Ok(count as i32)
}

fn fitting(widths: &[f32], forward: bool, most: f32) -> (usize, f32) {
    let (mut count, mut sum) = (0, 0.0);
    for i in 0..widths.len() {
        let width = widths[if forward { i } else { widths.len() - 1 - i }];
        if sum + width > most {
            break;
        }
        // Backwards, the last units of a cluster have no width, and the cluster counts as a whole.
        if forward || width != 0.0 {
            count = i + 1;
        }
        sum += width;
    }
    (count, sum)
}

fn advances(
    env: &Env,
    paint: &PaintPeer,
    text: &[u16],
    piece: Piece,
    out: Ref,
    at: i32,
) -> Result<f32, Thrown> {
    if out.is_null() {
        return piece.width(env, text, paint);
    }
    let (widths, all) = piece.widths(env, text, paint)?;
    store(env, out, at, &widths)?;
    Ok(all)
}

/// `Paint.getTextRunCursor`. The offsets count from the start of the text.
fn cursor(
    env: &Env,
    paint: &PaintPeer,
    text: &[u16],
    piece: Piece,
    offset: i32,
    to: i32,
) -> Result<i32, Thrown> {
    let (widths, _) = piece.widths(env, text, paint)?;
    let range = piece.range(env, text)?;
    let to = match to {
        0 => CursorMove::After,
        1 => CursorMove::AtOrAfter,
        2 => CursorMove::Before,
        3 => CursorMove::AtOrBefore,
        _ => CursorMove::At,
    };
    let offset = usize::try_from(offset).map_err(|_| out_of_bounds(env))?.clamp(range.start, range.end);
    // -1 says that the offset is no place for a cursor.
    Ok(move_cursor(Some(&widths), text, range.start, range.len(), offset, to).map_or(-1, |o| o as i32))
}

fn run_advance(
    env: &Env,
    paint: &PaintPeer,
    text: &[u16],
    piece: Piece,
    offset: i32,
    out: Option<(Ref, i32)>,
) -> Result<f32, Thrown> {
    let range = piece.range(env, text)?;
    if offset == piece.start + piece.count && out.is_none() {
        return piece.width(env, text, paint);
    }
    let offset = usize::try_from(offset).map_err(|_| out_of_bounds(env))?.clamp(range.start, range.end);
    let (mut widths, _) = piece.widths(env, text, paint)?;
    let result = advance_to(&widths, text, range.start, range.len(), offset);
    if let Some((out, at)) = out {
        distribute(&mut widths, text, range.start, range.len());
        store(env, out, at, &widths)?;
    }
    Ok(result)
}

fn bounds(env: &Env, paint: &PaintPeer, text: &[u16], bidi: i32, out: Ref) -> Result<(), Thrown> {
    let piece = Piece::new(0, text.len() as i32, bidi);
    let (style, start, end) = parts(paint);
    let r = gfx::text_bounds(text, 0..text.len(), piece.bidi, &style, (start, end));
    set_rect(env, out, &r)
}

/// Sets a `Rect` to the whole pixels around a rectangle.
pub(super) fn set_rect(env: &Env, out: Ref, r: &bareapk_gfx::geom::Rect) -> Result<(), Thrown> {
    let r = r.round_out();
    env.set_field(out, "left", r.left)?;
    env.set_field(out, "top", r.top)?;
    env.set_field(out, "right", r.right)?;
    env.set_field(out, "bottom", r.bottom)
}

/// The glyph that many fonts have for a space. It stays in place where letters became one sign.
const SPACE_GLYPH: u32 = 3;

fn count_signs(layout: &Layout) -> usize {
    let is_filler = |(i, g): (usize, &gfx::Glyph)| {
        g.id == SPACE_GLYPH && layout.advances.get(i).copied().unwrap_or(0.0) == 0.0
    };
    layout.glyphs.iter().enumerate().filter(|g| !is_filler(*g)).count()
}

fn is_missing(layout: &Layout) -> bool {
    layout.glyphs.iter().any(|g| g.id == 0)
}

/// `Paint.hasGlyph`: if the fonts have one sign for the whole text.
fn has_glyph(env: &Env, paint: P, bidi: i32, text: String) -> Result<bool, Thrown> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let fonts = paint.text().fonts;
    let signs: Vec<u32> = text.chars().map(u32::from).collect();
    // A lone half of a pair became this sign when the text was read.
    if signs.contains(&0xfffd) {
        return Ok(false);
    }
    for (i, pair) in signs.windows(2).enumerate() {
        if matches!(pair[1], 0xfe00..=0xfe0f | 0xe0100..=0xe01ef) {
            if !fonts.has_variation_selector(pair[0], pair[1]) {
                return Ok(false);
            }
            if i == 0 && signs.len() == 2 {
                return Ok(true);
            }
        }
    }
    let lay_out = |text: &[u16]| Piece::new(0, text.len() as i32, bidi).layout(env, text, &paint);
    let layout = lay_out(&wide)?;
    let count = count_signs(&layout);
    if count == 0 || (count != 1 && signs.len() > 1) || is_missing(&layout) {
        return Ok(false);
    }
    const FLAG_LETTERS: std::ops::RangeInclusive<u32> = 0x1f1e6..=0x1f1ff;
    if signs.len() == 2 && signs.iter().all(|c| FLAG_LETTERS.contains(c)) {
        // Fonts draw one sign for all flags that they do not know, also for the one of the unknown land ZZ.
        let unknown: Vec<u16> = "\u{1f1ff}\u{1f1ff}".encode_utf16().collect();
        let unknown = lay_out(&unknown)?;
        if unknown.glyphs.len() == 1 && !is_missing(&unknown) {
            return Ok(unknown.glyphs[0].id != layout.glyphs[0].id);
        }
    }
    Ok(true)
}

type P = Peer<PaintPeer>;

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/Paint")
        .method(
            "nBreakText",
            "(J[CIIFI[F)I",
            |env: &Env, p: P, text: Ref, at: i32, count: i32, most: f32, bidi: i32, out: Ref| {
                // A negative count asks for the end of the text.
                let text = chars(env, text, at, count.saturating_abs())?;
                break_text(env, &p, &text, count >= 0, most, bidi, out)
            },
        )
        .method(
            "nBreakText",
            "(JLjava/lang/String;ZFI[F)I",
            |env: &Env, p: P, text: Ref, forward: bool, most: f32, bidi: i32, out: Ref| {
                let len = if text.is_null() { 0 } else { env.text(text).len() as i32 };
                break_text(env, &p, &units(env, text, 0, len)?, forward, most, bidi, out)
            },
        )
        .method(
            "nGetTextAdvances",
            "(J[CIIIII[FI)F",
            |env: &Env,
             p: P,
             text: Ref,
             at: i32,
             n: i32,
             from: i32,
             all: i32,
             bidi: i32,
             out: Ref,
             to: i32| {
                let text = chars(env, text, from, all)?;
                advances(env, &p, &text, Piece::new(at - from, n, bidi), out, to)
            },
        )
        .method(
            "nGetTextAdvances",
            "(JLjava/lang/String;IIIII[FI)F",
            |env: &Env,
             p: P,
             text: Ref,
             at: i32,
             end: i32,
             from: i32,
             to: i32,
             bidi: i32,
             out: Ref,
             i: i32| {
                let text = units(env, text, from, to - from)?;
                advances(env, &p, &text, Piece::new(at - from, end - at, bidi), out, i)
            },
        )
        .method(
            "nGetTextRunCursor",
            "(J[CIIIII)I",
            |env: &Env, _: Ref, p: P, text: Ref, from: i32, count: i32, dir: i32, offset: i32, to: i32| {
                let text = chars(env, text, 0, from.saturating_add(count))?;
                cursor(env, &p, &text, Piece::run(from, count, dir == 1), offset, to)
            },
        )
        .method(
            "nGetTextRunCursor",
            "(JLjava/lang/String;IIIII)I",
            |env: &Env, _: Ref, p: P, text: Ref, from: i32, end: i32, dir: i32, offset: i32, to: i32| {
                let text = units(env, text, 0, end)?;
                cursor(env, &p, &text, Piece::run(from, end - from, dir == 1), offset, to)
            },
        )
        .method(
            "nGetRunAdvance",
            "(J[CIIIIZI)F",
            |env: &Env, p: P, text: Ref, at: i32, end: i32, from: i32, to: i32, rtl: bool, offset: i32| {
                let text = chars(env, text, from, to - from)?;
                run_advance(env, &p, &text, Piece::run(at - from, end - at, rtl), offset - from, None)
            },
        )
        .method(
            "nGetRunCharacterAdvance",
            "(J[CIIIIZI[FI)F",
            |env: &Env,
             p: P,
             text: Ref,
             at: i32,
             end: i32,
             from: i32,
             to: i32,
             rtl: bool,
             offset: i32,
             out: Ref,
             i: i32| {
                let text = chars(env, text, from, to - from)?;
                let out = (!out.is_null()).then_some((out, i));
                run_advance(env, &p, &text, Piece::run(at - from, end - at, rtl), offset - from, out)
            },
        )
        .method(
            "nGetOffsetForAdvance",
            "(J[CIIIIZF)I",
            |env: &Env, p: P, text: Ref, at: i32, end: i32, from: i32, to: i32, rtl: bool, advance: f32| {
                let text = chars(env, text, from, to - from)?;
                let piece = Piece::run(at - from, end - at, rtl);
                let (widths, _) = piece.widths(env, &text, &p)?;
                let range = piece.range(env, &text)?;
                let offset = offset_for(&widths, &text, range.start, range.len(), advance);
                Ok::<i32, Thrown>(offset as i32 + from)
            },
        )
        .method(
            "nGetCharArrayBounds",
            "(J[CIIILandroid/graphics/Rect;)V",
            |env: &Env, p: P, text: Ref, at: i32, count: i32, bidi: i32, out: Ref| {
                bounds(env, &p, &chars(env, text, at, count)?, bidi, out)
            },
        )
        .method(
            "nGetStringBounds",
            "(JLjava/lang/String;IIILandroid/graphics/Rect;)V",
            |env: &Env, p: P, text: Ref, start: i32, end: i32, bidi: i32, out: Ref| {
                bounds(env, &p, &units(env, text, start, end - start)?, bidi, out)
            },
        )
        .method("nHasGlyph", "(JILjava/lang/String;)Z", has_glyph);
}

#[cfg(test)]
mod tests {
    use super::fitting;

    #[test]
    fn breaks_text_from_both_ends() {
        let widths = [5.0, 5.0, 0.0, 10.0];
        assert_eq!(fitting(&widths, true, 12.0), (3, 10.0));
        assert_eq!(fitting(&widths, false, 12.0), (1, 10.0));
        assert_eq!(fitting(&widths, false, 15.0), (3, 15.0));
        assert_eq!(fitting(&widths, true, 4.0), (0, 0.0));
    }
}
