//! What is certain about numbers at a point of the code: the conditions of the branches that led there, and the counters of
//! loops. It answers whether an index lies in an array.

use std::cell::Cell;
use std::collections::HashMap;

use bareapk_vm::compiled::layout;
use cranelift_codegen::dominator_tree::DominatorTree;
use cranelift_codegen::flowgraph::{BlockPredecessor, ControlFlowGraph};
use cranelift_codegen::ir::condcodes::{CondCode, IntCC};
use cranelift_codegen::ir::{Block, BlockArg, Function, InstructionData, Opcode, Value, ValueDef, types::*};

use super::Scoped;
use super::memory::{flags_of, region_of};
use crate::translate::region;

/// Conclusions behind each other in a proof. Longer ones are rare.
const DEEPEST: u32 = 6;
/// Steps for one question, so that a method with many conditions does not take long.
const STEPS: u32 = 300;
/// No array has as many elements, so a small step from an index of one does not overflow.
const MANY: i64 = 1 << 30;

/// A block parameter that a loop counts up or down.
#[derive(Clone, Copy)]
struct Counter {
    start: Value,
    /// The smallest and the largest step.
    steps: (i64, i64),
    /// A step up starts below some other number, and a step down above one. So neither overflows if it is one.
    has_top: bool,
    has_bottom: bool,
    /// The number that all steps up start below, if there is one.
    top: Option<Value>,
}

pub struct Facts {
    /// Conditions with an answer. A number that is not zero counts as true.
    answers: Scoped<Value, bool>,
    /// Comparisons that hold, by their left side.
    orders: Scoped<Value, Vec<(IntCC, Value)>>,
    counters: HashMap<Value, Counter>,
    /// Steps that are left for the current question.
    steps: Cell<u32>,
}

pub type Mark = (usize, usize);

fn definition(f: &Function, v: Value) -> Option<InstructionData> {
    match f.dfg.value_def(f.dfg.resolve_aliases(v)) {
        ValueDef::Result(i, 0) => Some(f.dfg.insts[i]),
        _ => None,
    }
}

/// The value of a constant with its sign.
pub fn constant(f: &Function, v: Value) -> Option<i64> {
    match definition(f, v)? {
        InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => {
            let n = i64::from(imm);
            Some(if f.dfg.value_type(v) == I32 { n as i32 as i64 } else { n })
        }
        _ => None,
    }
}

/// Splits a sum into a value and a constant.
pub fn sum_with_constant(f: &Function, v: Value) -> Option<(Value, i64)> {
    let InstructionData::Binary { opcode, args: [a, b] } = definition(f, v)? else { return None };
    match opcode {
        Opcode::Iadd => constant(f, b).map(|c| (a, c)).or_else(|| Some((b, constant(f, a)?))),
        Opcode::Isub => Some((a, constant(f, b)?.checked_neg()?)),
        _ => None,
    }
}

/// Splits a number into others with a constant, the outermost sum first. Each holds as long as nothing overflows.
fn sums(f: &Function, v: Value) -> impl Iterator<Item = (Value, i64)> + '_ {
    let next = |(v, total): &(Value, i64)| {
        let (x, c) = sum_with_constant(f, *v)?;
        Some((f.dfg.resolve_aliases(x), total.checked_add(c)?))
    };
    std::iter::successors(next(&(v, 0)), next)
}

/// How far a number is from another one, if both are the same but for a constant.
pub fn distance(f: &Function, from: Value, to: Value) -> Option<i64> {
    let from = f.dfg.resolve_aliases(from);
    if f.dfg.resolve_aliases(to) == from { Some(0) } else { sums(f, to).find(|(x, _)| *x == from).map(|(_, c)| c) }
}

/// The number `x - n` for which a value stands, or the smallest one of all if `x - n` does not exist: `x` and `-n`.
fn lowered(f: &Function, v: Value) -> Option<(Value, i64)> {
    let least = i64::from(i32::MIN);
    let InstructionData::Ternary { opcode: Opcode::Select, args: [test, lower, other] } = definition(f, v)? else {
        return None;
    };
    let (x, c) = sum_with_constant(f, lower)?;
    let InstructionData::IntCompare { cond: IntCC::SignedGreaterThanOrEqual, args: [a, b], .. } = definition(f, test)? else {
        return None;
    };
    let is_same = f.dfg.resolve_aliases(a) == f.dfg.resolve_aliases(x);
    (is_same && c < 0 && constant(f, other)? == least && constant(f, b)? == least - c).then_some((x, c))
}

impl Facts {
    pub fn new(f: &Function, cfg: &ControlFlowGraph, tree: &DominatorTree) -> Facts {
        let mut counters = HashMap::new();
        for b in tree.cfg_rpo() {
            let is_back = |from: Block| tree.block_dominates(*b, from);
            if cfg.pred_iter(*b).any(|p| is_back(p.block)) {
                for (n, param) in f.dfg.block_params(*b).iter().enumerate() {
                    if let Some(c) = counter(f, cfg, tree, *b, n, *param) {
                        counters.insert(*param, c);
                    }
                }
            }
        }
        Facts { answers: Scoped::new(), orders: Scoped::new(), counters, steps: Cell::new(0) }
    }

    pub fn mark(&self) -> Mark {
        (self.answers.mark(), self.orders.mark())
    }

    pub fn forget(&mut self, mark: Mark) {
        self.answers.forget(mark.0);
        self.orders.forget(mark.1);
    }

    /// Notes the answer of a condition.
    pub fn learn(&mut self, f: &Function, v: Value, is: bool) {
        let v = f.dfg.resolve_aliases(v);
        self.answers.set(v, is);
        match definition(f, v) {
            Some(InstructionData::IntCompare { cond, args: [a, b], .. }) => {
                let [a, b] = [a, b].map(|v| f.dfg.resolve_aliases(v));
                let cond = if is { cond } else { cond.complement() };
                self.order(a, cond, b);
                self.order(b, cond.swap_args(), a);
                if constant(f, b) == Some(0) && matches!(cond, IntCC::Equal | IntCC::NotEqual) {
                    self.answers.set(a, cond == IntCC::NotEqual);
                }
            }
            Some(InstructionData::Binary { opcode: Opcode::Band, args }) if is && f.dfg.value_type(v) == I8 => {
                args.iter().for_each(|a| self.learn(f, *a, true));
            }
            Some(InstructionData::Unary { opcode: Opcode::Uextend, arg }) => self.learn(f, arg, is),
            _ => {}
        }
    }

    fn order(&mut self, a: Value, cond: IntCC, b: Value) {
        let mut all = self.orders.get(&a).cloned().unwrap_or_default();
        all.push((cond, b));
        self.orders.set(a, all);
    }

    /// The answer of a condition, if it is certain.
    pub fn decide(&self, f: &Function, v: Value) -> Option<bool> {
        self.steps.set(STEPS);
        let v = f.dfg.resolve_aliases(v);
        if let Some(known) = self.answers.get(&v) {
            return Some(*known);
        }
        if let Some(c) = constant(f, v) {
            return Some(c != 0);
        }
        match definition(f, v)? {
            InstructionData::IntCompare { cond, args: [a, b], .. } => {
                let [a, b] = [a, b].map(|v| f.dfg.resolve_aliases(v));
                self.holds(f, a, cond, b)
            }
            InstructionData::Unary { opcode: Opcode::Uextend, arg } => self.decide(f, arg),
            _ => None,
        }
    }

    fn holds(&self, f: &Function, a: Value, cond: IntCC, b: Value) -> Option<bool> {
        use IntCC::*;
        if constant(f, b) == Some(0)
            && matches!(cond, Equal | NotEqual)
            && let Some(is) = self.answers.get(&a)
        {
            return Some(*is == (cond == NotEqual));
        }
        for (known, c) in self.orders.get(&a).into_iter().flatten().filter(|(_, c)| *c == b) {
            debug_assert_eq!(*c, b);
            if *known == cond {
                return Some(true);
            }
            if *known == cond.complement() {
                return Some(false);
            }
        }
        let below = |a, b, k| self.is_below(f, a, b, k, 0);
        match cond {
            SignedLessThan if below(a, b, 1) => Some(true),
            SignedLessThan if below(b, a, 0) => Some(false),
            SignedGreaterThanOrEqual if below(b, a, 0) => Some(true),
            SignedGreaterThanOrEqual if below(a, b, 1) => Some(false),
            SignedGreaterThan if below(b, a, 1) => Some(true),
            SignedGreaterThan if below(a, b, 0) => Some(false),
            SignedLessThanOrEqual if below(a, b, 0) => Some(true),
            SignedLessThanOrEqual if below(b, a, 1) => Some(false),
            UnsignedLessThan if self.least(f, a, 0) >= Some(0) && below(a, b, 1) => Some(true),
            _ => None,
        }
    }

    /// Counts a step, and tells if the proof has taken too many.
    fn is_over(&self, depth: u32) -> bool {
        let left = self.steps.get().saturating_sub(1);
        self.steps.set(left);
        depth > DEEPEST || left == 0
    }

    /// True if `a + k <= b` for certain, as numbers without limits.
    fn is_below(&self, f: &Function, a: Value, b: Value, k: i64, depth: u32) -> bool {
        let [a, b] = [a, b].map(|v| f.dfg.resolve_aliases(v));
        if a == b {
            return k <= 0;
        }
        if self.is_over(depth) {
            return false;
        }
        let deeper = depth + 1;
        if let Some(c) = constant(f, a)
            && let Some(sum) = c.checked_add(k)
        {
            return self.least(f, b, deeper).is_some_and(|least| sum <= least);
        }
        // The smaller one of two is below what one of them is below.
        if let Some((x, y)) = smaller_of(f, a)
            && (self.is_below(f, x, b, k, deeper) || self.is_below(f, y, b, k, deeper))
        {
            return true;
        }
        for (cond, c) in self.orders.get(&a).into_iter().flatten() {
            // Something is below it, so it is not the smallest number.
            if *cond == IntCC::SignedLessThan
                && let Some((x, moved)) = lowered(f, *c)
                && self.is_below(f, x, b, k - 1 + moved, deeper)
            {
                return true;
            }
            let less = match cond {
                IntCC::SignedLessThan => 1,
                IntCC::SignedLessThanOrEqual | IntCC::Equal => 0,
                // Below a number that is not negative.
                IntCC::UnsignedLessThan if self.least(f, *c, deeper) >= Some(0) => 1,
                _ => continue,
            };
            if self.is_below(f, *c, b, k - less, deeper) {
                return true;
            }
        }
        for (x, c) in sums(f, a) {
            // The sum did not overflow, so it is the sum of the numbers.
            let is_exact = if c < 0 {
                self.least(f, x, deeper).is_some_and(|l| l >= i64::from(i32::MIN) - c)
            } else {
                c < MANY && self.is_small(f, x, deeper)
            };
            if is_exact && self.is_below(f, x, b, k + c, deeper) {
                return true;
            }
        }
        if let Some((y, c)) = sum_with_constant(f, b)
            && c <= 0
            && self.least(f, y, deeper).is_some_and(|l| l >= i64::from(i32::MIN) - c)
            && self.is_below(f, a, y, k - c, deeper)
        {
            return true;
        }
        if let Some(c) = self.counters.get(&a)
            && c.steps.1 <= 0
            && (c.steps.0 >= -1 && c.has_bottom || c.steps.0 == 0)
        {
            return self.is_below(f, c.start, b, k, deeper);
        }
        false
    }

    /// True for numbers that are smaller than the length of an array can be.
    fn is_small(&self, f: &Function, v: Value, depth: u32) -> bool {
        let v = f.dfg.resolve_aliases(v);
        if is_length(f, v) || constant(f, v).is_some_and(|c| c < MANY) {
            return true;
        }
        if self.is_over(depth) {
            return false;
        }
        if lowered(f, v).is_some_and(|(x, _)| self.is_small(f, x, depth + 1)) {
            return true;
        }
        if let Some((x, c)) = sum_with_constant(f, v)
            && c <= 0
            && self.least(f, x, depth + 1).is_some_and(|l| l >= i64::from(i32::MIN) - c)
            && self.is_small(f, x, depth + 1)
        {
            return true;
        }
        if let Some((x, y)) = smaller_of(f, v)
            && (self.is_small(f, x, depth + 1) || self.is_small(f, y, depth + 1))
        {
            return true;
        }
        self.orders.get(&v).into_iter().flatten().any(|(cond, c)| {
            matches!(cond, IntCC::SignedLessThan | IntCC::SignedLessThanOrEqual | IntCC::UnsignedLessThan | IntCC::Equal)
                && self.is_small(f, *c, depth + 1)
        })
    }

    /// A number that a value is not below for certain.
    fn least(&self, f: &Function, v: Value, depth: u32) -> Option<i64> {
        let v = f.dfg.resolve_aliases(v);
        if let Some(c) = constant(f, v) {
            return Some(c);
        }
        if self.is_over(depth) {
            return None;
        }
        let deeper = depth + 1;
        let mut best: Option<i64> = match definition(f, v) {
            _ if is_length(f, v) => Some(0),
            Some(InstructionData::Load { opcode: Opcode::Uload8 | Opcode::Uload16, .. }) => Some(0),
            Some(InstructionData::Unary { opcode: Opcode::Uextend, .. }) => Some(0),
            Some(InstructionData::Binary { opcode, args: [a, b] }) => match opcode {
                // One operand without a sign is enough.
                Opcode::Band => {
                    let one = |v| self.least(f, v, deeper).filter(|l| *l >= 0).map(|_| 0);
                    one(b).or_else(|| one(a))
                }
                Opcode::Ushr if constant(f, b).is_some_and(|c| c & 31 != 0) => Some(0),
                Opcode::Iadd | Opcode::Isub => sums(f, v).find_map(|(x, c)| {
                    let least = self.least(f, x, deeper)?.checked_add(c)?;
                    let fits = if c < 0 { least >= i64::from(i32::MIN) } else { self.is_small(f, x, deeper) };
                    (fits && c < MANY).then_some(least)
                }),
                _ => None,
            },
            _ => None,
        };
        let mut more = |n: Option<i64>| best = best.max(n);
        if let Some((x, y)) = smaller_of(f, v) {
            more(self.least(f, x, deeper).zip(self.least(f, y, deeper)).map(|(a, b)| a.min(b)));
        }
        for (cond, c) in self.orders.get(&v).into_iter().flatten() {
            match cond {
                IntCC::SignedGreaterThan => more(self.least(f, *c, deeper).and_then(|l| l.checked_add(1))),
                IntCC::SignedGreaterThanOrEqual | IntCC::Equal => more(self.least(f, *c, deeper)),
                IntCC::UnsignedLessThan if self.least(f, *c, deeper) >= Some(0) => more(Some(0)),
                _ => {}
            }
        }
        if let Some(c) = self.counters.get(&v)
            && c.steps.0 >= 0
            && (c.steps.1 <= 1 && c.has_top
                || c.steps.1 == 0
                || c.steps.1 < MANY && c.top.is_some_and(|top| self.is_small(f, top, deeper)))
        {
            more(self.least(f, c.start, deeper));
        }
        best
    }
}

/// The two numbers of which a value is the smaller one.
fn smaller_of(f: &Function, v: Value) -> Option<(Value, Value)> {
    let InstructionData::Ternary { opcode: Opcode::Select, args: [test, x, y] } = definition(f, v)? else { return None };
    let InstructionData::IntCompare { cond: IntCC::SignedLessThan, args: [a, b], .. } = definition(f, test)? else {
        return None;
    };
    let [a, b, x, y] = [a, b, x, y].map(|v| f.dfg.resolve_aliases(v));
    (a == x && b == y).then_some((x, y))
}

/// The length of an array.
fn is_length(f: &Function, v: Value) -> bool {
    let ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(v)) else { return false };
    let InstructionData::Load { opcode: Opcode::Load, offset, .. } = f.dfg.insts[i] else { return false };
    i32::from(offset) == layout::ARRAY_LENGTH as i32
        && flags_of(f, i).is_some_and(|flags| region_of(f, flags) == Some(region::LENGTH))
}

/// What a way into a block gives to one of its parameters.
fn given(f: &Function, from: &BlockPredecessor, to: Block, n: usize) -> Option<Value> {
    let calls = f.dfg.insts[from.inst].branch_destination(&f.dfg.jump_tables, &f.dfg.exception_tables);
    let mut found = None;
    for call in calls.iter().filter(|c| c.block(&f.dfg.value_lists) == to) {
        let BlockArg::Value(v) = call.args(&f.dfg.value_lists).nth(n)? else { return None };
        let v = f.dfg.resolve_aliases(v);
        if found.is_some_and(|other| other != v) {
            return None;
        }
        found = Some(v);
    }
    found
}

fn counter(
    f: &Function,
    cfg: &ControlFlowGraph,
    tree: &DominatorTree,
    head: Block,
    n: usize,
    param: Value,
) -> Option<Counter> {
    if f.dfg.value_type(param) != I32 {
        return None;
    }
    let mut start = None;
    let mut c = Counter { start: param, steps: (0, 0), has_top: true, has_bottom: true, top: None };
    let mut is_first = true;
    for way in cfg.pred_iter(head) {
        let v = given(f, &way, head, n)?;
        if !tree.block_dominates(head, way.block) {
            if start.is_some_and(|s| s != v) {
                return None;
            }
            start = Some(v);
            continue;
        }
        if v == param {
            continue;
        }
        let step = distance(f, param, v)?;
        c.steps = (c.steps.0.min(step), c.steps.1.max(step));
        let (top, bottom) = limits(f, cfg, tree, head, way.block, param);
        c.has_top &= top.is_some();
        c.has_bottom &= bottom;
        c.top = if is_first { top } else { c.top.filter(|t| Some(*t) == top) };
        is_first = false;
    }
    c.start = start?;
    Some(c)
}

/// What the counter of a loop is below on all ways to an end, and whether it is above something there.
fn limits(
    f: &Function,
    cfg: &ControlFlowGraph,
    tree: &DominatorTree,
    head: Block,
    end: Block,
    param: Value,
) -> (Option<Value>, bool) {
    let (mut top, mut bottom) = (None, false);
    let mut at = end;
    while at != head {
        let mut ways = cfg.pred_iter(at);
        if let (Some(way), None) = (ways.next(), ways.next())
            && let InstructionData::Brif { arg, blocks, .. } = f.dfg.insts[way.inst]
            && let [yes, no] = blocks.map(|c| c.block(&f.dfg.value_lists))
            && yes != no
            && let Some(InstructionData::IntCompare { cond, args: [a, b], .. }) = definition(f, arg)
        {
            let [a, b] = [a, b].map(|v| f.dfg.resolve_aliases(v));
            let cond = if yes == at { cond } else { cond.complement() };
            // As if the counter were on the left side.
            let (cond, other) = if a == param { (cond, b) } else { (cond.swap_args(), a) };
            if a == param || b == param {
                if cond == IntCC::SignedLessThan || cond == IntCC::UnsignedLessThan && is_length(f, other) {
                    top = Some(other);
                }
                bottom |= cond == IntCC::SignedGreaterThan
                    || cond == IntCC::SignedGreaterThanOrEqual
                        && constant(f, other).is_some_and(|c| c > i32::MIN.into());
            }
        }
        let Some(up) = tree.idom(at) else { return (None, false) };
        at = up;
    }
    (top, bottom)
}
