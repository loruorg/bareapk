//! Drawing calls for text.

use std::sync::Arc;

use bareapk_gfx::canvas::{GlyphRun, Op, Paint};
use bareapk_gfx::geom::{Rect, pt};
use bareapk_gfx::path::PathMeasure;
use bareapk_gfx::text::{Bidi, Chosen, Glyph, Layout, TextStyle};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::super::peers::{PathPeer, floats_at};
use super::CanvasPeer;
use crate::natives::text::{FontPeer, MeasuredPeer, PaintPeer, chars, units};

type C = Peer<CanvasPeer>;
type P = Peer<PaintPeer>;

/// A text with the part of it that is drawn, in the order that the methods of Java have.
struct Words {
    text: Vec<u16>,
    start: i32,
    count: i32,
    bidi: Bidi,
}

/// Letters that are ready to be drawn, and what the paint says about lines.
struct Laid {
    run: Arc<GlyphRun>,
    paint: Paint,
    /// How far left of its point the text begins.
    shift: f32,
    under: bool,
    through: bool,
}

/// The places and sizes of the lines at letters, as parts of the text size.
const UNDER: (f32, f32) = (1.0 / 9.0 - 0.5 / 18.0, 1.0 / 18.0);
const THROUGH: (f32, f32) = (-6.0 / 21.0 - 0.5 / 18.0, 1.0 / 18.0);

fn bidi(number: i32) -> Bidi {
    Bidi::from_index(number as u32).unwrap_or(Bidi::Ltr)
}

impl Words {
    /// All of a text that stands alone.
    fn whole(text: Vec<u16>, flags: i32) -> Self {
        Self { count: text.len() as i32, text, start: 0, bidi: bidi(flags) }
    }

    /// A run in a text around it, with a known direction. The context has the first and the last unit.
    fn run(text: Vec<u16>, start: i32, count: i32, rtl: bool) -> Self {
        Self { text, start, count, bidi: if rtl { Bidi::ForceRtl } else { Bidi::ForceLtr } }
    }

    fn lay(&self, env: &Env, paint: &PaintPeer) -> Result<Laid, Thrown> {
        let state = paint.0.lock().clone();
        let range = usize::try_from(self.start).ok().zip(usize::try_from(self.count).ok());
        let range = range.map(|(start, count)| start..start + count).filter(|r| r.end <= self.text.len());
        let range = range.ok_or_else(|| {
            env.throw("java/lang/ArrayIndexOutOfBoundsException", "the run is outside of its text")
        })?;
        let style = state.text();
        let layout = Layout::new(&self.text, range, self.bidi, &style, state.start_edit, state.end_edit);
        // Places are for whole sizes, and letters are as large as the paint says.
        let drawn = TextStyle { size: state.size, hinting: style.hinting && !style.linear, ..style };
        let run = GlyphRun::new(&layout, &drawn);
        let (under, through) = state.lines();
        Ok(Laid {
            shift: state.align() * layout.advance,
            run: Arc::new(run),
            paint: state.draw,
            under,
            through,
        })
    }
}

impl CanvasPeer {
    fn letters(&self, laid: Laid, x: f32, y: f32) {
        let Laid { run, paint, shift, under, through } = laid;
        let x = x - shift;
        let (under, through) = (self.flag(under, super::UNDERLINE), self.flag(through, super::STRIKE_THRU));
        let paint = Arc::new(self.paint(paint));
        let (width, size) = (run.advance, run.fonts.first().map_or(0.0, |f| f.size));
        let line = |top: f32, height: f32| Rect::new(x, y + top, x + width, y + top + height.max(1.0));
        let metrics = run.fonts.first().map(|f| f.metrics());
        self.op(Op::Text(run, pt(x, y), paint.clone()));
        if under {
            let own = metrics.filter(|m| m.underline_thickness > 0.0);
            let (top, height) = own
                .map_or((UNDER.0 * size, UNDER.1 * size), |m| (m.underline_position, m.underline_thickness));
            self.op(Op::Rect(line(top, height), paint.clone()));
        }
        if through {
            self.op(Op::Rect(line(THROUGH.0 * size, THROUGH.1 * size), paint));
        }
    }

    fn on_path(&self, laid: Laid, path: &PathPeer, along: f32, above: f32) {
        let path = path.get();
        let align = if laid.run.advance > 0.0 { laid.shift / laid.run.advance } else { 0.0 };
        let length = if align > 0.0 { PathMeasure::new(&path, false).length() } else { 0.0 };
        let along = along - align * (laid.run.advance - length);
        let paint = Arc::new(self.paint(laid.paint));
        self.op(Op::TextOnPath { run: laid.run, path, along, above, paint });
    }
}

fn draw_run(
    env: &Env,
    c: C,
    text: Vec<u16>,
    start: i32,
    count: i32,
    (x, y): (f32, f32),
    rtl: bool,
    p: &PaintPeer,
) -> Result<(), Thrown> {
    c.letters(Words::run(text, start, count, rtl).lay(env, p)?, x, y);
    Ok(())
}

fn run_of_chars(
    env: &Env,
    c: C,
    text: Ref,
    start: i32,
    count: i32,
    around: i32,
    around_count: i32,
    x: f32,
    y: f32,
    rtl: bool,
    p: P,
    _measured: Option<Peer<MeasuredPeer>>,
) -> Result<(), Thrown> {
    // Text that was measured before comes by paragraphs, and names an environment that goes beyond the last one.
    let around_count = around_count.min(env.elements::<u16>(text)?.len() as i32 - around);
    let text = chars(env, text, around, around_count)?;
    draw_run(env, c, text, start - around, count, (x, y), rtl, &p)
}

fn run_of_string(
    env: &Env,
    c: C,
    text: Ref,
    start: i32,
    end: i32,
    around: i32,
    around_end: i32,
    x: f32,
    y: f32,
    rtl: bool,
    p: P,
) -> Result<(), Thrown> {
    let text = units(env, text, around, around_end - around)?;
    draw_run(env, c, text, start - around, end - start, (x, y), rtl, &p)
}

/// Letters of one font at given places.
fn draw_glyphs(
    env: &Env,
    c: C,
    numbers: Ref,
    places: Ref,
    first: i32,
    first_place: i32,
    count: i32,
    font: Peer<FontPeer>,
    p: P,
) -> Result<(), Thrown> {
    let numbers = env.array_range::<i32>(numbers, first, count)?.to_vec();
    let places = floats_at(env, places, first_place, count.saturating_mul(2))?;
    let state = p.0.lock().clone();
    let style = TextStyle { size: state.size, ..state.text() };
    let chosen = Chosen { face: font.0.face(env)?.clone(), fake_bold: false, fake_italic: false };
    let glyphs = numbers
        .iter()
        .zip(places.as_chunks::<2>().0)
        .map(|(id, [x, y])| Glyph { font: 0, id: u32::from(*id as u16), x: *x, y: *y })
        .collect();
    let run = GlyphRun { fonts: vec![style.scaled(&chosen)], glyphs, subpixel: style.subpixel, advance: 0.0 };
    let paint = Arc::new(c.paint(state.draw));
    c.op(Op::Text(Arc::new(run), pt(0.0, 0.0), paint));
    Ok(())
}

/// `Paint.getTextPath`: the outlines of letters.
fn path_of(env: &Env, p: &PaintPeer, words: Words, x: f32, y: f32, to: &PathPeer) -> Result<(), Thrown> {
    let laid = words.lay(env, p)?;
    let path = laid.run.path(x - laid.shift, y);
    // Lines and thick letters are part of the outline, but the style of the paint is not.
    to.set(Arc::new(path));
    Ok(())
}

pub(super) fn register_paths(reg: &mut Registry) {
    type To = Peer<PathPeer>;
    reg.class("android/graphics/Paint")
        .method(
            "nGetTextPath",
            "(JI[CIIFFJ)V",
            |env: &Env, p: P, flags: i32, text: Ref, start: i32, count: i32, x: f32, y: f32, to: To| {
                path_of(env, &p, Words::whole(chars(env, text, start, count)?, flags), x, y, &to)
            },
        )
        .method(
            "nGetTextPath",
            "(JILjava/lang/String;IIFFJ)V",
            |env: &Env, p: P, flags: i32, text: Ref, start: i32, end: i32, x: f32, y: f32, to: To| {
                path_of(env, &p, Words::whole(units(env, text, start, end - start)?, flags), x, y, &to)
            },
        );
}

pub(super) fn register(reg: &mut Registry, class: &str) {
    reg.class(class)
        .method(
            "nDrawText",
            "(J[CIIFFIJ)V",
            |env: &Env, c: C, text: Ref, start: i32, count: i32, x: f32, y: f32, flags: i32, p: P| {
                let words = Words::whole(chars(env, text, start, count)?, flags);
                c.letters(words.lay(env, &p)?, x, y);
                Ok::<(), Thrown>(())
            },
        )
        .method(
            "nDrawText",
            "(JLjava/lang/String;IIFFIJ)V",
            |env: &Env, c: C, text: Ref, start: i32, end: i32, x: f32, y: f32, flags: i32, p: P| {
                let words = Words::whole(units(env, text, start, end - start)?, flags);
                c.letters(words.lay(env, &p)?, x, y);
                Ok::<(), Thrown>(())
            },
        )
        .method("nDrawTextRun", "(J[CIIIIFFZJJ)V", run_of_chars)
        .method("nDrawTextRun", "(JLjava/lang/String;IIIIFFZJ)V", run_of_string)
        .method(
            "nDrawTextOnPath",
            "(J[CIIJFFIJ)V",
            |env: &Env,
             c: C,
             text: Ref,
             start: i32,
             count: i32,
             path: Peer<PathPeer>,
             along: f32,
             above: f32,
             flags: i32,
             p: P| {
                let words = Words::whole(chars(env, text, start, count)?, flags);
                c.on_path(words.lay(env, &p)?, &path, along, above);
                Ok::<(), Thrown>(())
            },
        )
        .method(
            "nDrawTextOnPath",
            "(JLjava/lang/String;JFFIJ)V",
            |env: &Env, c: C, text: Ref, path: Peer<PathPeer>, along: f32, above: f32, flags: i32, p: P| {
                let count = env.text(text).len() as i32;
                let words = Words::whole(units(env, text, 0, count)?, flags);
                c.on_path(words.lay(env, &p)?, &path, along, above);
                Ok::<(), Thrown>(())
            },
        )
        .method("nDrawGlyphs", "(J[I[FIIIJJ)V", draw_glyphs);
}
