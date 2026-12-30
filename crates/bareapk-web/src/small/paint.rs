//! Draws boxes as calls on a canvas.

use std::sync::Arc;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::canvas::{DisplayList, GlyphRun, LayerPaint, Op, Paint, Recorder};
use bareapk_gfx::color::Color;
use bareapk_gfx::filter::{BlurStyle, MaskFilter};
use bareapk_gfx::geom::{Point, RRect, Rect, pt};
use bareapk_gfx::path::{Path, Segment};

use super::boxes::{Box, BoxId, Content, Field, Marker};
use super::fonts::Fonts;
use super::layout::Layout;
use super::lines::{Decoration, FramePart, Paragraph};
use super::style::{LineStyle, Mark, Style};

pub struct Painter<'a> {
    pub layout: &'a Layout<'a>,
    pub pictures: &'a [Bitmap],
    pub out: Recorder,
    /// The box whose background the whole page shows.
    canvas_box: Option<BoxId>,
    /// Ranges of the text that are marked, by box: found words.
    pub marks: &'a [(BoxId, std::ops::Range<usize>, bool)],
}

fn fill(color: u32) -> Arc<Paint> {
    Arc::new(Paint::fill(Color::from_argb(color)))
}

/// A darker colour, for the sides of a border that lie in the shadow.
fn dark(color: u32) -> u32 {
    let part = |shift: u32| ((color >> shift & 0xff) * 2 / 3) << shift;
    color & 0xff00_0000 | part(16) | part(8) | part(0)
}

/// Draws a whole document. Also gives the colour behind it, which can be none.
pub fn paint(
    layout: &Layout,
    root: BoxId,
    pictures: &[Bitmap],
    marks: &[(BoxId, std::ops::Range<usize>, bool)],
    height: f32,
) -> (DisplayList, u32) {
    let boxes = &layout.boxes;
    // The background of the root, or that of the body, covers the whole page.
    let body = match &boxes[root].content {
        Content::Blocks(children) => children.first().copied(),
        _ => None,
    };
    let of = |id: BoxId| boxes[id].style.own.background;
    let (canvas_box, background) = match (of(root), body) {
        (0, Some(body)) if of(body) != 0 => (Some(body), of(body)),
        (0, _) => (None, 0),
        (color, _) => (Some(root), color),
    };
    let size = (layout.window.0.ceil() as i32, height.ceil() as i32);
    let mut painter = Painter { layout, pictures, out: Recorder::new(size.0, size.1), canvas_box, marks };
    let b = &boxes[root];
    painter.block(root, b.x, b.y);
    (painter.out.finish(), background)
}

impl Painter<'_> {
    fn fonts(&self) -> &Fonts {
        self.layout.fonts
    }

    fn px(&self, css: f32) -> f32 {
        self.layout.px(css)
    }

    fn rounded(&self, b: &Box, rect: Rect) -> RRect {
        let radius = b.style.own.radius.map(|r| {
            let of = |whole: f32| self.layout.length(r, whole).unwrap_or(0.0);
            pt(of(rect.width()), of(rect.height()))
        });
        RRect::with_radii(rect, radius)
    }

    /// Draws a box with its corner at a place.
    fn block(&mut self, id: BoxId, x: f32, y: f32) {
        let layout = self.layout;
        let b = &layout.boxes[id];
        let own = &b.style.own;
        let y = y + layout.shift_down(id);
        if own.opacity <= 0.0 {
            return;
        }
        // Boxes have whole pixels, as in browsers.
        let rect = Rect::new(x.round(), y.round(), (x + b.width).round(), (y + b.height).round());
        let has_layer = own.opacity < 1.0;
        if has_layer {
            let paint = LayerPaint { alpha: own.opacity, ..LayerPaint::default() };
            self.out.push(Op::SaveLayer(None, Arc::new(paint)));
        }
        if b.style.inherited.is_visible {
            self.box_look(id, b, rect);
        }
        if let Some(marker) = &b.marker {
            self.marker(id, b, marker, x, y);
        }
        let clips = own.clips.0 || own.clips.1;
        if clips {
            let inner = Rect::new(
                rect.left + b.border[3],
                rect.top + b.border[0],
                rect.right - b.border[1],
                rect.bottom - b.border[2],
            );
            self.out.push(Op::Save);
            let shape = self.rounded(b, rect);
            if shape.is_rect() {
                self.out.push(Op::ClipRect(inner, false));
            } else {
                self.out.push(Op::ClipPath(Arc::new(Path::from_rrect(&shape)), false));
            }
        }
        match &b.content {
            Content::Blocks(children) | Content::Flex(children) => {
                for child in children {
                    let c = &layout.boxes[*child];
                    self.block(*child, x + c.x, y + c.y);
                }
            }
            Content::Lines(p) => self.paragraph(id, p, x + b.edge(3), y + b.edge(0), (x, y)),
            Content::Table(table) => {
                for row in table.rows.iter().filter(|r| r.style.own.background != 0) {
                    let left = x + b.edge(3);
                    let right = x + b.width - b.edge(1);
                    let area = Rect::new(
                        left.round(),
                        (y + row.y).round(),
                        right.round(),
                        (y + row.y + row.height).round(),
                    );
                    self.out.push(Op::Rect(area, fill(row.style.own.background)));
                }
                for child in table.cells.iter().map(|c| c.id).chain(table.caption) {
                    let c = &layout.boxes[child];
                    self.block(child, x + c.x, y + c.y);
                }
            }
            Content::Picture(at) => self.picture(b, *at, rect),
            Content::Field(field) => self.field(id, b, field, rect),
        }
        for above in &b.above {
            let c = &layout.boxes[*above];
            self.block(*above, x + c.x, y + c.y);
        }
        if clips {
            self.out.push(Op::Restore);
        }
        if has_layer {
            self.out.push(Op::Restore);
        }
    }

    /// Shadow, background and borders.
    fn box_look(&mut self, id: BoxId, b: &Box, rect: Rect) {
        let own = &b.style.own;
        let shape = self.rounded(b, rect);
        if let Some(shadow) = own.shadow {
            let mut paint = Paint::fill(Color::from_argb(shadow.color));
            // The blur of CSS is twice the deviation, and the radius of the platform is 1.73 times of it.
            let sigma = self.px(shadow.blur) / 2.0;
            paint.mask_filter =
                MaskFilter::blur((sigma - 0.5) / 0.57735, BlurStyle::Normal).filter(|_| sigma > 0.5);
            let moved = shape.offset(self.px(shadow.x), self.px(shadow.y));
            self.out.push(Op::Save);
            // Nothing of it shows through the box.
            self.out.push(Op::ClipPath(Arc::new(Path::from_rrect(&shape)), true));
            self.out.push(Op::RRect(moved, Arc::new(paint)));
            self.out.push(Op::Restore);
        }
        if own.background != 0 && self.canvas_box != Some(id) {
            let paint = fill(own.background);
            self.out.push(if shape.is_rect() { Op::Rect(rect, paint) } else { Op::RRect(shape, paint) });
        }
        self.borders(&b.style, b.border, rect, &shape);
    }

    fn borders(&mut self, style: &Style, width: [f32; 4], rect: Rect, shape: &RRect) {
        let own = &style.own;
        if width.iter().all(|w| *w <= 0.0) {
            return;
        }
        let color = |side: usize| own.border_color[side].unwrap_or(style.inherited.color);
        let is_same = (1..4)
            .all(|s| (color(s), own.border_style[s], width[s]) == (color(0), own.border_style[0], width[0]));
        if is_same && own.border_style[0] == LineStyle::Solid {
            let inner = shape.outset(-width[0], -width[0]);
            let paint = fill(color(0));
            return self.out.push(Op::DoubleRRect(std::boxed::Box::new((*shape, inner)), paint));
        }
        let (l, t, r, b) = (rect.left, rect.top, rect.right, rect.bottom);
        let (il, it, ir, ib) = (l + width[3], t + width[0], r - width[1], b - width[2]);
        // Each side with its slanted ends.
        let sides: [[Point; 4]; 4] = [
            [pt(l, t), pt(r, t), pt(ir, it), pt(il, it)],
            [pt(r, t), pt(r, b), pt(ir, ib), pt(ir, it)],
            [pt(r, b), pt(l, b), pt(il, ib), pt(ir, ib)],
            [pt(l, b), pt(l, t), pt(il, it), pt(il, ib)],
        ];
        for (side, corners) in sides.iter().enumerate() {
            let w = width[side];
            if w <= 0.0 {
                continue;
            }
            let is_upper = side == 0 || side == 3;
            let own_color = color(side);
            let polygon = |corners: &[Point; 4]| {
                let mut path = Path::new();
                path.move_to(corners[0]).line_to(corners[1]).line_to(corners[2]).line_to(corners[3]).close();
                Arc::new(path)
            };
            let between = |a: Point, b: Point, t: f32| pt(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
            // A part of the side, from its outer edge inwards.
            let part = |from: f32, to: f32| {
                let [a, b, c, d] = *corners;
                [between(a, d, from), between(b, c, from), between(b, c, to), between(a, d, to)]
            };
            match own.border_style[side] {
                LineStyle::None => {}
                LineStyle::Solid => self.out.push(Op::Path(polygon(corners), fill(own_color))),
                LineStyle::Inset | LineStyle::Outset => {
                    let is_dark = is_upper == (own.border_style[side] == LineStyle::Inset);
                    let color = if is_dark { dark(own_color) } else { own_color };
                    self.out.push(Op::Path(polygon(corners), fill(color)));
                }
                LineStyle::Groove | LineStyle::Ridge => {
                    let outer_dark = is_upper == (own.border_style[side] == LineStyle::Groove);
                    let colors = [dark(own_color), own_color];
                    let (outer, inner) =
                        if outer_dark { (colors[0], colors[1]) } else { (colors[1], colors[0]) };
                    self.out.push(Op::Path(polygon(&part(0.0, 0.5)), fill(outer)));
                    self.out.push(Op::Path(polygon(&part(0.5, 1.0)), fill(inner)));
                }
                LineStyle::Double => {
                    self.out.push(Op::Path(polygon(&part(0.0, 1.0 / 3.0)), fill(own_color)));
                    self.out.push(Op::Path(polygon(&part(2.0 / 3.0, 1.0)), fill(own_color)));
                }
                kind @ (LineStyle::Dashed | LineStyle::Dotted) => {
                    let (from, to) = (part(0.5, 0.5)[0], part(0.5, 0.5)[1]);
                    self.dashes(from, to, w, own_color, kind == LineStyle::Dotted);
                }
            }
        }
    }

    /// Dots or dashes from one point to another, with the same space between all of them.
    fn dashes(&mut self, from: Point, to: Point, width: f32, color: u32, dots: bool) {
        let length = (to.x - from.x).abs().max((to.y - from.y).abs());
        let long = if dots {
            width
        } else if width >= 3.0 {
            width * 2.0
        } else {
            width * 3.0
        };
        let gap = if dots || width < 3.0 { long } else { width };
        let count = ((length + gap) / (long + gap)).round().max(1.0);
        let step = if count > 1.0 { (length - long) / (count - 1.0) } else { 0.0 };
        let paint = fill(color);
        let is_flat = (to.x - from.x).abs() >= (to.y - from.y).abs();
        let start = if is_flat { from.x.min(to.x) } else { from.y.min(to.y) };
        for i in 0..count as usize {
            let at = start + step * i as f32;
            let half = width / 2.0;
            if dots && width > 1.5 {
                let center = if is_flat { pt(at + half, from.y) } else { pt(from.x, at + half) };
                self.out.push(Op::Circle(center, half, paint.clone()));
            } else {
                let rect = if is_flat {
                    Rect::new(at, from.y - half, at + long, from.y + half)
                } else {
                    Rect::new(from.x - half, at, from.x + half, at + long)
                };
                self.out.push(Op::Rect(rect, paint.clone()));
            }
        }
    }

    fn marker(&mut self, id: BoxId, b: &Box, marker: &Marker, x: f32, y: f32) {
        let font = self.fonts().of(&b.style);
        let baseline = self.layout.first_baseline(id).unwrap_or(b.edge(0) + font.ascent);
        let color = b.style.inherited.color;
        let left = x + b.edge(3);
        let y = y + baseline;
        let is_rtl = b.style.inherited.is_rtl;
        match marker.kind {
            Mark::Disc | Mark::Circle | Mark::Square => {
                // The sizes that browsers use for these signs.
                let reach = (font.ascent * 2.0 / 3.0).floor();
                let size = ((reach + 1.0) / 2.0).floor();
                let up = (3.0 * (font.ascent - reach) / 2.0).floor();
                let far = reach + self.px(8.0) + 1.0;
                let left = if is_rtl { x + b.width - b.edge(1) + far - size } else { left - far };
                let top = y - font.ascent + up;
                let rect = Rect::new(left, top, left + size, top + size);
                self.out.push(match marker.kind {
                    Mark::Disc => Op::Oval(rect, fill(color)),
                    Mark::Square => Op::Rect(rect, fill(color)),
                    _ => {
                        let line = Paint::stroke(Color::from_argb(color), self.px(1.0));
                        Op::Oval(rect, Arc::new(line))
                    }
                });
            }
            _ => {
                let run = self.word(&marker.text, &b.style);
                let left = if is_rtl { x + b.width - b.edge(1) } else { left - run.advance };
                self.out.push(Op::Text(Arc::new(run), pt(left, y), fill(color)));
            }
        }
    }

    fn word(&self, text: &str, style: &Style) -> GlyphRun {
        use bareapk_gfx::text::{Bidi, EndEdit, Layout, StartEdit};
        let units: Vec<u16> = text.encode_utf16().collect();
        let font = self.fonts().of(style);
        let layout =
            Layout::new(&units, 0..units.len(), Bidi::Ltr, &font.style, StartEdit::None, EndEdit::None);
        GlyphRun::new(&layout, &font.style)
    }

    // --- Text ---

    fn paragraph(&mut self, id: BoxId, p: &Paragraph, x: f32, y: f32, corner: (f32, f32)) {
        for line in &p.lines {
            for part in &line.frames {
                self.frame(p, part, x, y);
            }
            self.found(id, p, line, x, y);
            for piece in &line.pieces {
                let run = &p.runs[piece.run];
                if let Some(atom) = run.atom {
                    let b = &self.layout.boxes[atom];
                    self.block(atom, corner.0 + self.inset(id).0 + b.x, corner.1 + self.inset(id).1 + b.y);
                    continue;
                }
                let Some(glyphs) = &piece.glyphs else { continue };
                if !run.style.inherited.is_visible {
                    continue;
                }
                let base = y + line.y + line.baseline;
                let at = pt(x + piece.x, (base + run.shift).round());
                for d in run.decorations.iter().filter(|d| d.lines.under || d.lines.over) {
                    self.decoration(d, glyphs, at, base.round(), piece.width, false);
                }
                self.out.push(Op::Text(glyphs.clone(), at, fill(run.style.inherited.color)));
                for d in run.decorations.iter().filter(|d| d.lines.through) {
                    self.decoration(d, glyphs, at, base.round(), piece.width, true);
                }
            }
        }
    }

    /// Boxes in lines count from the content of the block.
    fn inset(&self, id: BoxId) -> (f32, f32) {
        let b = &self.layout.boxes[id];
        (b.edge(3), b.edge(0))
    }

    fn frame(&mut self, p: &Paragraph, part: &FramePart, x: f32, y: f32) {
        let frame = &p.frames[part.frame];
        let [l, t, r, b] = part.edges;
        let rect = Rect::new((x + l).round(), (y + t).round(), (x + r).round(), (y + b).round());
        let own = &frame.style.own;
        let radius = own.radius.map(|r| {
            let r = self.layout.length(r, rect.height()).unwrap_or(0.0);
            pt(r, r)
        });
        let shape = RRect::with_radii(rect, radius);
        if own.background != 0 {
            self.out.push(Op::RRect(shape, fill(own.background)));
        }
        let mut width = [0, 1, 2, 3].map(|s| self.px(frame.style.border(s)).floor());
        // A box that goes on in the next line is open there.
        if !part.is_first {
            width[3] = 0.0;
        }
        if !part.is_last {
            width[1] = 0.0;
        }
        self.borders(&frame.style, width, rect, &shape);
    }

    /// Paints the places of found words.
    fn found(&mut self, id: BoxId, p: &Paragraph, line: &super::lines::Line, x: f32, y: f32) {
        for (_, range, is_current) in self.marks.iter().filter(|(b, ..)| *b == id) {
            let part = range.start.max(line.range.start)..range.end.min(line.range.end);
            if part.is_empty() {
                continue;
            }
            for (left, right) in p.spans(line, part) {
                let color = if *is_current { 0xffff_9632 } else { 0xffff_ff00 };
                let area = Rect::new(x + left, y + line.y, x + right, y + line.y + line.height);
                self.out.push(Op::Rect(area, fill(color)));
            }
        }
    }

    fn decoration(
        &mut self,
        d: &Decoration,
        glyphs: &GlyphRun,
        at: Point,
        base: f32,
        width: f32,
        through: bool,
    ) {
        let size = d.font.style.size;
        let thick = (size / 10.0).round().max(1.0);
        let paint = fill(d.color);
        let line = |me: &mut Self, top: f32, skips: bool| {
            let mut spans = vec![(at.x, at.x + width)];
            if skips {
                spans = without_letters(glyphs, at, spans[0], (top, top + thick));
            }
            for (left, right) in spans {
                match d.lines.style {
                    LineStyle::Dotted | LineStyle::Dashed => {
                        let y = top + thick / 2.0;
                        me.dashes(
                            pt(left, y),
                            pt(right, y),
                            thick,
                            d.color,
                            d.lines.style == LineStyle::Dotted,
                        );
                    }
                    LineStyle::Double => {
                        me.out.push(Op::Rect(Rect::new(left, top, right, top + thick), paint.clone()));
                        let below = top + 2.0 * thick;
                        me.out.push(Op::Rect(Rect::new(left, below, right, below + thick), paint.clone()));
                    }
                    _ => me.out.push(Op::Rect(Rect::new(left, top, right, top + thick), paint.clone())),
                }
            }
        };
        if through {
            let top = base - (d.font.ascent / 3.0).round() - (thick / 2.0).floor();
            return line(self, top, false);
        }
        if d.lines.under {
            let gap = (thick / 2.0).ceil().max(1.0);
            line(self, base + gap, true);
        }
        if d.lines.over {
            line(self, base - d.font.ascent, false);
        }
    }

    // --- Pictures and fields ---

    fn picture(&mut self, b: &Box, at: Option<usize>, rect: Rect) {
        let Some(bitmap) = at.and_then(|at| self.pictures.get(at)).cloned() else { return };
        let place = Rect::new(
            rect.left + b.edge(3),
            rect.top + b.edge(0),
            rect.right - b.edge(1),
            rect.bottom - b.edge(2),
        );
        let src = Rect::new(0.0, 0.0, bitmap.width() as f32, bitmap.height() as f32);
        let shape = self.rounded(b, rect);
        let is_round = !shape.is_rect();
        if is_round {
            self.out.push(Op::Save);
            self.out.push(Op::ClipPath(Arc::new(Path::from_rrect(&shape)), false));
        }
        self.out.push(Op::Bitmap { bitmap, src, dst: place, paint: Arc::default() });
        if is_round {
            self.out.push(Op::Restore);
        }
    }

    fn field(&mut self, id: BoxId, b: &Box, field: &Field, rect: Rect) {
        let kind = field.kind;
        if let Some(is_on) = kind.checked() {
            if is_on {
                let inner = rect.outset(-rect.width() * 0.2, -rect.height() * 0.2);
                let blue = 0xff00_75ff;
                if kind.is_round() {
                    self.out.push(Op::Oval(inner, fill(blue)));
                } else {
                    self.out.push(Op::Rect(rect, fill(blue)));
                    let mut path = Path::new();
                    let place =
                        |x: f32, y: f32| pt(rect.left + rect.width() * x, rect.top + rect.height() * y);
                    path.move_to(place(0.22, 0.52)).line_to(place(0.42, 0.72)).line_to(place(0.78, 0.28));
                    let line = Paint::stroke(Color::WHITE, rect.width() * 0.14);
                    self.out.push(Op::Path(Arc::new(path), Arc::new(line)));
                }
            }
            return;
        }
        let (x, y) = (rect.left + b.edge(3), rect.top + b.edge(0));
        let height: f32 = field.paragraph.lines.iter().map(|l| l.height).sum();
        // One line stands in the middle of its field.
        let room = rect.height() - b.edge(0) - b.edge(2);
        let down = if field.is_multiline { 0.0 } else { ((room - height) / 2.0).max(0.0) };
        self.out.push(Op::Save);
        self.out.push(Op::ClipRect(rect.outset(-b.border[3], -b.border[0]), false));
        self.paragraph(id, &field.paragraph, x, y + down, (x, y));
        self.out.push(Op::Restore);
    }
}

/// The parts of an underline that do not touch letters such as `g`.
fn without_letters(glyphs: &GlyphRun, at: Point, whole: (f32, f32), band: (f32, f32)) -> Vec<(f32, f32)> {
    let mut holes: Vec<(f32, f32)> = Vec::new();
    let pad = (band.1 - band.0).max(1.0);
    for g in &glyphs.glyphs {
        let font = &glyphs.fonts[g.font as usize];
        if font.bounds(g.id).bottom + at.y + g.y <= band.0 {
            continue;
        }
        let outline = font.outline(g.id);
        let (mut left, mut right) = (f32::MAX, f32::MIN);
        let mut last = Point::ZERO;
        let mut touch = |a: Point, b: Point| {
            let (ya, yb) = (a.y + at.y + g.y, b.y + at.y + g.y);
            if ya.max(yb) < band.0 || ya.min(yb) > band.1 {
                return;
            }
            // The part of the edge between both sides of the line.
            let cut = |y: f32| if ya == yb { 0.5 } else { ((y - ya) / (yb - ya)).clamp(0.0, 1.0) };
            for t in [cut(band.0), cut(band.1)] {
                let x = a.x + (b.x - a.x) * t + at.x + g.x;
                left = left.min(x);
                right = right.max(x);
            }
        };
        for segment in outline.segments() {
            /// Curves of letters are small, so a few straight parts are enough.
            const PARTS: usize = 6;
            match segment {
                Segment::Move(p) => last = p,
                Segment::Line(a, b) => {
                    touch(a, b);
                    last = b;
                }
                Segment::Close(a, b) => {
                    touch(a, b);
                    last = b;
                }
                curve => {
                    let mut before = last;
                    for i in 1..=PARTS {
                        let p = on_curve(&curve, i as f32 / PARTS as f32);
                        touch(before, p);
                        before = p;
                    }
                    last = before;
                }
            }
        }
        if left <= right {
            holes.push((left - pad, right + pad));
        }
    }
    let mut out = Vec::new();
    let mut x = whole.0;
    holes.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (left, right) in holes {
        if left > x {
            out.push((x, left));
        }
        x = x.max(right);
    }
    if x < whole.1 {
        out.push((x, whole.1));
    }
    out
}

/// A point on a curve, from 0 at its start to 1 at its end.
fn on_curve(curve: &Segment, t: f32) -> Point {
    let mix = |a: Point, b: Point| pt(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
    match *curve {
        Segment::Quad(a, b, c) => mix(mix(a, b), mix(b, c)),
        Segment::Conic(a, b, c, w) => {
            let (u, v, x) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * w, t * t);
            let sum = u + v + x;
            pt((u * a.x + v * b.x + x * c.x) / sum, (u * a.y + v * b.y + x * c.y) / sum)
        }
        Segment::Cubic(a, b, c, d) => {
            let (ab, bc, cd) = (mix(a, b), mix(b, c), mix(c, d));
            mix(mix(ab, bc), mix(bc, cd))
        }
        Segment::Move(p) | Segment::Line(_, p) | Segment::Close(_, p) => p,
    }
}
