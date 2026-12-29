//! A paragraph whose letters are measured: the base for line breaks.

use std::ops::Range;
use std::sync::Arc;

use super::bidi::Bidi;
use super::breaks::{BreakRules, LineBreakStyle, WordBreaker};
use super::hyphen::{Division, EndEdit, Hyphenator, StartEdit, split};
use super::layout::{self, Layout};
use super::locale::{Locale, LocaleList};
use super::shape::{Extent, TextStyle};
use crate::geom::Rect;

/// A part of a paragraph with one style, or a picture in its place.
#[derive(Clone, Debug)]
pub struct Run {
    pub range: Range<usize>,
    pub kind: RunKind,
}

#[derive(Clone, Debug)]
pub enum RunKind {
    Text {
        style: Arc<TextStyle>,
        rtl: bool,
        breaks: LineBreakStyle,
    },
    /// `ReplacementSpan`: a width that cannot be divided.
    Replacement {
        width: f32,
        locales: Arc<LocaleList>,
    },
}

impl Run {
    fn locales(&self) -> &Arc<LocaleList> {
        match &self.kind {
            RunKind::Text { style, .. } => &style.locales,
            RunKind::Replacement { locales, .. } => locales,
        }
    }

    pub(super) fn can_break(&self) -> bool {
        matches!(self.kind, RunKind::Text { .. })
    }

    pub(super) fn style(&self) -> Option<&TextStyle> {
        match &self.kind {
            RunKind::Text { style, .. } => Some(style),
            RunKind::Replacement { .. } => None,
        }
    }

    pub(super) fn is_rtl(&self) -> bool {
        matches!(self.kind, RunKind::Text { rtl: true, .. })
    }

    fn bidi(&self) -> Bidi {
        if self.is_rtl() { Bidi::ForceRtl } else { Bidi::ForceLtr }
    }

    /// The width of a part of a word with hyphens.
    pub(super) fn measure_part(
        &self,
        text: &[u16],
        range: Range<usize>,
        start: StartEdit,
        end: EndEdit,
    ) -> f32 {
        match self.style() {
            // The space between words is no part of a word.
            Some(s) => layout::measure(
                text,
                range,
                self.bidi(),
                &TextStyle { word_spacing: 0.0, ..s.clone() },
                (start, end),
                None,
            ),
            None => 0.0,
        }
    }
}

/// A place in a word, with the widths of the parts before and after it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HyphenBreak {
    pub offset: usize,
    pub division: Division,
    pub first: f32,
    pub second: f32,
}

/// `MeasuredText`: the widths of all letters of a paragraph and the places where words can be divided.
#[derive(Clone, Debug, Default)]
pub struct MeasuredText {
    pub widths: Vec<f32>,
    pub hyphens: Vec<HyphenBreak>,
    pub runs: Vec<Run>,
}

impl MeasuredText {
    /// Measures a paragraph. The runs must follow each other without gaps. `hyphenate` looks for places inside of
    /// words. With `fast` the widths of divided words are sums of letters.
    pub fn new(
        text: &[u16],
        runs: Vec<Run>,
        rules: &BreakRules,
        hyphenate: bool,
        fast: bool,
    ) -> MeasuredText {
        let mut m = MeasuredText { widths: vec![0.0; text.len()], hyphens: Vec::new(), runs };
        if text.is_empty() {
            return m;
        }
        let mut walk = Walk::new(rules, text);
        for run in &m.runs {
            let r = run.range.clone();
            if r.end > text.len() || r.is_empty() {
                continue;
            }
            let (style, bidi) = match &run.kind {
                RunKind::Text { style, .. } => (style, run.bidi()),
                RunKind::Replacement { width, .. } => {
                    m.widths[r.start] = *width;
                    continue;
                }
            };
            // Spaces get their extra width only when the line is drawn.
            let plain = TextStyle { word_spacing: 0.0, ..(**style).clone() };
            let widths = &mut m.widths[r.clone()];
            layout::measure(text, r.clone(), bidi, &plain, Default::default(), Some(widths));
            if !hyphenate {
                continue;
            }
            walk.enter(run);
            for i in r {
                walk.feed(i, text[i], m.widths[i], true);
                if i + 1 == walk.next_break {
                    let (around, word) = (walk.around(), walk.breaker.word());
                    hyphen_breaks(text, run, &walk.hyphenator, around, word, &m.widths, fast, &mut m.hyphens);
                }
            }
        }
        m
    }

    fn parts(&self, range: &Range<usize>) -> impl Iterator<Item = (&Run, Range<usize>)> {
        let range = range.clone();
        self.runs.iter().filter_map(move |r| {
            let part = r.range.start.max(range.start)..r.range.end.min(range.end);
            (!part.is_empty()).then_some((r, part))
        })
    }

    pub fn width(&self, range: Range<usize>) -> f32 {
        self.widths[range].iter().sum()
    }

    /// The height of the letters in a range.
    pub fn extent(&self, text: &[u16], range: Range<usize>) -> Extent {
        let mut e = Extent::default();
        for (run, part) in self.parts(&range) {
            if let Some(s) = run.style() {
                e.include(&layout::extent(text, part, run.bidi(), s));
            }
        }
        e
    }

    /// The pixels that a range covers.
    pub fn bounds(&self, text: &[u16], range: Range<usize>) -> Rect {
        let mut x = 0.0;
        let mut all: Option<Rect> = None;
        for (run, part) in self.parts(&range) {
            match &run.kind {
                RunKind::Replacement { width, .. } => x += width,
                RunKind::Text { style, .. } => {
                    let plain = TextStyle { word_spacing: 0.0, ..(**style).clone() };
                    let r = layout::bounds(text, part.clone(), run.bidi(), &plain, Default::default());
                    if !r.is_empty() {
                        let r = r.offset(x, 0.0);
                        all = Some(all.map_or(r, |a| a.join(&r)));
                    }
                    x += layout::measure(text, part, run.bidi(), &plain, Default::default(), None);
                }
            }
        }
        all.unwrap_or_default()
    }

    /// The glyphs of a range in one style, for drawing.
    pub fn layout(
        &self,
        text: &[u16],
        range: Range<usize>,
        style: &TextStyle,
        start: StartEdit,
        end: EndEdit,
    ) -> Layout {
        let mut out = Layout { advances: vec![0.0; range.len()], ..Layout::default() };
        for (run, part) in self.parts(&range) {
            if !run.can_break() {
                continue;
            }
            let s = if part.start == range.start { start } else { StartEdit::None };
            let e = if part.end == range.end { end } else { EndEdit::None };
            let l = Layout::new(text, part.clone(), run.bidi(), style, s, e);
            out.append(l, part.start - range.start);
        }
        out
    }
}

/// Finds the places in a word and measures both parts.
#[allow(clippy::too_many_arguments)]
fn hyphen_breaks(
    text: &[u16],
    run: &Run,
    hyphenator: &Hyphenator,
    around: Range<usize>,
    word: Range<usize>,
    widths: &[f32],
    fast: bool,
    out: &mut Vec<HyphenBreak>,
) {
    let inside = |a: &Range<usize>, b: &Range<usize>| a.start >= b.start && a.end <= b.end;
    if !inside(&around, &run.range) || !inside(&word, &around) || word.is_empty() {
        return;
    }
    for (k, division) in hyphenator.divide(&text[word.clone()]).into_iter().enumerate() {
        if division == Division::None {
            continue;
        }
        let at = word.start + k;
        let (a, b) = split(&around, at);
        let (start, end) = (division.start_edit(), division.end_edit());
        let (first, second) = if fast {
            let sum = |r: Range<usize>| widths[r].iter().sum::<f32>();
            let hyphen = |chars: &[u32]| {
                let t: Vec<u16> = chars.iter().map(|c| *c as u16).collect();
                if t.is_empty() {
                    0.0
                } else {
                    run.measure_part(&t, 0..t.len(), StartEdit::None, EndEdit::None)
                }
            };
            (sum(a) + hyphen(end.chars()), sum(b) + hyphen(start.chars()))
        } else {
            // Each part is a text of its own, so letters do not join over the hyphen.
            let (one, two) = (&text[a.clone()], &text[b.clone()]);
            (
                run.measure_part(one, 0..one.len(), StartEdit::None, end),
                run.measure_part(two, 0..two.len(), start, EndEdit::None),
            )
        };
        out.push(HyphenBreak { offset: at, division, first, second });
    }
}

/// Spaces that do not count for the width of a line when they are at its end.
pub(super) fn is_line_end_space(c: u16) -> bool {
    matches!(c, 0xa | 0x20 | 0x1680 | 0x2000..=0x2006 | 0x2008..=0x200a | 0x205f | 0x3000)
}

/// Goes through the letters of a paragraph and adds up widths and spaces.
pub(super) struct Walk<'a> {
    rules: &'a BreakRules,
    pub breaker: WordBreaker<'a>,
    pub hyphenator: Arc<Hyphenator>,
    locales: Option<u32>,
    pub next_break: usize,
    previous_break: usize,
    /// All spaces, and those that are not at the end.
    pub spaces: u32,
    pub inner_spaces: u32,
    pub sum: f32,
    /// The sum without spaces at the end.
    pub inner: f32,
    pub sum_at_break: f32,
    pub space_width: f32,
}

impl<'a> Walk<'a> {
    pub fn new(rules: &'a BreakRules, text: &'a [u16]) -> Walk<'a> {
        Walk {
            rules,
            breaker: WordBreaker::new(rules, text),
            hyphenator: super::hyphen::none().get(&Locale::default()),
            locales: None,
            next_break: 0,
            previous_break: 0,
            spaces: 0,
            inner_spaces: 0,
            sum: 0.0,
            inner: 0.0,
            sum_at_break: 0.0,
            space_width: 0.0,
        }
    }

    /// Takes over the language of a run.
    pub fn enter(&mut self, run: &Run) {
        let list = run.locales();
        if self.locales == Some(list.id()) {
            return;
        }
        self.locales = Some(list.id());
        let locale = list.locales().first().cloned().unwrap_or_default();
        let style = match &run.kind {
            RunKind::Text { breaks, .. } => *breaks,
            RunKind::Replacement { .. } => LineBreakStyle::None,
        };
        self.next_break = self.breaker.follow(&locale, style, run.range.start);
        self.hyphenator = self.rules.hyphenators.get(&locale);
    }

    pub fn feed(&mut self, i: usize, c: u16, width: f32, can_break: bool) {
        if i == self.next_break {
            if can_break {
                self.previous_break = self.next_break;
                self.sum_at_break = self.sum;
            }
            self.next_break = self.breaker.advance();
        }
        if c == b' ' as u16 {
            self.spaces += 1;
            self.space_width = width;
        }
        self.sum += width;
        if !is_line_end_space(c) {
            self.inner = self.sum;
            self.inner_spaces = self.spaces;
        }
    }

    /// From the last place where the line could end to the next one.
    pub fn around(&self) -> Range<usize> {
        self.previous_break..self.next_break
    }
}
