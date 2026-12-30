//! From the tree of a pattern to a list of instructions.

use std::sync::Arc;

use super::parse::{Assertion, Greed, NO_MAX, Node, Parsed};
use super::set::Set;
use crate::hash::Map;
use crate::natives::icu::props::{Case, Props};

/// What one character must be.
#[derive(Clone, Debug)]
pub(super) enum One {
    Char(u32),
    Fold(u32),
    Set(Arc<Set>),
    Dot { all: bool, unix: bool },
}

#[derive(Clone, Debug)]
pub(super) enum Inst {
    /// One unit, for characters that are one.
    Unit(u16),
    One(One),
    Jump(u32),
    /// Tries the first way, then the second.
    Split(u32, u32),
    /// Stores the position in a register.
    Save(u32),
    /// Sets a register to zero.
    Zero(u32),
    /// The end of a loop body that counts: goes to `body` or on, depending on the count.
    Repeat {
        count: u32,
        body: u32,
        min: u32,
        max: u32,
        lazy: bool,
    },
    /// Leaves a loop whose body matched nothing since the register was saved.
    Progress {
        start: u32,
        exit: u32,
    },
    /// A loop over single characters.
    Many {
        one: One,
        min: u32,
        max: u32,
        greed: Greed,
    },
    Assert(Assertion),
    /// Remembers the height of the stack in a register.
    Enter(u32),
    /// Forgets all choices since `Enter`.
    Commit(u32),
    /// Looks ahead: the text of the body up to `end` must match, or must not.
    Ahead {
        mark: u32,
        negative: bool,
        end: u32,
    },
    /// Looks behind: the body must end here. It starts `min` to `max` units before.
    Behind {
        mark: u32,
        negative: bool,
        end: u32,
        min: u32,
        max: u32,
    },
    /// The end of the body of either of the two.
    LookEnd {
        mark: u32,
        negative: bool,
        behind: bool,
    },
    Back(u32),
    BackFold(u32),
    Cluster,
    Match,
}

#[derive(Debug, Default)]
pub(crate) struct Program {
    pub insts: Vec<Inst>,
    /// Registers: two for each group, then those of loops.
    pub registers: usize,
    pub groups: usize,
    pub names: Map<String, usize>,
    /// Text that each match starts with.
    pub prefix: Vec<u16>,
    /// The first units that a match can have, by their low byte, if they are few.
    pub first: Option<Box<[bool; 256]>>,
    /// Matches only at the start of the text.
    pub anchored: bool,
}

/// The fewest and most units that a node matches. No maximum if there is no limit.
pub(super) fn length(node: &Node) -> (u32, Option<u32>) {
    let width = |c: u32| if c > 0xffff { 2 } else { 1 };
    match node {
        Node::Empty | Node::Assert(_) | Node::Look { .. } => (0, Some(0)),
        Node::Char(c) => (width(*c), Some(width(*c))),
        // Characters that differ by case can differ in length too.
        Node::Fold(_) | Node::Dot { .. } => (1, Some(2)),
        Node::Set(s) => {
            let one = s.ranges().last().is_none_or(|r| r.1 <= 0xffff);
            let two = s.ranges().first().is_some_and(|r| r.0 > 0xffff);
            (if two { 2 } else { 1 }, Some(if one { 1 } else { 2 }))
        }
        Node::Cat(all) => all.iter().map(length).fold((0, Some(0)), |a, b| {
            (a.0.saturating_add(b.0), a.1.zip(b.1).and_then(|(x, y)| x.checked_add(y)))
        }),
        Node::Alt(all) => {
            let lengths: Vec<_> = all.iter().map(length).collect();
            let min = lengths.iter().map(|l| l.0).min().unwrap_or(0);
            (min, lengths.iter().map(|l| l.1).try_fold(0, |a, b| b.map(|b| a.max(b))))
        }
        Node::Repeat { node, min, max, .. } => {
            let (a, b) = length(node);
            let most = if *max == NO_MAX { None } else { b.and_then(|b| b.checked_mul(*max)) };
            (a.saturating_mul(*min), if b == Some(0) { Some(0) } else { most })
        }
        Node::Group(n, _) | Node::Atomic(n) => length(n),
        Node::Back { .. } => (0, None),
        Node::Cluster => (1, None),
    }
}

struct Compiler {
    insts: Vec<Inst>,
    registers: u32,
}

/// Longer counted repeats become loops instead of copies.
const COPIES: u32 = 4;

impl Compiler {
    fn at(&self) -> u32 {
        self.insts.len() as u32
    }

    fn put(&mut self, i: Inst) -> usize {
        self.insts.push(i);
        self.insts.len() - 1
    }

    fn register(&mut self) -> u32 {
        self.registers += 1;
        self.registers - 1
    }

    fn one(node: &Node) -> Option<One> {
        Some(match node {
            Node::Char(c) => One::Char(*c),
            Node::Fold(c) => One::Fold(*c),
            Node::Set(s) => One::Set(s.clone()),
            Node::Dot { all, unix } => One::Dot { all: *all, unix: *unix },
            _ => return None,
        })
    }

    fn node(&mut self, node: &Node) {
        match node {
            Node::Empty => {}
            Node::Char(c) if *c <= 0xffff && !(0xd800..0xe000).contains(c) => {
                self.put(Inst::Unit(*c as u16));
            }
            Node::Char(_) | Node::Fold(_) | Node::Set(_) | Node::Dot { .. } => {
                let one = Self::one(node).expect("each of these is one character");
                self.put(Inst::One(one));
            }
            Node::Cat(all) => all.iter().for_each(|n| self.node(n)),
            Node::Alt(all) => {
                let mut jumps = Vec::new();
                for (i, n) in all.iter().enumerate() {
                    if i + 1 == all.len() {
                        self.node(n);
                        continue;
                    }
                    let split = self.put(Inst::Split(0, 0));
                    self.node(n);
                    jumps.push(self.put(Inst::Jump(0)));
                    self.insts[split] = Inst::Split(split as u32 + 1, self.at());
                }
                let end = self.at();
                jumps.into_iter().for_each(|j| self.insts[j] = Inst::Jump(end));
            }
            Node::Group(n, index) => {
                self.put(Inst::Save(*index as u32 * 2));
                self.node(n);
                self.put(Inst::Save(*index as u32 * 2 + 1));
            }
            Node::Atomic(n) => self.atomic(|c| c.node(n)),
            Node::Repeat { node, min, max, greed } => self.repeat(node, *min, *max, *greed),
            Node::Look { node, behind, negative } => {
                let mark = self.register();
                let start = self.put(Inst::Match);
                self.node(node);
                self.put(Inst::LookEnd { mark, negative: *negative, behind: *behind });
                let end = self.at();
                self.insts[start] = if *behind {
                    let (min, max) = length(node);
                    Inst::Behind { mark, negative: *negative, end, min, max: max.unwrap_or(min) }
                } else {
                    Inst::Ahead { mark, negative: *negative, end }
                };
            }
            Node::Back { group, fold } => {
                self.put(if *fold { Inst::BackFold(*group as u32) } else { Inst::Back(*group as u32) });
            }
            Node::Assert(a) => {
                self.put(Inst::Assert(*a));
            }
            Node::Cluster => {
                self.put(Inst::Cluster);
            }
        }
    }

    fn atomic(&mut self, body: impl FnOnce(&mut Self)) {
        let mark = self.register();
        self.put(Inst::Enter(mark));
        body(self);
        self.put(Inst::Commit(mark));
    }

    fn repeat(&mut self, node: &Node, min: u32, max: u32, greed: Greed) {
        if max == 0 {
            return;
        }
        if let Some(one) = Self::one(node) {
            self.put(Inst::Many { one, min, max, greed });
            return;
        }
        if greed == Greed::Possessive {
            return self.atomic(|c| c.repeat(node, min, max, Greed::Greedy));
        }
        let lazy = greed == Greed::Lazy;
        let ways =
            |body: u32, exit: u32| if lazy { Inst::Split(exit, body) } else { Inst::Split(body, exit) };
        if (min, max) == (0, 1) {
            let split = self.put(Inst::Split(0, 0));
            self.node(node);
            self.insts[split] = ways(split as u32 + 1, self.at());
            return;
        }
        let can_be_empty = length(node).0 == 0;
        if max == NO_MAX && min <= 1 && (min == 0 || !can_be_empty) {
            // A test in front, or behind if the body must run once.
            let test = (min == 0).then(|| self.put(Inst::Split(0, 0)));
            let body = self.at();
            let start = can_be_empty.then(|| {
                let r = self.register();
                self.put(Inst::Save(r));
                r
            });
            self.node(node);
            let progress = start.map(|_| self.put(Inst::Match));
            match test {
                Some(t) => {
                    self.put(Inst::Jump(t as u32));
                    let exit = self.at();
                    self.insts[t] = ways(body, exit);
                    if let (Some(p), Some(start)) = (progress, start) {
                        self.insts[p] = Inst::Progress { start, exit };
                    }
                }
                None => {
                    let next = self.at() + 1;
                    self.put(ways(body, next));
                }
            }
            return;
        }
        if min == max && max <= COPIES {
            (0..max).for_each(|_| self.node(node));
            return;
        }
        // count = 0; if min == 0, a choice; body; count += 1; again or go on
        let count = self.register();
        self.put(Inst::Zero(count));
        let skip = (min == 0).then(|| self.put(Inst::Split(0, 0)));
        let body = self.at();
        let start = can_be_empty.then(|| {
            let r = self.register();
            self.put(Inst::Save(r));
            r
        });
        self.node(node);
        let progress = start.map(|_| self.put(Inst::Match));
        self.put(Inst::Repeat { count, body, min, max, lazy });
        let exit = self.at();
        if let Some(s) = skip {
            self.insts[s] = ways(body, exit);
        }
        if let (Some(p), Some(start)) = (progress, start) {
            self.insts[p] = Inst::Progress { start, exit };
        }
    }
}

pub(super) fn compile(parsed: Parsed, props: &Props) -> Program {
    let mut c = Compiler { insts: Vec::new(), registers: (parsed.groups as u32 + 1) * 2 };
    c.node(&parsed.node);
    c.put(Inst::Match);
    let mut prefix = Vec::new();
    collect_prefix(&parsed.node, &mut prefix);
    let mut first = [false; 256];
    let known = first_units(&parsed.node, props, &mut first) == Some(false);
    let few = known && first.iter().filter(|b| **b).count() < 200;
    Program {
        insts: c.insts,
        registers: c.registers as usize,
        groups: parsed.groups,
        names: parsed.names,
        prefix,
        first: few.then(|| Box::new(first)),
        anchored: starts_text(&parsed.node),
    }
}

fn starts_text(node: &Node) -> bool {
    match node {
        Node::Assert(Assertion::Start | Assertion::TextStart) => true,
        Node::Cat(all) => all.first().is_some_and(starts_text),
        Node::Alt(all) => all.iter().all(starts_text),
        Node::Group(n, _) | Node::Atomic(n) => starts_text(n),
        _ => false,
    }
}

/// Adds the text that the node starts with. False if what follows the node cannot be added.
fn collect_prefix(node: &Node, out: &mut Vec<u16>) -> bool {
    match node {
        Node::Empty => true,
        Node::Char(c) => match char::from_u32(*c) {
            Some(c) => {
                out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                true
            }
            None => false,
        },
        Node::Cat(all) => all.iter().all(|n| collect_prefix(n, out)),
        Node::Group(n, _) | Node::Atomic(n) => collect_prefix(n, out),
        Node::Repeat { node, min, max, .. } if *min > 0 => {
            let whole = collect_prefix(node, out);
            whole && min == max && *min == 1
        }
        _ => false,
    }
}

/// Marks the low bytes of the first units. Some(true) if the node can match nothing, None if everything is possible.
fn first_units(node: &Node, props: &Props, first: &mut [bool; 256]) -> Option<bool> {
    let mut mark = |c: u32| {
        let unit = if c > 0xffff { 0xd800 + ((c - 0x1_0000) >> 10) } else { c };
        first[(unit & 0xff) as usize] = true;
    };
    match node {
        Node::Empty | Node::Assert(_) | Node::Look { .. } => Some(true),
        Node::Char(c) => {
            mark(*c);
            Some(false)
        }
        Node::Fold(c) => {
            mark(*c);
            props.case_closure(*c, &mut mark);
            // Turkish letters fold to the same as a plain i.
            mark(props.map(*c, Case::Upper));
            Some(false)
        }
        Node::Set(s) => {
            let size: u64 = s.ranges().iter().map(|(a, b)| u64::from(b - a) + 1).sum();
            if size > 1000 {
                return None;
            }
            s.ranges().iter().flat_map(|(a, b)| *a..=*b).for_each(mark);
            Some(false)
        }
        Node::Cat(all) => {
            for n in all {
                if !first_units(n, props, first)? {
                    return Some(false);
                }
            }
            Some(true)
        }
        Node::Alt(all) => {
            let mut empty = false;
            for n in all {
                empty |= first_units(n, props, first)?;
            }
            Some(empty)
        }
        Node::Repeat { node, min, .. } => Some(first_units(node, props, first)? || *min == 0),
        Node::Group(n, _) | Node::Atomic(n) => first_units(n, props, first),
        Node::Dot { .. } | Node::Back { .. } | Node::Cluster => None,
    }
}
