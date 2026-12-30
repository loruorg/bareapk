//! Programs that only add up samples of one picture, such as a blur that an app writes as a loop.
//!
//! Such a program does the same work for each pixel but for the pixels that it reads. So it runs once with numbers for its
//! uniforms and with a place that stays unknown. What comes out is a list of distances and weights, and a loop over rows
//! of the picture does the rest. Everything else gives no list, and then the program runs for each pixel.

use std::sync::Arc;

use super::vm::{BANK, Bin, Code, Insn, Slot, Un, binary_one, unary_one};
use crate::raster::lanes::{Lanes, N, Quad};
use crate::shader::gradient::PreparedGradient;
use crate::shader::{Coords, Filter};

mod pairs;
mod sum;

pub(super) use sum::forget_buffers;

/// Steps after which a program is not worth the attempt.
const MOST_STEPS: usize = 50_000;
/// Samples of one pixel.
const MOST_TERMS: usize = 1024;
/// Distance between two weights that count as the same.
const SAME: f32 = 1e-6;
/// A pixel that is nearer to the border of an answer is on it.
const EDGE: f32 = 1.0 / 512.0;

/// One coordinate: the place of the pixel plus a distance, but not beyond the limits.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    axis: usize,
    slope: f32,
    add: f32,
    low: f32,
    high: f32,
}

/// Where a sample is, for x and y.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Term {
    child: u16,
    channel: u8,
    at: [Place; 2],
    weight: f32,
}

/// What the unknown place makes of a register.
#[derive(Clone, Debug)]
enum Value {
    Number(f32),
    Place(Place),
    /// Samples with their weights, and a number.
    Sum(Vec<Term>, f32),
    Unknown,
}
use Value::{Number, Sum, Unknown};

/// What a child gives when the answer does not need a run.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ChildValue {
    /// The program can ask for a place in a picture. The numbers lead from there to the pixels of the bitmap.
    Picture(f32, f32, Filter),
    Color([f32; 4]),
    /// One colour for each row, such as a mask that lets a blur grow from top to bottom.
    Rows(Arc<PreparedGradient>),
    Other,
}

/// The part of the plane where all comparisons have the same result, from low to high for x and y.
type Area = [(f32, f32); 2];

const EVERYWHERE: (f32, f32) = (f32::NEG_INFINITY, f32::INFINITY);

struct Trace<'a> {
    bank: &'a [Lanes],
    regs: Vec<Value>,
    /// The place where comparisons are decided.
    point: [f32; 2],
    range: Area,
    /// Whether pictures can be read with a step that is not one pixel.
    any_step: bool,
}

fn scaled(v: Value, k: f32) -> Value {
    match v {
        Number(a) => Number(a * k),
        Value::Place(p) => {
            let (low, high) = if k < 0.0 { (p.high * k, p.low * k) } else { (p.low * k, p.high * k) };
            if k == 0.0 {
                Number(0.0)
            } else {
                Value::Place(Place { slope: p.slope * k, add: p.add * k, low, high, ..p })
            }
        }
        Sum(mut terms, add) => {
            terms.iter_mut().for_each(|t| t.weight *= k);
            Sum(terms, add * k)
        }
        Unknown => Unknown,
    }
}

fn added(a: Value, b: Value) -> Value {
    match (a, b) {
        (Number(a), Number(b)) => Number(a + b),
        (Number(k), Value::Place(p)) | (Value::Place(p), Number(k)) => {
            Value::Place(Place { add: p.add + k, low: p.low + k, high: p.high + k, ..p })
        }
        (Number(k), Sum(terms, add)) | (Sum(terms, add), Number(k)) => Sum(terms, add + k),
        (Sum(mut a, k), Sum(b, l)) if a.len() + b.len() <= MOST_TERMS => {
            a.extend(b);
            Sum(a, k + l)
        }
        _ => Unknown,
    }
}

impl Trace<'_> {
    fn read(&self, s: Slot) -> Value {
        if s & BANK != 0 {
            Number(self.bank[(s & !BANK) as usize].0[0])
        } else {
            self.regs[s as usize].clone()
        }
    }

    /// Reads a register that gets a new value next, which spares a copy of a long sum.
    fn read_last(&mut self, s: Slot, to: Slot) -> Value {
        if s == to { std::mem::replace(&mut self.regs[s as usize], Unknown) } else { self.read(s) }
    }

    fn unary(&self, op: Un, a: Value) -> Value {
        match (op, a) {
            (Un::Move, v) => v,
            (_, Number(v)) => Number(unary_one(op, v)),
            (Un::Neg, v) => scaled(v, -1.0),
            _ => Unknown,
        }
    }

    fn binary(&mut self, op: Bin, a: Value, b: Value) -> Value {
        if let (Number(a), Number(b)) = (&a, &b) {
            return Number(binary_one(op, *a, *b));
        }
        match (op, a, b) {
            (Bin::Add, a, b) => added(a, b),
            (Bin::Sub, a, b) => added(a, scaled(b, -1.0)),
            (Bin::Mul | Bin::And, v, Number(k)) | (Bin::Mul | Bin::And, Number(k), v) => scaled(v, k),
            (Bin::Div, v, Number(k)) if k != 0.0 => scaled(v, 1.0 / k),
            (Bin::Max, Value::Place(p), Number(k)) | (Bin::Max, Number(k), Value::Place(p)) => {
                Value::Place(Place { low: p.low.max(k), high: p.high.max(k), ..p })
            }
            (Bin::Min, Value::Place(p), Number(k)) | (Bin::Min, Number(k), Value::Place(p)) => {
                Value::Place(Place { low: p.low.min(k), high: p.high.min(k), ..p })
            }
            (Bin::Less | Bin::LessEqual, Value::Place(p), Number(k)) => self.compare(op, p, k, true),
            (Bin::Less | Bin::LessEqual, Number(k), Value::Place(p)) => self.compare(op, p, k, false),
            (Bin::Or, Number(k), v) | (Bin::Or, v, Number(k)) => match k {
                0.0 => v,
                _ => Number(1.0),
            },
            _ => Unknown,
        }
    }

    /// Whether a place is below or above a number. The answer is that for the point, and the range gets so small that it
    /// is right everywhere in it.
    fn compare(&mut self, op: Bin, p: Place, k: f32, place_first: bool) -> Value {
        if p.low > f32::NEG_INFINITY || p.high < f32::INFINITY || p.slope == 0.0 {
            return Unknown;
        }
        let (border, at) = ((k - p.add) / p.slope, self.point[p.axis]);
        if !border.is_finite() {
            return Unknown;
        }
        let range = &mut self.range[p.axis];
        if (at - border).abs() <= EDGE {
            // Only the pixel on the border has this answer.
            *range = (range.0.max(at - 0.5), range.1.min(at + 0.5));
        } else if at < border {
            range.1 = range.1.min(border - EDGE);
        } else {
            range.0 = range.0.max(border + EDGE);
        }
        let here = p.slope * at + p.add;
        let (a, b) = if place_first { (here, k) } else { (k, here) };
        Number(binary_one(op, a, b))
    }

    /// A channel of a child that has one colour for each row. The answer is right only for the row of the point.
    fn of_row(&mut self, child: &PreparedGradient, y: &Value, channel: usize) -> Value {
        let y = match y {
            Number(y) => *y,
            Value::Place(p) if p.axis == 1 => {
                let (at, range) = (self.point[1], &mut self.range[1]);
                *range = (range.0.max(at - 0.5), range.1.min(at + 0.5));
                (p.slope * at + p.add).max(p.low).min(p.high)
            }
            _ => return Unknown,
        };
        let mut color = Quad::default();
        child.eval(&Coords { x: Lanes([0.0; N]), y: Lanes([y; N]) }, 1, &mut color);
        Number(color.get(0)[channel])
    }

    fn write(&mut self, to: Slot, v: Value) {
        self.regs[to as usize] = v;
    }

    /// Runs the code. None when the way through it depends on the pixel.
    fn run(&mut self, code: &Code, children: &[ChildValue]) -> Option<()> {
        let mut counters = vec![0u32; code.counters];
        let mut at = 0;
        for _ in 0..MOST_STEPS {
            let Some(insn) = code.insns.get(at) else { return Some(()) };
            at += 1;
            match *insn {
                Insn::Un(op, to, a) => {
                    let v = self.unary(op, self.read(a));
                    self.write(to, v);
                }
                Insn::Bin(op, to, a, b) => {
                    let b = self.read(b);
                    let a = self.read_last(a, to);
                    let v = self.binary(op, a, b);
                    self.write(to, v);
                }
                Insn::MulAdd(to, a, b, c) => {
                    let (a, b) = (self.read(a), self.read(b));
                    let product = self.binary(Bin::Mul, a, b);
                    let v = added(self.read_last(c, to), product);
                    self.write(to, v);
                }
                Insn::Select(to, c, a, b) => {
                    let v = match self.read(c) {
                        Number(0.0) => self.read(b),
                        Number(_) => self.read(a),
                        _ => Unknown,
                    };
                    self.write(to, v);
                }
                Insn::Masked { to, from, mask } => match self.read(mask) {
                    Number(0.0) => {}
                    Number(_) => {
                        let v = self.read(from);
                        self.write(to, v);
                    }
                    _ => self.write(to, Unknown),
                },
                Insn::JumpIfNone(mask, to) => match self.read(mask) {
                    Number(0.0) => at = to as usize,
                    Number(_) => {}
                    _ => return None,
                },
                Insn::Jump(to) => at = to as usize,
                Insn::SetCounter(slot, count) => counters[slot as usize] = count,
                Insn::Native(_) => return None,
                Insn::Repeat(slot, to) => {
                    let c = &mut counters[slot as usize];
                    *c = c.saturating_sub(1);
                    if *c > 0 {
                        at = to as usize;
                    }
                }
                Insn::Child { index, args, to } => {
                    let place = [self.read(args), self.read(args + 1)];
                    for channel in 0..4u8 {
                        let v = match (children.get(index as usize)?, &place) {
                            (ChildValue::Color(c), _) => Number(c[channel as usize]),
                            (ChildValue::Rows(g), [_, y]) => self.of_row(g, y, channel as usize),
                            (ChildValue::Picture(..), [Value::Place(x), Value::Place(y)])
                                if (x.axis, y.axis) == (0, 1)
                                    && (self.any_step || (x.slope, y.slope) == (1.0, 1.0)) =>
                            {
                                let term = Term { child: index, channel, at: [*x, *y], weight: 1.0 };
                                Sum(vec![term], 0.0)
                            }
                            _ => Unknown,
                        };
                        self.write(to + u16::from(channel), v);
                    }
                }
            }
        }
        None
    }
}

/// A list of distances and weights, and where it is right.
#[derive(Debug)]
pub(super) struct Taps {
    /// The child that is the picture.
    pub child: u16,
    /// For each row of the picture: its distance from the row of the pixel, and the weights of its columns.
    rows: Vec<TapRow>,
    weights: Vec<f32>,
    /// The weights as whole numbers, when all colours stay in the range of bytes.
    whole: Vec<i16>,
    /// Added to each channel, as the program computes it.
    add: [f32; 4],
    /// The first and the last column and row that the program reads.
    limits: [(i32, i32); 2],
    range: Area,
}

#[derive(Debug)]
struct TapRow {
    y: i32,
    /// Distance of the first weight.
    x: i32,
    /// Its weights in the list.
    first: u32,
    count: u32,
}

impl<'a> Trace<'a> {
    /// Runs the code for the pixel at a point of the program's space.
    fn of(
        code: &Code,
        bank: &'a [Lanes],
        point: [f32; 2],
        children: &[ChildValue],
        any_step: bool,
    ) -> Option<Trace<'a>> {
        let mut regs = vec![Unknown; code.registers];
        for axis in 0..2 {
            let (low, high) = EVERYWHERE;
            *regs.get_mut(code.input as usize + axis)? =
                Value::Place(Place { axis, slope: 1.0, add: 0.0, low, high });
        }
        let mut trace = Trace { bank, regs, point, range: [EVERYWHERE; 2], any_step };
        trace.run(code, children)?;
        Some(trace)
    }
}

/// For a program that only shows one picture in another place or size: the picture, and the scale and the distance for x and y.
pub(super) fn moved(code: &Code, bank: &[Lanes], children: &[ChildValue]) -> Option<(u16, [[f32; 2]; 2])> {
    /// Such a program is short, and it has no loop.
    const MOST: usize = 48;
    if code.insns.len() > MOST || code.counters > 0 {
        return None;
    }
    let trace = Trace::of(code, bank, [0.5; 2], children, true)?;
    let channel = |(k, slot): (usize, &Slot)| match trace.read(*slot) {
        Sum(terms, 0.0) => match terms[..] {
            [t] if t.channel as usize == k && (t.weight - 1.0).abs() < SAME => Some(t),
            _ => None,
        },
        _ => None,
    };
    let terms = code.output.iter().enumerate().map(channel).collect::<Option<Vec<_>>>()?;
    let [first, others @ ..] = &terms[..] else { return None };
    let is_free = first.at.iter().all(|p| (p.low, p.high) == EVERYWHERE) && trace.range == [EVERYWHERE; 2];
    let is_one = others.len() == 3 && others.iter().all(|t| (t.child, t.at) == (first.child, first.at));
    (is_free && is_one).then(|| (first.child, first.at.map(|p| [p.slope, p.add])))
}

/// Finds the list for the pixel at a point of the program's space.
pub(super) fn find(code: &Code, bank: &[Lanes], point: [f32; 2], children: &[ChildValue]) -> Option<Taps> {
    let trace = Trace::of(code, bank, point, children, false)?;
    let mut range = trace.range;
    let mut channels = Vec::new();
    let mut add = [0.0; 4];
    for (k, slot) in code.output.iter().enumerate().take(4) {
        let Sum(terms, extra) = trace.read(*slot) else { return None };
        add[k] = extra;
        channels.push(terms);
    }
    let [red, others @ ..] = &channels[..] else { return None };
    let first = *red.first()?;
    // Each channel comes from the same samples with the same weights.
    let fits = |k: usize, t: &Term, u: &Term| {
        t.channel as usize == k && t.at == u.at && t.child == u.child && (t.weight - u.weight).abs() < SAME
    };
    let same = others.len() == 3
        && red.iter().all(|t| t.channel == 0 && t.child == first.child)
        && others
            .iter()
            .enumerate()
            .all(|(k, o)| o.len() == red.len() && o.iter().zip(red).all(|(t, u)| fits(k + 1, t, u)));
    if !same {
        return None;
    }
    let ChildValue::Picture(dx, dy, filter) = children.get(first.child as usize)?.clone() else {
        return None;
    };
    let away = [dx, dy];
    let mut terms = red.clone();
    // The limits are the same for all samples, but for their distances.
    let mut limits = [(i32::MIN, i32::MAX); 2];
    for axis in 0..2 {
        let p = first.at[axis];
        if terms.iter().any(|t| (t.at[axis].low, t.at[axis].high) != (p.low, p.high)) {
            return None;
        }
        if let Some(pixels) = limits_in_pixels(&p, away[axis]) {
            limits[axis] = pixels;
        } else {
            settle_limits(&mut terms, axis, point[axis], &mut range[axis]);
        }
        if limits[axis].0 > limits[axis].1 {
            return None;
        }
    }
    let mut taps = std::collections::BTreeMap::<(i32, i32), f32>::new();
    for t in &terms {
        // The centre of a pixel plus the distance, and from there back to the pixels around it.
        let split = |axis: usize| {
            let at = t.at[axis].add + away[axis];
            match filter {
                Filter::Nearest => [((at + 0.5).floor(), 1.0), (0.0, 0.0)],
                Filter::Linear => {
                    [(at.floor(), 1.0 - (at - at.floor())), (at.floor() + 1.0, at - at.floor())]
                }
            }
        };
        if !t.at.iter().all(|p| p.add.abs() < 1e6) {
            return None;
        }
        for (y, wy) in split(1) {
            for (x, wx) in split(0) {
                // Rounding must not make a sample of a neighbour.
                if wx * wy > 1e-4 {
                    *taps.entry((y as i32, x as i32)).or_default() += wx * wy * t.weight;
                }
            }
        }
    }
    let (mut rows, mut weights): (Vec<TapRow>, Vec<f32>) = Default::default();
    for ((y, x), w) in taps {
        match rows.last_mut() {
            Some(r) if r.y == y && (x - r.x) as u32 <= r.count + 8 => {
                r.count = (x - r.x) as u32 + 1;
                weights.resize((r.first + r.count) as usize - 1, 0.0);
            }
            _ => rows.push(TapRow { y, x, first: weights.len() as u32, count: 1 }),
        }
        weights.push(w);
    }
    rows.shrink_to_fit();
    weights.shrink_to_fit();
    let whole = in_whole_steps(&weights);
    Some(Taps { child: first.child, rows, weights, whole, add, limits, range })
}

/// The first and the last pixel that a place can be in. None when the program does not read the centre of a pixel at its
/// limits.
fn limits_in_pixels(p: &Place, away: f32) -> Option<(i32, i32)> {
    let border = |v: f32| {
        let at = v + away - 0.5;
        ((at - at.round()).abs() < 1e-3 && at.abs() < 1e6).then_some(at.round() as i32)
    };
    let low = if p.low > f32::NEG_INFINITY { border(p.low)? } else { i32::MIN };
    let high = if p.high < f32::INFINITY { border(p.high)? } else { i32::MAX };
    Some((low, high))
}

/// Takes limits between two pixels out of the samples. The list is right only where no sample reaches them, or else only for
/// the pixel at the point, whose samples get their real places.
fn settle_limits(terms: &mut [Term], axis: usize, point: f32, range: &mut (f32, f32)) {
    let Some(Place { low, high, .. }) = terms.first().map(|t| t.at[axis]) else { return };
    let adds = || terms.iter().map(|t| t.at[axis].add);
    let first = low - adds().fold(f32::INFINITY, f32::min);
    let last = high - adds().fold(f32::NEG_INFINITY, f32::max);
    let is_free = first < point && point < last;
    let area = if is_free { (first, last) } else { (point - 0.5, point + 0.5) };
    *range = (range.0.max(area.0), range.1.min(area.1));
    for t in terms {
        let p = &mut t.at[axis];
        if !is_free {
            p.add = (point + p.add).max(low).min(high) - point;
        }
        (p.low, p.high) = EVERYWHERE;
    }
}

/// The weights in steps of 1/32768. Empty when a colour could leave the range of bytes.
fn in_whole_steps(weights: &[f32]) -> Vec<i16> {
    const ONE: f64 = 32768.0;
    let sum: f64 = weights.iter().map(|w| f64::from(*w)).sum();
    if weights.iter().any(|w| *w < 0.0) || sum.is_nan() || sum > 1.001 {
        return Vec::new();
    }
    // What one weight loses by rounding goes to the next one, so the sum stays right.
    let mut before = 0.0;
    let step = |w: &f32| {
        let from = f64::round(before * ONE);
        before += f64::from(*w);
        (f64::round(before * ONE) - from) as i16
    };
    weights.iter().map(step).collect()
}
