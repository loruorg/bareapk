//! Paragraphs: text and small boxes that follow each other in lines.

use std::ops::Range;
use std::sync::Arc;

use bareapk_gfx::canvas::GlyphRun;
use bareapk_gfx::text::{
    Bidi, EndEdit, Layout, LineBreakStyle, Locale, StartEdit, direction_runs as bidi_runs, measure,
};

use super::boxes::BoxId;
use super::cascade::line_height;
use super::dom::Id;
use super::fonts::{Font, Fonts};
use super::style::{Align, Lines, Style, Vertical};

/// The character that stands for a box in the text.
const OBJECT: u16 = 0xfffc;
const NEW_LINE: u16 = 0xa;

/// A line beside letters, with the style of the element that has it.
#[derive(Clone)]
pub struct Decoration {
    pub lines: Lines,
    pub color: u32,
    pub font: Arc<Font>,
}

/// A part of the text in one style, or a box.
#[derive(Clone)]
pub struct Run {
    pub range: Range<usize>,
    pub style: Arc<Style>,
    /// The element around the text.
    pub node: Id,
    pub atom: Option<BoxId>,
    /// Room for the borders of inline elements that begin before and end after this part.
    pub before: f32,
    pub after: f32,
    /// How far the base line is below that of the paragraph.
    pub shift: f32,
    pub edge: Vertical,
    pub decorations: Arc<Vec<Decoration>>,
}

/// An inline element with a background or borders of its own.
#[derive(Clone)]
pub struct Frame {
    pub range: Range<usize>,
    pub style: Arc<Style>,
    pub shift: f32,
}

/// Something in a line at its place. `x` counts from the left side of the paragraph.
pub struct Piece {
    pub run: usize,
    pub x: f32,
    pub width: f32,
    /// None for a box.
    pub glyphs: Option<Arc<GlyphRun>>,
}

/// The part of a [`Frame`] in a line.
pub struct FramePart {
    pub frame: usize,
    /// Left, top, right, bottom of the border box, from the corner of the paragraph.
    pub edges: [f32; 4],
    pub is_first: bool,
    pub is_last: bool,
}

pub struct Line {
    pub range: Range<usize>,
    pub y: f32,
    pub height: f32,
    /// From the top of the line.
    pub baseline: f32,
    pub pieces: Vec<Piece>,
    pub frames: Vec<FramePart>,
}

#[derive(Default)]
pub struct Paragraph {
    pub text: Vec<u16>,
    pub runs: Vec<Run>,
    pub frames: Vec<Frame>,
    pub lines: Vec<Line>,
    widths: Vec<f32>,
    /// Whether a line may end before each unit.
    breaks: Vec<bool>,
}

/// Sizes of a box in a line, with its margins.
#[derive(Clone, Copy, Default)]
pub struct Atom {
    pub width: f32,
    pub height: f32,
    /// From the top to the base line.
    pub baseline: f32,
}

impl Paragraph {
    /// Measures all letters. `atoms` gives the sizes of boxes.
    pub fn measure(&mut self, fonts: &Fonts, style: &Style, atoms: &dyn Fn(BoxId) -> Atom) {
        let text = &self.text;
        let base = if style.inherited.is_rtl { Bidi::Rtl } else { Bidi::Ltr };
        let directions: Vec<_> =
            bidi_runs(text, 0..text.len(), base).into_iter().map(|r| (r.range, r.rtl)).collect();
        let mut widths = vec![0.0; text.len()];
        for run in &self.runs {
            if let Some(atom) = run.atom {
                widths[run.range.start] = atoms(atom).width;
            } else {
                let font = fonts.of(&run.style);
                for (range, is_rtl) in &directions {
                    let part = range.start.max(run.range.start)..range.end.min(run.range.end);
                    if part.is_empty() {
                        continue;
                    }
                    let bidi = if *is_rtl { Bidi::ForceRtl } else { Bidi::ForceLtr };
                    let to = &mut widths[part.clone()];
                    measure(text, part, bidi, &font.style, (StartEdit::None, EndEdit::None), Some(to));
                }
            }
            if !run.range.is_empty() {
                widths[run.range.start] += run.before;
                widths[run.range.end - 1] += run.after;
            }
        }
        for (i, c) in text.iter().enumerate() {
            if *c == NEW_LINE {
                widths[i] = 0.0;
            }
        }
        let mut breaks = vec![false; text.len() + 1];
        let locale = fonts_locale(fonts, style);
        for at in fonts.platform.rules.boundaries(text, &locale, LineBreakStyle::None) {
            breaks[at] = true;
        }
        for run in &self.runs {
            let i = &run.style.inherited;
            for at in run.range.clone() {
                // Whether a line may end after a letter is the business of its own element.
                if !i.white.wraps() {
                    breaks[at + 1] = false;
                } else if i.breaks_all && run.atom.is_none() && at + 1 < text.len() {
                    breaks[at + 1] = !is_low_surrogate(text[at + 1]);
                }
            }
        }
        (self.widths, self.breaks) = (widths, breaks);
    }

    pub fn is_measured(&self) -> bool {
        self.widths.len() == self.text.len() && self.breaks.len() == self.text.len() + 1
    }

    /// Takes new widths of the boxes in the text.
    pub fn set_atoms(&mut self, atoms: &dyn Fn(BoxId) -> Atom) {
        for run in &self.runs {
            if let Some(atom) = run.atom {
                self.widths[run.range.start] = atoms(atom).width + run.before + run.after;
            }
        }
    }

    /// Spaces that hang over the end of a line.
    fn hangs(&self, at: usize) -> bool {
        self.text[at] == 0x20 && !self.run_at(at).style.inherited.white.eq(&super::style::White::BreakSpaces)
    }

    fn run_at(&self, at: usize) -> &Run {
        let i = self.runs.partition_point(|r| r.range.end <= at);
        &self.runs[i.min(self.runs.len() - 1)]
    }

    /// The widths of the longest word and of the longest line without a break.
    pub fn extremes(&self) -> (f32, f32) {
        let (mut least, mut most) = (0.0f32, 0.0f32);
        let (mut word, mut line, mut spaces) = (0.0f32, 0.0f32, 0.0f32);
        for at in 0..self.text.len() {
            if self.breaks[at] {
                word = 0.0;
            }
            if self.text[at] == NEW_LINE {
                (word, line, spaces) = (0.0, 0.0, 0.0);
                continue;
            }
            let w = self.widths[at];
            if self.hangs(at) {
                spaces += w;
            } else {
                line += spaces + w;
                word += w;
                spaces = 0.0;
            }
            if self.hangs(at) && !self.breaks[at + 1] {
                word += w;
            }
            least = least.max(word);
            most = most.max(line);
        }
        (least, most.max(least))
    }

    /// Finds where the line that begins at `start` ends.
    fn line_end(&self, start: usize, room: f32) -> usize {
        /// Sums of widths are not exact.
        const TOLERANCE: f32 = 0.05;
        let mut x = 0.0;
        let mut last = None;
        for at in start..self.text.len() {
            if self.text[at] == NEW_LINE {
                return at + 1;
            }
            if at > start && self.breaks[at] {
                last = Some(at);
            }
            let w = self.widths[at];
            if x + w > room + TOLERANCE && !self.hangs(at) {
                if let Some(last) = last {
                    return last;
                }
                let is_letter = !is_low_surrogate(self.text[at]) && w > 0.0;
                if at > start && self.run_at(at).style.inherited.breaks_words && is_letter {
                    return at;
                }
            }
            x += w;
        }
        self.text.len()
    }

    /// Puts everything into lines of a width. Gives the height of all.
    pub fn arrange(
        &mut self,
        fonts: &Fonts,
        style: &Style,
        width: f32,
        is_quirky: bool,
        atoms: &dyn Fn(BoxId) -> Atom,
    ) -> f32 {
        let indent = style.inherited.indent.against(width / fonts.density).unwrap_or(0.0) * fonts.density;
        let mut lines = Vec::new();
        let (mut start, mut y) = (0, 0.0);
        while start < self.text.len() {
            let is_first = lines.is_empty();
            let indent = if is_first { indent } else { 0.0 };
            let end = self.line_end(start, width - indent);
            let is_last = end == self.text.len() || self.text[end - 1] == NEW_LINE;
            let pieces = self.pieces(fonts, style, start..end, (indent, width), is_last, atoms);
            let line = self.stack(fonts, style, start..end, y, pieces, is_quirky, atoms);
            y += line.height;
            lines.push(line);
            start = end;
        }
        self.lines = lines;
        y
    }

    /// Puts the parts of a line side by side.
    fn pieces(
        &self,
        fonts: &Fonts,
        style: &Style,
        range: Range<usize>,
        (indent, room): (f32, f32),
        is_last: bool,
        atoms: &dyn Fn(BoxId) -> Atom,
    ) -> Vec<Piece> {
        let base = if style.inherited.is_rtl { Bidi::Rtl } else { Bidi::Ltr };
        // What hangs over the end is not drawn and does not move the line.
        let mut end = range.end;
        while end > range.start && (self.text[end - 1] == NEW_LINE || self.hangs(end - 1)) {
            // Kept spaces stay, for example those before a line end in source code, but they do not count.
            end -= 1;
        }
        let shown = range.start..end;
        let sum: f32 = self.widths[shown.clone()].iter().sum();
        let rest = room - indent - sum;
        let is_rtl = style.inherited.is_rtl;
        let mut space = 0.0;
        let mut x = match style.inherited.align {
            Align::Left | Align::LeftAll => 0.0,
            Align::Right | Align::RightAll => rest,
            Align::Center | Align::CenterAll => rest / 2.0,
            Align::Start | Align::HeaderCell if is_rtl => rest,
            Align::End if !is_rtl => rest,
            Align::Justify => {
                let spaces = self.text[shown.clone()].iter().filter(|c| **c == 0x20).count();
                if !is_last && spaces > 0 && rest > 0.0 {
                    space = rest / spaces as f32;
                }
                if is_rtl && space == 0.0 { rest } else { 0.0 }
            }
            _ => 0.0,
        };
        // A line that is too long begins at its start in every case.
        if rest < 0.0 {
            x = if is_rtl { rest } else { 0.0 };
        }
        if !is_rtl {
            x += indent;
        }
        let mut pieces = Vec::new();
        for part in bidi_runs(&self.text, shown.clone(), base) {
            let mut inside: Vec<usize> = (0..self.runs.len())
                .filter(|r| {
                    let own = &self.runs[*r].range;
                    own.start < part.range.end && own.end > part.range.start
                })
                .collect();
            if part.rtl {
                inside.reverse();
            }
            for index in inside {
                let run = &self.runs[index];
                let own = run.range.start.max(part.range.start)..run.range.end.min(part.range.end);
                let begins = own.start == run.range.start;
                let ends = own.end == run.range.end;
                let (mut left, mut right) =
                    (if begins { run.before } else { 0.0 }, if ends { run.after } else { 0.0 });
                if part.rtl {
                    std::mem::swap(&mut left, &mut right);
                }
                x += left;
                let (glyphs, width) = match run.atom {
                    Some(atom) => (None, atoms(atom).width),
                    None => {
                        let font = fonts.of(&run.style);
                        let mut text = (*font.style).clone();
                        text.word_spacing += space;
                        let bidi = if part.rtl { Bidi::ForceRtl } else { Bidi::ForceLtr };
                        let layout =
                            Layout::new(&self.text, own, bidi, &text, StartEdit::None, EndEdit::None);
                        (Some(Arc::new(GlyphRun::new(&layout, &text))), layout.advance)
                    }
                };
                pieces.push(Piece { run: index, x, width, glyphs });
                x += width + right;
            }
        }
        pieces
    }

    /// Finds the height of a line and the place of its base line.
    #[allow(clippy::too_many_arguments)]
    fn stack(
        &self,
        fonts: &Fonts,
        style: &Style,
        range: Range<usize>,
        y: f32,
        pieces: Vec<Piece>,
        is_quirky: bool,
        atoms: &dyn Fn(BoxId) -> Atom,
    ) -> Line {
        let zoom = fonts.density * fonts.text_zoom;
        let (mut above, mut below) = extent(&fonts.of(style), style, zoom);
        // On old pages the letters of the block count only where they are.
        if is_quirky
            && pieces.iter().any(|p| !matches!(self.runs[p.run].edge, Vertical::Top | Vertical::Bottom))
        {
            (above, below) = (f32::MIN, f32::MIN);
        }
        let mut edges: Vec<(Vertical, f32)> = Vec::new();
        for piece in &pieces {
            let run = &self.runs[piece.run];
            let (up, down) = match run.atom {
                Some(atom) => {
                    let atom = atoms(atom);
                    (atom.baseline, atom.height - atom.baseline)
                }
                None => {
                    let own = extent(&fonts.of(&run.style), &run.style, zoom);
                    match &piece.glyphs {
                        Some(glyphs) if line_height(&run.style).is_none() => with_other_fonts(own, glyphs),
                        _ => own,
                    }
                }
            };
            if matches!(run.edge, Vertical::Top | Vertical::Bottom) {
                edges.push((run.edge, up + down));
                continue;
            }
            above = above.max(up - run.shift);
            below = below.max(down + run.shift);
        }
        for (edge, height) in edges {
            let missing = height - (above + below);
            if missing > 0.0 {
                if edge == Vertical::Top { below += missing } else { above += missing }
            }
        }
        let mut frames = Vec::new();
        for (index, frame) in self.frames.iter().enumerate() {
            let part = frame.range.start.max(range.start)..frame.range.end.min(range.end);
            if part.is_empty() {
                continue;
            }
            let inside = pieces.iter().filter(|p| {
                let own = &self.runs[p.run].range;
                own.start < part.end && own.end > part.start
            });
            let (mut left, mut right) = (f32::MAX, f32::MIN);
            for piece in inside {
                left = left.min(piece.x);
                right = right.max(piece.x + piece.width);
            }
            if left > right {
                continue;
            }
            let font = fonts.of(&frame.style);
            let side = |i: usize| {
                let padding = frame.style.own.padding[i].against(0.0).unwrap_or(0.0);
                (padding + frame.style.border(i)) * fonts.density
            };
            let (is_first, is_last) = (frame.range.start >= range.start, frame.range.end <= range.end);
            let base = y + above + frame.shift;
            let edges = [
                left - if is_first { side(3) } else { 0.0 },
                base - font.ascent - side(0),
                right + if is_last { side(1) } else { 0.0 },
                base + font.descent + side(2),
            ];
            frames.push(FramePart { frame: index, edges, is_first, is_last });
        }
        Line { range, y, height: above + below, baseline: above, pieces, frames }
    }

    /// The parts of a line that a range of the text covers, from left to right.
    pub fn spans(&self, line: &Line, range: Range<usize>) -> Vec<(f32, f32)> {
        let mut out = Vec::new();
        for piece in &line.pieces {
            let run = &self.runs[piece.run];
            // A run can go on in the next line, so the part in this one is what counts.
            let own = run.range.start.max(line.range.start)..run.range.end.min(line.range.end);
            let part = own.start.max(range.start)..own.end.min(range.end);
            if part.is_empty() {
                continue;
            }
            let sum = |r: Range<usize>| self.widths[r].iter().sum::<f32>();
            let before = if own.start == run.range.start { run.before } else { 0.0 };
            let (skipped, width) = (sum(own.start..part.start), sum(part.clone()));
            let skipped = if part.start > own.start { skipped - before } else { 0.0 };
            let width = if part.start == own.start { width - before } else { width };
            let is_rtl = piece.glyphs.as_ref().is_some_and(|g| {
                g.glyphs.len() > 1 && run.style.inherited.is_rtl && self.text[part.start] >= 0x590
            });
            let left = if is_rtl { piece.x + piece.width - skipped - width } else { piece.x + skipped };
            out.push((left, left + width));
        }
        out
    }

    pub fn first_baseline(&self) -> Option<f32> {
        self.lines.first().map(|l| l.y + l.baseline)
    }

    pub fn last_baseline(&self) -> Option<f32> {
        self.lines.last().map(|l| l.y + l.baseline)
    }
}

fn is_low_surrogate(c: u16) -> bool {
    (0xdc00..0xe000).contains(&c)
}

fn fonts_locale(fonts: &Fonts, style: &Style) -> Locale {
    fonts.of(style).style.locales.locales().first().cloned().unwrap_or_else(|| Locale::parse("en-US"))
}

/// How far the letters of a style reach above and below the base line, with half of the room between lines on each side.
pub fn extent(font: &Font, style: &Style, density: f32) -> (f32, f32) {
    let own = font.ascent + font.descent;
    match line_height(style) {
        None => (font.ascent + font.gap / 2.0, font.descent + font.gap / 2.0),
        Some(height) => {
            let height = height * density;
            let above = font.ascent + ((height - own) / 2.0).floor();
            (above, height - above)
        }
    }
}

/// Letters that the font of a style does not have come from others, and those can be higher.
fn with_other_fonts((mut above, mut below): (f32, f32), glyphs: &GlyphRun) -> (f32, f32) {
    for font in &glyphs.fonts {
        let metrics = font.metrics();
        let gap = metrics.leading.max(0.0).round() / 2.0;
        above = above.max((-metrics.ascent).round() + gap);
        below = below.max(metrics.descent.round() + gap);
    }
    (above, below)
}

/// Puts text together by the rules of `white-space`.
#[derive(Default)]
pub struct Builder {
    pub paragraph: Paragraph,
    /// Room that waits for the next part.
    pub before: f32,
    /// The last letter is a space that others join.
    ends_with_space: bool,
}

/// What text gets from the inline elements around it.
#[derive(Clone)]
pub struct Around {
    pub style: Arc<Style>,
    pub node: Id,
    pub shift: f32,
    pub edge: Vertical,
    pub decorations: Arc<Vec<Decoration>>,
}

impl Builder {
    pub fn is_empty(&self) -> bool {
        self.paragraph.text.is_empty()
    }

    fn push(&mut self, units: Vec<u16>, around: &Around, atom: Option<BoxId>) {
        if units.is_empty() {
            return;
        }
        let start = self.paragraph.text.len();
        self.paragraph.text.extend(units);
        self.paragraph.runs.push(Run {
            range: start..self.paragraph.text.len(),
            style: around.style.clone(),
            node: around.node,
            atom,
            before: std::mem::take(&mut self.before),
            after: 0.0,
            shift: around.shift,
            edge: around.edge,
            decorations: around.decorations.clone(),
        });
    }

    pub fn text(&mut self, text: &str, around: &Around) {
        use super::style::Case;
        let i = &around.style.inherited;
        let mut out = Vec::new();
        let mut unit = [0u16; 2];
        // The first letter after a space or a sign is the start of a word.
        let mut starts_word = self.ends_with_space || self.is_empty();
        for c in text.chars() {
            let c = if c == '\r' { '\n' } else { c };
            if matches!(c, ' ' | '\t' | '\n' | '\u{c}') {
                starts_word = true;
                if c == '\n' && i.white.keeps_lines() {
                    // Spaces before a line end that stays go away, unless they stay too.
                    while !i.white.keeps_spaces() && out.last() == Some(&0x20) {
                        out.pop();
                    }
                    out.push(NEW_LINE);
                    self.ends_with_space = true;
                } else if i.white.keeps_spaces() {
                    let count = if c == '\t' { 8 - (self.paragraph.text.len() + out.len()) % 8 } else { 1 };
                    out.extend(std::iter::repeat_n(0x20, count));
                    self.ends_with_space = false;
                } else if !self.ends_with_space && !(self.is_empty() && out.is_empty()) {
                    out.push(0x20);
                    self.ends_with_space = true;
                }
                continue;
            }
            self.ends_with_space = false;
            match i.case {
                Case::Upper => {
                    c.to_uppercase().for_each(|c| out.extend_from_slice(c.encode_utf16(&mut unit)))
                }
                Case::Lower => {
                    c.to_lowercase().for_each(|c| out.extend_from_slice(c.encode_utf16(&mut unit)))
                }
                Case::Capital if starts_word => {
                    c.to_uppercase().for_each(|c| out.extend_from_slice(c.encode_utf16(&mut unit)));
                }
                _ => out.extend_from_slice(c.encode_utf16(&mut unit)),
            }
            starts_word = false;
        }
        self.push(out, around, None);
    }

    /// `<br>`.
    pub fn new_line(&mut self, around: &Around) {
        self.push(vec![NEW_LINE], around, None);
        self.ends_with_space = true;
    }

    pub fn atom(&mut self, id: BoxId, around: &Around) {
        self.push(vec![OBJECT], around, Some(id));
        self.ends_with_space = false;
    }

    /// Room at the end of an inline element.
    pub fn close(&mut self, after: f32) {
        if let Some(last) = self.paragraph.runs.last_mut() {
            last.after += after;
        }
    }
}
