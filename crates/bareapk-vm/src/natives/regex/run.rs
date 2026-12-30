//! Matches a program against a text. All state is on the heap, so no text or pattern can use up the thread's stack.

use super::Shared;
use super::parse::{Assertion, Greed, NO_MAX};
use super::program::{Inst, One, Program};
use crate::natives::icu::props::{Case, Props, category as cat};

/// Too many choices were open at once.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooDeep;

/// The most entries of the stack, 64 MB of memory.
const LIMIT: usize = 4 << 20;

/// What to do when the current way fails.
#[derive(Clone, Copy)]
enum Entry {
    /// Go on there.
    Branch { pc: u32, at: u32 },
    /// Give a register its value back, and fail again.
    Restore { register: u32, old: i32 },
    /// Give back one character of a loop, down to `low`.
    Retreat { pc: u32, low: u32, at: u32 },
    /// Take one more character in a loop that wants few. The register count is the characters left.
    Advance { pc: u32, at: u32, left: u32 },
    /// Start looking behind from one unit further back.
    Behind { pc: u32, at: u32, back: u32 },
}

pub(super) struct Bounds {
    /// Where `find` may look.
    pub start: usize,
    pub end: usize,
    /// Anchors hold at the ends of the region, and not only at those of the text.
    pub anchoring: bool,
    /// Looking around may see text outside of the region.
    pub transparent: bool,
}

pub(super) struct Machine<'a> {
    pub program: &'a Program,
    pub props: &'a Props,
    pub text: &'a [u16],
    pub bounds: Bounds,
    pub registers: Vec<i32>,
    stack: Vec<Entry>,
    /// The match before, for `\G`.
    pub last_end: usize,
    /// The end of the text was seen, so more text could change the result.
    pub hit_end: bool,
    /// More text could turn the match into none.
    pub require_end: bool,
    shared: &'a Shared,
}

fn is_line_end(u: u16, unix: bool) -> bool {
    if unix { u == 0xa } else { matches!(u, 0xa..=0xd | 0x85 | 0x2028 | 0x2029) }
}

impl<'a> Machine<'a> {
    pub fn new(
        program: &'a Program,
        shared: &'a Shared,
        text: &'a [u16],
        bounds: Bounds,
    ) -> Self {
        Machine {
            program,
            props: &shared.icu.props,
            text,
            bounds,
            registers: vec![-1; program.registers],
            stack: Vec::new(),
            last_end: 0,
            hit_end: false,
            require_end: false,
            shared,
        }
    }

    /// The character at `at`, which is before `end`, and the place after it.
    #[inline]
    fn char_at(&self, at: usize, end: usize) -> (u32, usize) {
        let u = self.text[at];
        if u & 0xfc00 == 0xd800
            && at + 1 < end
            && let Some(low) = self.text.get(at + 1).filter(|l| **l & 0xfc00 == 0xdc00)
        {
            return (0x1_0000 + ((u32::from(u) & 0x3ff) << 10) + (u32::from(*low) & 0x3ff), at + 2);
        }
        (u.into(), at + 1)
    }

    /// The place of the character in front of `at`, which is after `start`.
    fn before(&self, at: usize, start: usize) -> usize {
        let pair =
            at >= start + 2 && self.text[at - 1] & 0xfc00 == 0xdc00 && self.text[at - 2] & 0xfc00 == 0xd800;
        if pair { at - 2 } else { at - 1 }
    }

    #[inline]
    fn fits(&self, one: &One, c: u32) -> bool {
        match one {
            One::Char(want) => c == *want,
            One::Fold(want) => c == *want || self.props.map(c, Case::Fold) == *want,
            One::Set(s) => s.has(c),
            One::Dot { all: true, .. } => true,
            One::Dot { unix, .. } => c > 0xffff || !is_line_end(c as u16, *unix),
        }
    }

    fn look_bounds(&self) -> (usize, usize) {
        if self.bounds.transparent { (0, self.text.len()) } else { (self.bounds.start, self.bounds.end) }
    }

    fn anchor_bounds(&self) -> (usize, usize) {
        if self.bounds.anchoring { (self.bounds.start, self.bounds.end) } else { (0, self.text.len()) }
    }

    fn holds(&mut self, a: Assertion, at: usize) -> bool {
        let (start, end) = self.anchor_bounds();
        match a {
            Assertion::Start | Assertion::TextStart => at == start,
            Assertion::LineStart { unix } => {
                at == start
                    || at < end
                        && is_line_end(self.text[at - 1], unix)
                        // Not between the two characters of one line end.
                        && !(!unix && self.text[at - 1] == 0xd && self.text[at] == 0xa)
            }
            Assertion::TextEnd => {
                let is_end = at >= end;
                self.note_end(is_end);
                is_end
            }
            Assertion::End { unix } => {
                if at >= end {
                    self.note_end(true);
                    return true;
                }
                // In front of the last line end.
                let last = end - at == 1
                    && is_line_end(self.text[at], unix)
                    && !(!unix && self.text[at] == 0xa && at > start && self.text[at - 1] == 0xd);
                let pair = !unix && end - at == 2 && self.text[at] == 0xd && self.text[at + 1] == 0xa;
                self.note_end(last || pair);
                last || pair
            }
            Assertion::LineEnd { unix } => {
                if at >= end {
                    self.note_end(true);
                    return true;
                }
                is_line_end(self.text[at], unix)
                    && !(!unix && self.text[at] == 0xa && at > start && self.text[at - 1] == 0xd)
            }
            Assertion::WordEdge => self.word_edge(at),
            Assertion::NoWordEdge => !self.word_edge(at),
            Assertion::LastMatch => at == self.last_end,
        }
    }

    fn note_end(&mut self, is_end: bool) {
        self.hit_end |= is_end;
        self.require_end |= is_end;
    }

    /// Marks belong to the character before them, so there is no edge in front of one.
    fn word_edge(&mut self, at: usize) -> bool {
        const MARKS: u32 = 1 << cat::NONSPACING | 1 << cat::ENCLOSING | 1 << cat::FORMAT;
        let (start, end) = self.look_bounds();
        let mut is_word = false;
        if at >= end {
            self.hit_end = true;
        } else {
            let (c, _) = self.char_at(at, end);
            if self.props.is_in(c, MARKS) {
                return false;
            }
            is_word = self.shared.words().has(c);
        }
        let mut p = at;
        while p > start {
            p = self.before(p, start);
            let (c, _) = self.char_at(p, end);
            if !self.props.is_in(c, MARKS) {
                return self.shared.words().has(c) != is_word;
            }
        }
        is_word
    }

    #[inline]
    fn set(&mut self, register: u32, value: i32) {
        let old = std::mem::replace(&mut self.registers[register as usize], value);
        if !self.stack.is_empty() && old != value {
            self.stack.push(Entry::Restore { register, old });
        }
    }

    /// Takes the choices above a height away. What restores registers stays, for choices further below.
    fn cut(&mut self, height: usize) {
        let mut keep = height;
        for i in height..self.stack.len() {
            if matches!(self.stack[i], Entry::Restore { .. }) {
                self.stack[keep] = self.stack[i];
                keep += 1;
            }
        }
        self.stack.truncate(keep);
    }

    /// Tries to match at one place. With `whole`, the match must reach the end of the region.
    pub fn match_at(&mut self, start: usize, whole: bool) -> Result<bool, TooDeep> {
        self.registers.fill(-1);
        self.stack.clear();
        let program = self.program;
        let end = self.bounds.end;
        let (mut pc, mut at) = (0usize, start);
        // Inside of a look-around with transparent bounds, more of the text can be read.
        let mut limit = end;
        loop {
            if self.stack.len() > LIMIT {
                return Err(TooDeep);
            }
            let ok = match &program.insts[pc] {
                Inst::Unit(u) => {
                    if at < limit {
                        let same = self.text[at] == *u;
                        at += 1;
                        pc += 1;
                        same
                    } else {
                        self.hit_end = true;
                        false
                    }
                }
                Inst::One(one) => {
                    if at < limit {
                        let (c, next) = self.char_at(at, limit);
                        at = next;
                        pc += 1;
                        self.fits(one, c)
                    } else {
                        self.hit_end = true;
                        false
                    }
                }
                Inst::Jump(to) => {
                    pc = *to as usize;
                    true
                }
                Inst::Split(a, b) => {
                    self.stack.push(Entry::Branch { pc: *b, at: at as u32 });
                    pc = *a as usize;
                    true
                }
                Inst::Save(r) => {
                    self.set(*r, at as i32);
                    pc += 1;
                    true
                }
                Inst::Zero(r) => {
                    self.set(*r, 0);
                    pc += 1;
                    true
                }
                Inst::Repeat { count, body, min, max, lazy } => {
                    let n = self.registers[*count as usize] as u32 + 1;
                    self.set(*count, n as i32);
                    let (again, on) = (*body, pc as u32 + 1);
                    if n < *min {
                        pc = again as usize;
                    } else if n >= *max && *max != NO_MAX {
                        pc = on as usize;
                    } else {
                        let (first, second) = if *lazy { (on, again) } else { (again, on) };
                        self.stack.push(Entry::Branch { pc: second, at: at as u32 });
                        pc = first as usize;
                    }
                    true
                }
                Inst::Progress { start, exit } => {
                    pc = if self.registers[*start as usize] == at as i32 { *exit as usize } else { pc + 1 };
                    true
                }
                Inst::Many { one, min, max, greed } => {
                    self.many(one, *min, *max, *greed, &mut pc, &mut at, limit)
                }
                Inst::Assert(a) => {
                    pc += 1;
                    self.holds(*a, at)
                }
                Inst::Enter(mark) => {
                    let height = self.stack.len();
                    self.set(*mark, height as i32);
                    pc += 1;
                    true
                }
                Inst::Commit(mark) => {
                    let height = self.registers[*mark as usize] as usize;
                    self.cut(height);
                    pc += 1;
                    true
                }
                Inst::Ahead { mark, negative, end } => {
                    // A failure inside comes back here. For a negative one that is success, behind the body.
                    let height = self.stack.len();
                    let way = if *negative { *end } else { u32::MAX };
                    self.stack.push(Entry::Branch { pc: way, at: at as u32 });
                    self.set(*mark, height as i32);
                    limit = self.look_bounds().1;
                    pc += 1;
                    true
                }
                Inst::Behind { mark, negative, end, min, .. } => {
                    let height = self.stack.len();
                    let way = if *negative { *end } else { u32::MAX };
                    self.stack.push(Entry::Branch { pc: way, at: at as u32 });
                    self.set(*mark, height as i32);
                    self.stack.push(Entry::Behind { pc: pc as u32, at: at as u32, back: *min });
                    false
                }
                Inst::LookEnd { mark, negative, behind } => {
                    let height = self.registers[*mark as usize] as usize;
                    let Entry::Branch { at: origin, .. } = self.stack[height] else {
                        unreachable!("a look-around pushes its place first")
                    };
                    if *behind && at != origin as usize {
                        false
                    } else {
                        limit = end;
                        if *negative {
                            // The body matched, so all of its choices go, and with them the way behind it.
                            self.undo_to(height);
                            false
                        } else {
                            self.stack[height] =
                                Entry::Restore { register: *mark, old: self.registers[*mark as usize] };
                            self.cut(height);
                            at = origin as usize;
                            pc += 1;
                            true
                        }
                    }
                }
                Inst::Back(group) | Inst::BackFold(group) => {
                    let fold = matches!(program.insts[pc], Inst::BackFold(_));
                    pc += 1;
                    match self.back(*group as usize, fold, at, limit) {
                        Some(next) => {
                            at = next;
                            true
                        }
                        None => false,
                    }
                }
                Inst::Cluster => {
                    pc += 1;
                    if at < limit {
                        at = self.cluster(at, limit);
                        true
                    } else {
                        self.hit_end = true;
                        false
                    }
                }
                Inst::Match => {
                    if whole && at != end {
                        false
                    } else {
                        self.registers[0] = start as i32;
                        self.registers[1] = at as i32;
                        return Ok(true);
                    }
                }
            };
            if ok {
                continue;
            }
            // Go back to the last choice.
            loop {
                match self.stack.pop() {
                    None => return Ok(false),
                    Some(Entry::Restore { register, old }) => self.registers[register as usize] = old,
                    Some(Entry::Branch { pc: u32::MAX, .. }) => limit = end,
                    Some(Entry::Branch { pc: p, at: a }) => {
                        (pc, at) = (p as usize, a as usize);
                        if a as usize <= end {
                            // A choice outside of a look-around has the normal limit. Those inside set it again below.
                            limit = self.limit_for(end);
                        }
                        break;
                    }
                    Some(Entry::Retreat { pc: p, low, at: a }) => {
                        let back = self.before(a as usize, low as usize) as u32;
                        if back > low {
                            self.stack.push(Entry::Retreat { pc: p, low, at: back });
                        }
                        (pc, at) = (p as usize, back as usize);
                        break;
                    }
                    Some(Entry::Advance { pc: p, at: a, left }) => {
                        let Inst::Many { one, .. } = &program.insts[p as usize] else {
                            unreachable!("only loops over characters advance")
                        };
                        if a as usize >= limit {
                            self.hit_end = true;
                            continue;
                        }
                        let (c, next) = self.char_at(a as usize, limit);
                        if !self.fits(one, c) {
                            continue;
                        }
                        if left > 1 {
                            let left = if left == NO_MAX { left } else { left - 1 };
                            self.stack.push(Entry::Advance { pc: p, at: next as u32, left });
                        }
                        (pc, at) = (p as usize + 1, next);
                        break;
                    }
                    Some(Entry::Behind { pc: p, at: a, back }) => {
                        let Inst::Behind { max, .. } = &program.insts[p as usize] else {
                            unreachable!("only looking behind goes back")
                        };
                        let first = self.look_bounds().0;
                        if back > *max || (back as usize) > a as usize - first {
                            continue;
                        }
                        self.stack.push(Entry::Behind { pc: p, at: a, back: back + 1 });
                        limit = self.look_bounds().1;
                        (pc, at) = (p as usize + 1, (a - back) as usize);
                        break;
                    }
                }
            }
        }
    }

    /// The limit for a choice: that of the innermost look-around that is still open.
    fn limit_for(&self, end: usize) -> usize {
        if !self.bounds.transparent {
            return end;
        }
        // Bounds are transparent only by request, so this search is rare.
        let inside = self.stack.iter().any(|e| matches!(e, Entry::Branch { pc: u32::MAX, .. }));
        if inside { self.text.len() } else { end }
    }

    fn undo_to(&mut self, height: usize) {
        while self.stack.len() > height {
            if let Some(Entry::Restore { register, old }) = self.stack.pop() {
                self.registers[register as usize] = old;
            }
        }
    }

    #[inline]
    fn many(
        &mut self,
        one: &One,
        min: u32,
        max: u32,
        greed: Greed,
        pc: &mut usize,
        at: &mut usize,
        limit: usize,
    ) -> bool {
        let wanted = if greed == Greed::Lazy { min } else { max };
        let (mut p, mut n, mut low) = (*at, 0, if min == 0 { *at } else { usize::MAX });
        while n < wanted {
            if p >= limit {
                self.hit_end = true;
                break;
            }
            let (c, next) = self.char_at(p, limit);
            if !self.fits(one, c) {
                break;
            }
            p = next;
            n += 1;
            if n == min {
                low = p;
            }
        }
        if n < min {
            return false;
        }
        let here = *pc as u32;
        match greed {
            Greed::Greedy if p > low => {
                self.stack.push(Entry::Retreat { pc: here + 1, low: low as u32, at: p as u32 });
            }
            Greed::Lazy if max > min => {
                let left = if max == NO_MAX { NO_MAX } else { max - min };
                self.stack.push(Entry::Advance { pc: here, at: p as u32, left });
            }
            _ => {}
        }
        *at = p;
        *pc += 1;
        true
    }

    fn back(&mut self, group: usize, fold: bool, at: usize, limit: usize) -> Option<usize> {
        let (start, end) = (self.registers[group * 2], self.registers[group * 2 + 1]);
        if start < 0 || end < 0 {
            return None;
        }
        let (mut p, mut q, end) = (start as usize, at, end as usize);
        while p < end {
            if q >= limit {
                self.hit_end = true;
                return None;
            }
            let ((a, next_p), (b, next_q)) = (self.char_at(p, end), self.char_at(q, limit));
            let same = a == b || fold && self.props.map(a, Case::Fold) == self.props.map(b, Case::Fold);
            if !same {
                return None;
            }
            (p, q) = (next_p, next_q);
        }
        Some(q)
    }

    /// The end of what a reader sees as one character.
    fn cluster(&self, at: usize, limit: usize) -> usize {
        const EXTEND: u32 = 1 << cat::NONSPACING | 1 << cat::ENCLOSING | 1 << cat::SPACING;
        const JOINER: u32 = 0x200d;
        let is_flag = |c: u32| (0x1f1e6..=0x1f1ff).contains(&c);
        let (first, mut p) = self.char_at(at, limit);
        if first == 0xd && p < limit && self.text[p] == 0xa {
            return p + 1;
        }
        if first < 0x20 {
            return p;
        }
        let mut last = first;
        let mut flags = u32::from(is_flag(first));
        while p < limit {
            let (c, next) = self.char_at(p, limit);
            let joins = self.props.is_in(c, EXTEND)
                || c == JOINER
                || (0x1f3fb..=0x1f3ff).contains(&c)
                || last == JOINER && c > 0x2000
                || is_flag(c) && flags == 1
                || (0x1160..0x1200).contains(&c) && (0x1100..0x1200).contains(&last);
            if !joins {
                break;
            }
            flags += u32::from(is_flag(c));
            (last, p) = (c, next);
        }
        p
    }

    /// Looks for the first match from `from` on.
    pub fn find(&mut self, from: usize) -> Result<bool, TooDeep> {
        let end = self.bounds.end;
        let mut at = from;
        if self.program.anchored {
            return if at == self.anchor_bounds().0 { self.match_at(at, false) } else { Ok(false) };
        }
        let prefix = &self.program.prefix;
        while at <= end {
            if !prefix.is_empty() {
                let rest = &self.text[at..end];
                let found =
                    rest.iter().position(|u| *u == prefix[0]).filter(|i| rest.len() - i >= prefix.len());
                let Some(i) = found else {
                    self.hit_end = true;
                    return Ok(false);
                };
                at += i;
                if self.text[at..at + prefix.len()] != prefix[..] {
                    at += 1;
                    continue;
                }
            } else if let Some(first) = &self.program.first {
                match self.text[at..end].iter().position(|u| first[usize::from(*u & 0xff)]) {
                    Some(i) => at += i,
                    None => {
                        self.hit_end = true;
                        return Ok(false);
                    }
                }
            }
            if self.match_at(at, false)? {
                return Ok(true);
            }
            if at >= end {
                break;
            }
            at = self.char_at(at, end).1;
        }
        self.hit_end = true;
        Ok(false)
    }
}
