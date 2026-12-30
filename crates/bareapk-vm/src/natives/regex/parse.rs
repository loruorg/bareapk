//! From the text of a pattern to a tree.

use std::sync::Arc;

use super::set::{LAST, NamedSets, Set};
use crate::hash::Map;
use crate::natives::icu::Icu;
use crate::natives::icu::props::Case;

/// Flags by the numbers of ICU.
pub(super) const CASE: u32 = 2;
pub(super) const COMMENTS: u32 = 4;
pub(super) const MULTILINE: u32 = 8;
pub(super) const LITERAL: u32 = 16;
pub(super) const DOTALL: u32 = 32;
pub(super) const UNIX_LINES: u32 = 1;

/// An error with the texts of ICU, and the place in the pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Error {
    pub text: &'static str,
    pub at: usize,
}

const SYNTAX: &str = "Syntax error in regexp pattern.";
const PARENTHESES: &str = "Incorrectly nested parentheses in regexp pattern.";
const PROPERTY: &str = "Incorrect Unicode property";
const ESCAPE: &str = "Unrecognized backslash escape sequence in pattern";
const BRACKET: &str = "Missing closing bracket in character class";
const INTERVAL: &str = "Error in {min,max} interval";
const INTERVAL_ORDER: &str = "In {min,max}, max is less than min.";
const BIG: &str = "Decimal number is too large.";
const RANGE: &str = "In a character range [x-y], x is greater than y.";
const GROUP: &str = "Back-reference to a non-existent capture group.";
const NAME: &str = "Invalid capture group name.";
const LOOK_BEHIND: &str = "Look-Behind pattern matches must have a bounded maximum length.";

/// Groups inside of each other. Each level uses the stack of the thread.
const MAX_DEPTH: usize = 400;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Greed {
    Greedy,
    Lazy,
    Possessive,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Assertion {
    /// `^`, and with `MULTILINE` also after each line.
    Start,
    LineStart {
        unix: bool,
    },
    /// `$` and `\Z`.
    End {
        unix: bool,
    },
    LineEnd {
        unix: bool,
    },
    /// `\A`
    TextStart,
    /// `\z`
    TextEnd,
    WordEdge,
    NoWordEdge,
    /// `\G`
    LastMatch,
}

#[derive(Clone, Debug)]
pub(super) enum Node {
    Empty,
    Char(u32),
    /// A character without regard to case, folded.
    Fold(u32),
    Set(Arc<Set>),
    /// `.`: with line ends or not.
    Dot {
        all: bool,
        unix: bool,
    },
    Cat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: u32,
        greed: Greed,
    },
    Group(Box<Node>, usize),
    Atomic(Box<Node>),
    Look {
        node: Box<Node>,
        behind: bool,
        negative: bool,
    },
    Back {
        group: usize,
        fold: bool,
    },
    Assert(Assertion),
    /// `\X`
    Cluster,
}

pub(super) struct Parsed {
    pub node: Node,
    pub groups: usize,
    pub names: Map<String, usize>,
}

struct Parser<'a> {
    icu: &'a Icu,
    sets: &'a NamedSets,
    text: Vec<u32>,
    at: usize,
    flags: u32,
    groups: usize,
    names: Map<String, usize>,
    depth: usize,
    /// Back references, which can come before their group.
    wanted: Vec<(usize, usize)>,
}

pub(super) const NO_MAX: u32 = u32::MAX;

pub(super) fn parse(icu: &Icu, sets: &NamedSets, pattern: &[u16], flags: u32) -> Result<Parsed, Error> {
    let text = char::decode_utf16(pattern.iter().copied())
        .map(|c| c.map_or_else(|e| e.unpaired_surrogate().into(), u32::from));
    let mut p = Parser {
        icu,
        sets,
        text: text.collect(),
        at: 0,
        flags,
        groups: 0,
        names: Map::default(),
        depth: 0,
        wanted: Vec::new(),
    };
    if flags & LITERAL != 0 {
        let all = p.text.clone();
        let node = Node::Cat(all.into_iter().map(|c| p.literal(c)).collect());
        return Ok(Parsed { node, groups: 0, names: p.names });
    }
    let node = p.alternatives()?;
    if p.at < p.text.len() {
        return Err(p.error(PARENTHESES));
    }
    if let Some((_, at)) = p.wanted.iter().find(|(g, _)| *g > p.groups) {
        return Err(Error { text: GROUP, at: *at });
    }
    Ok(Parsed { node, groups: p.groups, names: p.names })
}

fn ch(c: char) -> u32 {
    c.into()
}

impl Parser<'_> {
    fn error(&self, text: &'static str) -> Error {
        Error { text, at: self.at.min(self.text.len()) }
    }

    fn peek(&self) -> Option<char> {
        // Lone surrogates are never syntax.
        self.text.get(self.at).map(|c| char::from_u32(*c).unwrap_or('\u{fffd}'))
    }

    fn next(&mut self) -> Option<u32> {
        let c = self.text.get(self.at).copied()?;
        self.at += 1;
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        self.at += usize::from(found);
        found
    }

    fn eat_text(&mut self, text: &str) -> bool {
        let found = text.chars().enumerate().all(|(i, c)| self.text.get(self.at + i) == Some(&ch(c)));
        if found {
            self.at += text.chars().count();
        }
        found
    }

    fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    /// With `COMMENTS`, white space and `#` up to the end of the line mean nothing.
    fn skip_comments(&mut self) {
        if !self.has(COMMENTS) {
            return;
        }
        while let Some(c) = self.text.get(self.at).copied() {
            if c == ch('#') {
                while self.text.get(self.at).is_some_and(|c| !matches!(c, 0xa | 0xd | 0x85 | 0x2028)) {
                    self.at += 1;
                }
            } else if self.icu.props.is_white_space(c) {
                self.at += 1;
            } else {
                return;
            }
        }
    }

    fn literal(&self, c: u32) -> Node {
        if self.has(CASE) {
            let p = &self.icu.props;
            let mut has_other = false;
            p.case_closure(c, |_| has_other = true);
            if has_other {
                return Node::Fold(p.map(c, Case::Fold));
            }
        }
        Node::Char(c)
    }

    fn set(&self, set: Set) -> Node {
        Node::Set(Arc::new(if self.has(CASE) { set.close_case(&self.icu.props) } else { set }))
    }

    fn named(&self, name: &str) -> Option<Arc<Set>> {
        self.sets.get(self.icu, name)
    }

    fn alternatives(&mut self) -> Result<Node, Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error("The pattern is nested too deeply."));
        }
        let mut all = vec![self.sequence()?];
        while self.eat('|') {
            all.push(self.sequence()?);
        }
        self.depth -= 1;
        Ok(if all.len() == 1 { all.remove(0) } else { Node::Alt(all) })
    }

    fn sequence(&mut self) -> Result<Node, Error> {
        let mut parts = Vec::new();
        loop {
            self.skip_comments();
            match self.peek() {
                None | Some('|' | ')') => break,
                Some(_) => {}
            }
            let start = self.at;
            let Some(atom) = self.atom()? else { continue };
            let is_quoted = self.text[start] == ch('\\') && self.text.get(start + 1) == Some(&ch('Q'));
            self.skip_comments();
            match atom {
                // A quantifier belongs to the last character of a quoted text.
                Node::Cat(mut quoted) if is_quoted => {
                    let last = quoted.pop();
                    parts.extend(quoted);
                    if let Some(last) = last {
                        parts.push(self.quantified(last)?);
                    }
                }
                atom => parts.push(self.quantified(atom)?),
            }
        }
        Ok(match parts.len() {
            0 => Node::Empty,
            1 => parts.remove(0),
            _ => Node::Cat(parts),
        })
    }

    fn quantified(&mut self, mut atom: Node) -> Result<Node, Error> {
        loop {
            let (min, max) = match self.peek() {
                Some('*') => (0, NO_MAX),
                Some('+') => (1, NO_MAX),
                Some('?') => (0, 1),
                Some('{') => {
                    self.at += 1;
                    let (min, max) = self.interval()?;
                    self.at -= 1;
                    (min, max)
                }
                _ => return Ok(atom),
            };
            self.at += 1;
            let greed = match self.peek() {
                Some('?') => Greed::Lazy,
                Some('+') => Greed::Possessive,
                _ => Greed::Greedy,
            };
            if greed != Greed::Greedy {
                self.at += 1;
            }
            atom = Node::Repeat { node: Box::new(atom), min, max, greed };
            self.skip_comments();
        }
    }

    /// The numbers of `{min,max}`, up to the closing brace.
    fn interval(&mut self) -> Result<(u32, u32), Error> {
        let min = self.number()?.ok_or_else(|| self.error(INTERVAL))?;
        let max = if self.eat(',') { self.number()?.unwrap_or(NO_MAX) } else { min };
        if self.peek() != Some('}') {
            return Err(self.error(INTERVAL));
        }
        if max < min {
            return Err(self.error(INTERVAL_ORDER));
        }
        self.at += 1;
        Ok((min, max))
    }

    fn number(&mut self) -> Result<Option<u32>, Error> {
        let mut value = None;
        while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
            let v = value.unwrap_or(0u32) as u64 * 10 + u64::from(d);
            if v > 0x7fff_ffff {
                return Err(self.error(BIG));
            }
            value = Some(v as u32);
            self.at += 1;
        }
        Ok(value)
    }

    fn dollar(&self) -> Assertion {
        let unix = self.has(UNIX_LINES);
        if self.has(MULTILINE) { Assertion::LineEnd { unix } } else { Assertion::End { unix } }
    }

    fn atom(&mut self) -> Result<Option<Node>, Error> {
        let Some(c) = self.next() else { return Ok(None) };
        Ok(Some(match char::from_u32(c).unwrap_or('\u{fffd}') {
            '(' => return self.group(),
            '[' => {
                let set = self.class()?;
                self.set(set)
            }
            '.' => Node::Dot { all: self.has(DOTALL), unix: self.has(UNIX_LINES) },
            '^' if self.has(MULTILINE) => Node::Assert(Assertion::LineStart { unix: self.has(UNIX_LINES) }),
            '^' => Node::Assert(Assertion::Start),
            '$' => Node::Assert(self.dollar()),
            '\\' => return self.escape(),
            '*' | '+' | '?' => {
                self.at -= 1;
                return Err(self.error(SYNTAX));
            }
            '{' => return Err(self.error(SYNTAX)),
            _ => self.literal(c),
        }))
    }

    fn group(&mut self) -> Result<Option<Node>, Error> {
        let before = self.flags;
        let wrap: Box<dyn FnOnce(Node) -> Node> = if !self.eat('?') {
            self.groups += 1;
            let index = self.groups;
            Box::new(move |n| Node::Group(Box::new(n), index))
        } else if self.eat(':') {
            Box::new(|n| n)
        } else if self.eat('=') || self.eat('!') {
            let negative = self.text[self.at - 1] == ch('!');
            Box::new(move |n| Node::Look { node: Box::new(n), behind: false, negative })
        } else if self.eat('>') {
            Box::new(|n| Node::Atomic(Box::new(n)))
        } else if self.eat('#') {
            while self.next().ok_or_else(|| self.error(PARENTHESES))? != ch(')') {}
            return Ok(None);
        } else if self.eat_text("<=") || self.eat_text("<!") {
            let negative = self.text[self.at - 1] == ch('!');
            Box::new(move |n| Node::Look { node: Box::new(n), behind: true, negative })
        } else if self.eat('<') {
            let name = self.group_name()?;
            self.groups += 1;
            let index = self.groups;
            if self.names.insert(name, index).is_some() {
                return Err(self.error(NAME));
            }
            Box::new(move |n| Node::Group(Box::new(n), index))
        } else {
            let mut on = true;
            loop {
                let c = self.next().and_then(char::from_u32).ok_or_else(|| self.error(SYNTAX))?;
                let flag = match c {
                    '-' if on => {
                        on = false;
                        continue;
                    }
                    ')' => return Ok(None),
                    ':' => break,
                    'i' => CASE,
                    'd' => UNIX_LINES,
                    'm' => MULTILINE,
                    's' => DOTALL,
                    // Rules of Unicode for letters always hold, and word edges have one definition.
                    'u' | 'w' => 0,
                    'x' => COMMENTS,
                    _ => {
                        self.at -= 1;
                        return Err(self.error("Invalid value for match mode flags."));
                    }
                };
                self.flags = if on { self.flags | flag } else { self.flags & !flag };
            }
            Box::new(|n| n)
        };
        let node = self.alternatives()?;
        if !self.eat(')') {
            return Err(self.error(PARENTHESES));
        }
        self.flags = before;
        let made = wrap(node);
        // Only texts of limited length can be looked for backwards.
        if let Node::Look { node, behind: true, .. } = &made
            && super::program::length(node).1.is_none()
        {
            return Err(self.error(LOOK_BEHIND));
        }
        Ok(Some(made))
    }

    fn group_name(&mut self) -> Result<String, Error> {
        let mut name = String::new();
        while let Some(c) = self.next().and_then(char::from_u32) {
            match c {
                '>' if !name.is_empty() => return Ok(name),
                c if c.is_ascii_alphabetic() || c.is_ascii_digit() && !name.is_empty() => name.push(c),
                _ => break,
            }
        }
        Err(self.error(NAME))
    }

    fn escape(&mut self) -> Result<Option<Node>, Error> {
        let start = self.at - 1;
        let c = self.next().ok_or_else(|| self.error(ESCAPE))?;
        let assertion = |a| Ok(Some(Node::Assert(a)));
        match char::from_u32(c).unwrap_or('\u{fffd}') {
            'b' => assertion(Assertion::WordEdge),
            'B' => assertion(Assertion::NoWordEdge),
            'A' => assertion(Assertion::TextStart),
            'z' => assertion(Assertion::TextEnd),
            'Z' => assertion(Assertion::End { unix: self.has(UNIX_LINES) }),
            'G' => assertion(Assertion::LastMatch),
            'X' => Ok(Some(Node::Cluster)),
            'R' => {
                let one = Node::Set(self.named("v").ok_or_else(|| self.error(PROPERTY))?);
                let pair = Node::Cat(vec![Node::Char(0xd), Node::Char(0xa)]);
                Ok(Some(Node::Atomic(Box::new(Node::Alt(vec![pair, one])))))
            }
            'Q' => {
                let mut quoted = Vec::new();
                while !self.eat_text("\\E") {
                    let Some(c) = self.next() else { break };
                    quoted.push(self.literal(c));
                }
                Ok((!quoted.is_empty()).then_some(Node::Cat(quoted)))
            }
            'E' => Ok(None),
            'k' => {
                if !self.eat('<') {
                    return Err(self.error(NAME));
                }
                let name = self.group_name()?;
                let group = *self.names.get(&name).ok_or_else(|| self.error(NAME))?;
                Ok(Some(Node::Back { group, fold: self.has(CASE) }))
            }
            d @ '1'..='9' => {
                let mut group = d as usize - '0' as usize;
                // More digits belong to the number as long as there are so many groups.
                while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
                    let longer = group * 10 + d as usize;
                    if longer > self.groups {
                        break;
                    }
                    group = longer;
                    self.at += 1;
                }
                self.wanted.push((group, start));
                Ok(Some(Node::Back { group, fold: self.has(CASE) }))
            }
            _ => {
                self.at = start + 1;
                if let Some(set) = self.set_escape()? {
                    return Ok(Some(self.set((*set).clone())));
                }
                let c = self.char_escape()?;
                Ok(Some(self.literal(c)))
            }
        }
    }

    /// `\d`, `\P{Lu}` and the like. The backslash is gone already. None if it is something else.
    fn set_escape(&mut self) -> Result<Option<Arc<Set>>, Error> {
        let Some(c) = self.peek() else { return Err(self.error(ESCAPE)) };
        let lower = c.to_ascii_lowercase();
        let name = match lower {
            'd' | 'w' | 's' | 'h' | 'v' => {
                self.at += 1;
                lower.to_string()
            }
            'p' => {
                self.at += 1;
                if !self.eat('{') {
                    // One letter without braces.
                    let one = self.next().and_then(char::from_u32).ok_or_else(|| self.error(PROPERTY))?;
                    one.to_string()
                } else {
                    let mut name = String::new();
                    loop {
                        match self.next().and_then(char::from_u32) {
                            Some('}') => break name,
                            Some(c) => name.push(c),
                            None => return Err(self.error(PROPERTY)),
                        }
                    }
                }
            }
            _ => return Ok(None),
        };
        let (name, inverted) = name.strip_prefix('^').map_or((&*name, false), |n| (n, true));
        let set = self.named(name).ok_or_else(|| self.error(PROPERTY))?;
        let negative = c.is_ascii_uppercase() != inverted;
        Ok(Some(if negative { Arc::new(set.inverse()) } else { set }))
    }

    fn hex(&mut self, digits: usize) -> Result<u32, Error> {
        let mut value = 0;
        for _ in 0..digits {
            let d = self.peek().and_then(|c| c.to_digit(16)).ok_or_else(|| self.error(ESCAPE))?;
            value = value << 4 | d;
            self.at += 1;
        }
        Ok(value)
    }

    /// An escape that stands for one character.
    fn char_escape(&mut self) -> Result<u32, Error> {
        let c = self.next().ok_or_else(|| self.error(ESCAPE))?;
        Ok(match char::from_u32(c).unwrap_or('\u{fffd}') {
            't' => 9,
            'n' => 10,
            'r' => 13,
            'f' => 12,
            'a' => 7,
            'e' => 27,
            '0' => {
                let mut value = 0;
                let mut count = 0;
                while let Some(d) = self.peek().and_then(|c| c.to_digit(8)) {
                    if count == 3 || value * 8 + d > 0o377 {
                        break;
                    }
                    value = value * 8 + d;
                    count += 1;
                    self.at += 1;
                }
                if count == 0 {
                    return Err(self.error(ESCAPE));
                }
                value
            }
            'x' => {
                if !self.eat('{') {
                    return self.hex(2);
                }
                let mut value = 0u32;
                while !self.eat('}') {
                    let d = self.peek().and_then(|c| c.to_digit(16)).ok_or_else(|| self.error(ESCAPE))?;
                    value = value << 4 | d;
                    if value > LAST {
                        return Err(self.error(ESCAPE));
                    }
                    self.at += 1;
                }
                value
            }
            'u' => {
                let high = self.hex(4)?;
                // A pair of escapes is one character.
                if (0xd800..0xdc00).contains(&high) && self.eat_text("\\u") {
                    let low = self.hex(4)?;
                    if (0xdc00..0xe000).contains(&low) {
                        return Ok(0x1_0000 + ((high - 0xd800) << 10) + (low - 0xdc00));
                    }
                    self.at -= 6;
                }
                high
            }
            'U' => self.hex(8)?,
            'c' => self.next().ok_or_else(|| self.error(ESCAPE))? & 0x1f,
            c if c.is_ascii_alphabetic() => {
                self.at -= 1;
                return Err(self.error(ESCAPE));
            }
            _ => c,
        })
    }

    /// A set in brackets, after the first one.
    fn class(&mut self) -> Result<Set, Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error("The pattern is nested too deeply."));
        }
        let negative = self.eat('^');
        let mut whole: Option<(Set, bool)> = None;
        let mut current: Vec<(u32, u32)> = Vec::new();
        let mut first = true;
        let finish = |whole: Option<(Set, bool)>, current: Vec<(u32, u32)>| {
            let right = Set::from_ranges(current);
            match whole {
                None => right,
                Some((left, true)) => left.intersection(&right),
                Some((left, false)) => left.intersection(&right.inverse()),
            }
        };
        loop {
            if self.has(COMMENTS) {
                self.skip_comments();
            }
            let Some(c) = self.next() else { return Err(self.error(BRACKET)) };
            let low = match char::from_u32(c).unwrap_or('\u{fffd}') {
                ']' if !first => break,
                '[' if self.eat(':') => {
                    let inverted = self.eat('^');
                    let mut name = String::new();
                    while !self.eat_text(":]") {
                        name.push(self.next().and_then(char::from_u32).ok_or_else(|| self.error(BRACKET))?);
                    }
                    let set = self.named(&name).ok_or_else(|| self.error(PROPERTY))?;
                    let set = if inverted { set.inverse() } else { (*set).clone() };
                    current.extend(set.ranges());
                    first = false;
                    continue;
                }
                '[' => {
                    current.extend(self.class()?.ranges());
                    first = false;
                    continue;
                }
                sign @ ('&' | '-') if self.text.get(self.at) == Some(&c) && !first => {
                    self.at += 1;
                    whole = Some((finish(whole.take(), std::mem::take(&mut current)), sign == '&'));
                    continue;
                }
                '\\' => {
                    if self.eat('Q') {
                        while !self.eat_text("\\E") {
                            let c = self.next().ok_or_else(|| self.error(BRACKET))?;
                            current.push((c, c));
                        }
                        first = false;
                        continue;
                    }
                    if let Some(set) = self.set_escape()? {
                        current.extend(set.ranges());
                        first = false;
                        continue;
                    }
                    self.char_escape()?
                }
                _ => c,
            };
            first = false;
            // A minus at the end of the set is a character.
            let is_range = self.peek() == Some('-')
                && self
                    .text
                    .get(self.at + 1)
                    .is_some_and(|c| *c != ch(']') && *c != ch('[') && *c != ch('-'));
            let mut high = low;
            if is_range {
                self.at += 1;
                let c = self.next().ok_or_else(|| self.error(BRACKET))?;
                high = if c == ch('\\') {
                    let after = self.at;
                    if let Some(set) = self.set_escape()? {
                        // `a-\d` is three things.
                        current.extend(set.ranges());
                        current.extend([(low, low), (ch('-'), ch('-'))]);
                        debug_assert!(self.at > after);
                        continue;
                    }
                    self.char_escape()?
                } else {
                    c
                };
                if high < low {
                    return Err(self.error(RANGE));
                }
            }
            current.push((low, high));
        }
        self.depth -= 1;
        let set = finish(whole, current);
        // Case must not matter before the set is turned around.
        let set = if self.has(CASE) { set.close_case(&self.icu.props) } else { set };
        Ok(if negative { set.inverse() } else { set })
    }
}
