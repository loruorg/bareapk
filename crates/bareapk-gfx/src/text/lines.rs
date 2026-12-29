//! `LineBreaker`: divides a paragraph into lines. Greedy fills one line after the other. The other strategies look at
//! the whole paragraph and choose the breaks that leave the least space.

use std::ops::Range;

use super::breaks::BreakRules;
use super::hyphen::{Division, EndEdit, HyphenEdits, StartEdit, split};
use super::measured::{HyphenBreak, MeasuredText, Run, Walk, is_line_end_space};

/// `LineBreaker.BREAK_STRATEGY_*`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strategy {
    #[default]
    Simple,
    HighQuality,
    Balanced,
}

/// `LineBreaker.HYPHENATION_FREQUENCY_*`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hyphenation {
    #[default]
    None,
    Normal,
    Full,
}

/// How wide lines are and how they are broken.
#[derive(Clone, Debug, Default)]
pub struct LineOptions {
    pub strategy: Strategy,
    pub hyphenation: Hyphenation,
    pub justified: bool,
    /// The width of the first lines, and how many of them there are.
    pub first_width: f32,
    pub first_lines: usize,
    pub width: f32,
    /// Taken from the width of each line. The last one counts for all lines after it.
    pub indents: Vec<f32>,
    /// Index of the first line in `indents`.
    pub indent_offset: usize,
    /// Places of tabs, then one after each `tab_width`.
    pub tabs: Vec<f32>,
    pub tab_width: f32,
}

impl LineOptions {
    pub fn with_width(width: f32) -> LineOptions {
        LineOptions { first_width: width, width, tab_width: 20.0, ..LineOptions::default() }
    }

    fn width_of(&self, line: usize) -> f32 {
        let width = if line < self.first_lines { self.first_width } else { self.width };
        let indent = self.indents.get(line + self.indent_offset).or(self.indents.last());
        (width - indent.copied().unwrap_or(0.0)).max(0.0)
    }

    fn least_width(&self) -> f32 {
        let mut least = f32::MAX;
        let last = self.indents.len().saturating_sub(self.indent_offset).max(self.first_lines);
        for i in 0..=last {
            least = least.min(self.width_of(i));
        }
        least
    }

    fn next_tab(&self, x: f32) -> f32 {
        if let Some(t) = self.tabs.iter().find(|t| **t > x) {
            return *t;
        }
        if self.tab_width == 0.0 { 0.0 } else { (x / self.tab_width + 1.0).floor() * self.tab_width }
    }
}

/// A line of a paragraph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    /// The index after its last letter.
    pub end: usize,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub edits: HyphenEdits,
    pub has_tab: bool,
}

impl Line {
    /// The number for `LineBreaker.Result`: hyphens in the lower bits and a bit for tabs.
    pub fn flags(&self) -> i32 {
        i32::from(self.has_tab) << 29 | super::hyphen::pack_edits(self.edits.0, self.edits.1)
    }
}

/// Divides a measured paragraph.
pub fn break_lines(text: &[u16], m: &MeasuredText, rules: &BreakRules, options: &LineOptions) -> Vec<Line> {
    if text.is_empty() {
        return Vec::new();
    }
    const TAB: u16 = 9;
    let breaks = if options.strategy == Strategy::Simple || text.contains(&TAB) {
        Greedy::new(text, m, options).run(rules)
    } else {
        optimal(text, m, rules, options)
    };
    let mut start = 0;
    breaks
        .into_iter()
        .map(|b| {
            let range = start..b.end;
            start = b.end;
            let e = m.extent(text, range.clone());
            Line {
                end: b.end,
                width: b.width,
                ascent: e.ascent,
                descent: e.descent,
                edits: b.edits,
                has_tab: text[range].contains(&TAB),
            }
        })
        .collect()
}

struct Break {
    end: usize,
    width: f32,
    edits: HyphenEdits,
}

struct Greedy<'a> {
    text: &'a [u16],
    m: &'a MeasuredText,
    options: &'a LineOptions,
    /// The width of the line without spaces at its end, and with them.
    width: f64,
    sum: f64,
    limit: f64,
    start_edit: StartEdit,
    /// The last place where the line could end.
    place: Option<Place>,
    breaks: Vec<Break>,
}

#[derive(Clone, Copy)]
struct Place {
    at: usize,
    width: f64,
    sum: f64,
    /// Inside of a web address.
    bad: bool,
}

impl<'a> Greedy<'a> {
    fn new(text: &'a [u16], m: &'a MeasuredText, options: &'a LineOptions) -> Greedy<'a> {
        Greedy {
            text,
            m,
            options,
            width: 0.0,
            sum: 0.0,
            limit: options.width_of(0) as f64,
            start_edit: StartEdit::None,
            place: None,
            breaks: Vec::new(),
        }
    }

    fn line_start(&self) -> usize {
        self.breaks.last().map_or(0, |b| b.end)
    }

    fn end_line(
        &mut self,
        at: usize,
        width: f32,
        next_width: f32,
        next_sum: f32,
        end: EndEdit,
        next: StartEdit,
    ) {
        self.breaks.push(Break { end: at, width, edits: HyphenEdits(self.start_edit, end) });
        self.limit = self.options.width_of(self.breaks.len()) as f64;
        self.width = next_width as f64;
        self.sum = next_sum as f64;
        self.start_edit = next;
        self.place = None;
    }

    fn run(mut self, rules: &BreakRules) -> Vec<Break> {
        let mut walk = Walk::new(rules, self.text);
        let m = self.m;
        for run in &m.runs {
            walk.enter(run);
            for i in run.range.clone() {
                self.add(self.text[i], m.widths[i]);
                if i + 1 == walk.next_break {
                    if run.can_break() || walk.next_break == run.range.end {
                        self.reached(i + 1, run, &walk);
                    }
                    walk.next_break = walk.breaker.advance();
                }
            }
        }
        if self.line_start() != self.text.len()
            && let Some(p) = self.place
        {
            self.end_line(p.at, self.width as f32, 0.0, 0.0, EndEdit::None, StartEdit::None);
        }
        self.breaks
    }

    fn add(&mut self, c: u16, width: f32) {
        if c == 9 {
            self.sum = self.options.next_tab(self.sum as f32) as f64;
            self.width = self.sum;
        } else {
            self.sum += width as f64;
            if !is_line_end_space(c) {
                self.width = self.sum;
            }
        }
    }

    /// Ends lines until the text up to a place fits.
    fn reached(&mut self, at: usize, run: &Run, walk: &Walk<'_>) {
        while self.width > self.limit {
            let line = self.line_start()..at;
            if let Some(p) = self.place {
                self.end_line(
                    p.at,
                    p.width as f32,
                    (self.width - p.sum) as f32,
                    (self.sum - p.sum) as f32,
                    EndEdit::None,
                    StartEdit::None,
                );
            } else if run.can_break() && self.hyphenate(&line, walk) {
                continue;
            } else if self.divide_letters(&line) {
                return;
            }
        }
        let bad = walk.breaker.is_bad();
        if self.place.is_none_or(|p| p.bad || !bad) {
            self.place = Some(Place { at, width: self.width, sum: self.sum, bad });
        }
    }

    fn hyphenate(&mut self, line: &Range<usize>, walk: &Walk<'_>) -> bool {
        if self.options.hyphenation == Hyphenation::None {
            return false;
        }
        let run = self.m.runs.iter().rfind(|r| r.range.start <= line.start && line.end <= r.range.end);
        let Some(run) = run else { return false };
        let word = walk.breaker.word();
        if word.start < line.start || word.end > line.end || word.is_empty() {
            return false;
        }
        let divisions = walk.hyphenator.divide(&self.text[word.clone()]);
        let mut around = line.clone();
        let mut last: Option<(usize, f32)> = None;
        let mut i = word.start;
        while i < word.end {
            let d = divisions[i - word.start];
            if d == Division::None {
                i += 1;
                continue;
            }
            let part = split(&around, i).0;
            let width = run.measure_part(self.text, part, self.start_edit, d.end_edit());
            if width as f64 <= self.limit {
                last = Some((i, width));
                i += 1;
                continue;
            }
            match last {
                // Not even the first part fits.
                None => {
                    self.divide_letters(&around);
                }
                Some((at, width)) => self.end_in_word(run, &around, at, width, divisions[at - word.start]),
            }
            if self.width <= self.limit {
                return true;
            }
            // The rest needs one more line. The place itself was looked at.
            i = self.line_start();
            around.start = i;
            last = None;
            i += 1;
        }
        match last {
            None => {
                self.divide_letters(&around);
            }
            Some((at, width)) => self.end_in_word(run, &around, at, width, divisions[at - word.start]),
        }
        true
    }

    fn end_in_word(&mut self, run: &Run, around: &Range<usize>, at: usize, width: f32, d: Division) {
        let next = d.start_edit();
        let rest = run.measure_part(self.text, split(around, at).1, next, EndEdit::None);
        let spaces = (self.sum - self.width) as f32;
        self.end_line(at, width, rest - spaces, rest, d.end_edit(), next);
    }

    /// Ends the line after the last letter that fits. True when the whole range went into it.
    fn divide_letters(&mut self, r: &Range<usize>) -> bool {
        let mut width = self.m.widths[r.start];
        for i in r.start + 1..r.end {
            let w = self.m.widths[i];
            if w == 0.0 {
                continue;
            }
            if (width + w) as f64 > self.limit {
                self.end_line(
                    i,
                    width,
                    (self.width - width as f64) as f32,
                    (self.sum - width as f64) as f32,
                    EndEdit::None,
                    StartEdit::None,
                );
                return false;
            }
            width += w;
        }
        self.end_line(r.end, self.width as f32, 0.0, 0.0, EndEdit::None, StartEdit::None);
        true
    }
}

const NEVER: f32 = f32::MAX;
/// A line that is too long is worse than everything but no line.
const TOO_LONG: f32 = 1e12;
/// Words are divided between any letters only when nothing else helps.
const DESPERATE: f32 = 1e10;

/// A place where a line could end.
struct Candidate {
    at: usize,
    /// The width of the text up to here, when the line goes on after it, and when it ends here.
    before: f32,
    after: f32,
    penalty: f32,
    spaces_before: u32,
    spaces_after: u32,
    division: Division,
}

fn optimal(text: &[u16], m: &MeasuredText, rules: &BreakRules, o: &LineOptions) -> Vec<Break> {
    let first = Candidate {
        at: 0,
        before: 0.0,
        after: 0.0,
        penalty: 0.0,
        spaces_before: 0,
        spaces_after: 0,
        division: Division::None,
    };
    let mut all = vec![first];
    let mut line_penalty = 0.0f32;
    let least = o.least_width();
    let mut walk = Walk::new(rules, text);
    let mut hyphens = m.hyphens.iter().peekable();
    for run in &m.runs {
        let mut hyphen_penalty = 0.0;
        if let Some(s) = run.style() {
            hyphen_penalty = 0.5 * s.size * s.scale_x * o.width_of(0);
            if o.hyphenation == Hyphenation::Normal {
                hyphen_penalty *= 4.0;
            }
            if o.justified {
                // Hyphens make even spaces, and that counts more here.
                hyphen_penalty *= 0.25;
            } else {
                line_penalty = line_penalty.max(hyphen_penalty * 2.0);
            }
        }
        walk.enter(run);
        for i in run.range.clone() {
            let can_break = run.can_break() || i + 1 == run.range.end;
            walk.feed(i, text[i], m.widths[i], can_break);
            let at = i + 1;
            if at != walk.next_break {
                continue;
            }
            let around = walk.around();
            let mut inside: Vec<&HyphenBreak> = Vec::new();
            while let Some(h) = hyphens.next_if(|h| h.offset < around.end) {
                if o.hyphenation != Hyphenation::None {
                    inside.push(h);
                }
            }
            let letters =
                if walk.inner - walk.sum_at_break > least { letters(m, &around) } else { Vec::new() };
            merge(&inside, &letters, &walk, hyphen_penalty, &mut all);
            // Letters that are drawn with the ones before them are no place to end.
            if run.style().is_some() || at == run.range.end || m.widths[at] > 0.0 {
                all.push(Candidate {
                    at,
                    before: walk.sum,
                    after: walk.inner,
                    penalty: if walk.breaker.is_bad() { hyphen_penalty } else { 0.0 },
                    spaces_before: walk.spaces,
                    spaces_after: walk.inner_spaces,
                    division: Division::None,
                });
            }
        }
    }
    choose(&all, line_penalty, walk.space_width, o)
}

/// Every letter of a word that is too long for a line.
fn letters(m: &MeasuredText, r: &Range<usize>) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    let mut width = m.widths[r.start];
    for i in r.start + 1..r.end {
        let w = m.widths[i];
        if w != 0.0 {
            out.push((i, width));
            width += w;
        }
    }
    out
}

/// Adds the places inside of a word in the order of the text.
fn merge(
    hyphens: &[&HyphenBreak],
    letters: &[(usize, f32)],
    walk: &Walk<'_>,
    penalty: f32,
    out: &mut Vec<Candidate>,
) {
    let (mut h, mut l) = (hyphens.iter().peekable(), letters.iter().peekable());
    let spaces = walk.inner_spaces;
    loop {
        let letter_first = match (l.peek(), h.peek()) {
            (None, None) => return,
            (Some(l), Some(h)) => l.0 <= h.offset,
            (l, _) => l.is_some(),
        };
        if letter_first {
            if let Some((at, width)) = l.next() {
                let sum = walk.sum_at_break + width;
                out.push(Candidate {
                    at: *at,
                    before: sum,
                    after: sum,
                    penalty: DESPERATE,
                    spaces_before: spaces,
                    spaces_after: spaces,
                    division: Division::Plain,
                });
            }
        } else if let Some(h) = h.next() {
            out.push(Candidate {
                at: h.offset,
                before: walk.sum - h.second,
                after: walk.sum_at_break + h.first,
                penalty,
                spaces_before: spaces,
                spaces_after: spaces,
                division: h.division,
            });
        }
    }
}

/// The best way to each place: its score, the place before it and the count of lines.
struct Best {
    score: f32,
    from: usize,
    lines: usize,
}

fn choose(all: &[Candidate], line_penalty: f32, space: f32, o: &LineOptions) -> Vec<Break> {
    // Spaces of justified lines may get a third narrower.
    let shrink = if o.justified { space / 3.0 } else { 0.0 };
    let mut best = vec![Best { score: 0.0, from: 0, lines: 0 }];
    let mut active = 0;
    for (i, c) in all.iter().enumerate().skip(1) {
        let last = i + 1 == all.len();
        let mut lowest = NEVER;
        let mut from = 0;
        let mut line = best[active].lines;
        let mut width = o.width_of(line);
        let mut left = c.after - width;
        let mut hope = 0.0;
        let first = active;
        for j in first..i {
            let n = best[j].lines;
            if n != line {
                let new = o.width_of(n);
                if new != width {
                    // Android moves the edge with the old width here, and its breaks depend on that.
                    left = c.after - width;
                    hope = 0.0;
                    width = new;
                }
                line = n;
            }
            let score = best[j].score;
            if score + hope >= lowest {
                continue;
            }
            let free = all[j].before - left;
            let mut cost = 0.0;
            let mut more = 0.0;
            if (last || !o.justified) && free < 0.0 {
                cost = TOO_LONG;
            } else if last && o.strategy != Strategy::Balanced {
                more = 4.0 * all[j].penalty;
            } else {
                cost = free * free;
                if free < 0.0 {
                    let spaces = c.spaces_after.wrapping_sub(all[j].spaces_before);
                    cost = if -free < shrink * spaces as f32 { cost * 4.0 } else { TOO_LONG };
                }
            }
            if free < 0.0 {
                active = j + 1;
            } else {
                hope = cost;
            }
            let total = score + cost + more;
            if total <= lowest {
                lowest = total;
                from = j;
            }
        }
        best.push(Best { score: lowest + c.penalty + line_penalty, from, lines: best[from].lines + 1 });
    }
    let mut out = Vec::new();
    let mut i = all.len() - 1;
    while i > 0 {
        let from = best[i].from;
        out.push(Break {
            end: all[i].at,
            width: all[i].after - all[from].before,
            edits: HyphenEdits(all[from].division.start_edit(), all[i].division.end_edit()),
        });
        i = from;
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_of_lines() {
        let o = LineOptions {
            first_width: 50.0,
            first_lines: 2,
            width: 100.0,
            indents: vec![10.0, 0.0, 5.0],
            ..LineOptions::default()
        };
        let w: Vec<f32> = (0..5).map(|i| o.width_of(i)).collect();
        assert_eq!(w, [40.0, 50.0, 95.0, 95.0, 95.0]);
        assert_eq!(o.least_width(), 40.0);
        let t = LineOptions { tabs: vec![7.0], tab_width: 20.0, ..LineOptions::default() };
        assert_eq!((t.next_tab(3.0), t.next_tab(7.0), t.next_tab(20.0)), (7.0, 20.0, 40.0));
    }
}
