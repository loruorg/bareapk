//! Programs that only add up samples of one picture, such as a blur that an app writes as a loop.
//!
//! Such a program does the same work for each pixel but for the pixels that it reads. So it runs once with numbers for its
//! uniforms and with a place that stays unknown. What comes out is a list of distances and weights, and a loop over rows
//! of the picture does the rest. Everything else gives no list, and then the program runs for each pixel.

use std::ops::Range;

use super::vm::{BANK, Bin, Code, Insn, Slot, Un, binary_one, unary_one};
use crate::raster::blit::Px;
use crate::raster::lanes::{Lanes, N, Quad};
use crate::raster::simd::kernels;
use crate::shader::Filter;
use crate::shader::image::PreparedImage;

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
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ChildValue {
    /// The program can ask for a place in a picture. The numbers lead from there to the pixels of the bitmap.
    Picture(f32, f32, Filter),
    Color([f32; 4]),
    Other,
}

/// The part of the plane where all comparisons have the same result, from low to high for x and y.
type Area = [(f32, f32); 2];

struct Trace<'a> {
    bank: &'a [Lanes],
    regs: Vec<Value>,
    /// The place where comparisons are decided.
    point: [f32; 2],
    range: Area,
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
                            (ChildValue::Picture(..), [Value::Place(x), Value::Place(y)])
                                if (x.axis, y.axis, x.slope, y.slope) == (0, 1, 1.0, 1.0) =>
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
    first: usize,
    count: usize,
}

/// Finds the list for the pixel at a point of the program's space.
pub(super) fn find(code: &Code, bank: &[Lanes], point: [f32; 2], children: &[ChildValue]) -> Option<Taps> {
    let mut regs = vec![Unknown; code.registers];
    for axis in 0..2 {
        *regs.get_mut(code.input as usize + axis)? =
            Value::Place(Place { axis, slope: 1.0, add: 0.0, low: f32::NEG_INFINITY, high: f32::INFINITY });
    }
    let whole = (f32::NEG_INFINITY, f32::INFINITY);
    let mut trace = Trace { bank, regs, point, range: [whole; 2] };
    trace.run(code, children)?;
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
    let ChildValue::Picture(dx, dy, filter) = *children.get(first.child as usize)? else { return None };
    let away = [dx, dy];
    // The limits are the same for all samples, but for their distances.
    let mut limits = [(i32::MIN, i32::MAX); 2];
    for axis in 0..2 {
        let p = first.at[axis];
        if red.iter().any(|t| (t.at[axis].low, t.at[axis].high) != (p.low, p.high)) {
            return None;
        }
        // At its limits the program reads the centre of a pixel.
        let border = |v: f32| {
            let at = v + away[axis] - 0.5;
            ((at - at.round()).abs() < 1e-3 && at.abs() < 1e6).then_some(at.round() as i32)
        };
        if p.low > f32::NEG_INFINITY {
            limits[axis].0 = border(p.low)?;
        }
        if p.high < f32::INFINITY {
            limits[axis].1 = border(p.high)?;
        }
        if limits[axis].0 > limits[axis].1 {
            return None;
        }
    }
    let mut taps = std::collections::BTreeMap::<(i32, i32), f32>::new();
    for t in red {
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
            Some(r) if r.y == y && (x - r.x) as usize <= r.count + 8 => {
                r.count = (x - r.x) as usize + 1;
                weights.resize(r.first + r.count - 1, 0.0);
            }
            _ => rows.push(TapRow { y, x, first: weights.len(), count: 1 }),
        }
        weights.push(w);
    }
    (rows.shrink_to_fit(), weights.shrink_to_fit());
    Some(Taps { child: first.child, rows, weights, add, limits, range: trace.range })
}

type Sums = [f32; N * 4];

impl Taps {
    /// Whether the list is right for a pixel, in the space of the program.
    pub fn covers(&self, x: f32, y: f32) -> bool {
        let [rx, ry] = self.range;
        rx.0 < x && x < rx.1 && ry.0 < y && y < ry.1
    }

    /// For how many pixels from `x` on, at least one and at most `n`, the list is right.
    pub fn length(&self, x: f32, n: usize) -> usize {
        // A range without an end gives the largest number.
        ((self.range[0].1 - x).ceil() as usize).clamp(1, n.max(1))
    }

    fn weights(&self, row: &TapRow) -> &[f32] {
        &self.weights[row.first..row.first + row.count]
    }

    /// The pixels of the picture for a row of the list, for `n` pixels from `x`, `y` on.
    fn pixels<'a>(
        &self,
        image: &'a PreparedImage,
        row: &TapRow,
        (x, y, n): (i32, i32, usize),
        buffer: &'a mut Vec<Px>,
    ) -> Option<&'a [Px]> {
        let count = n + row.count;
        if buffer.len() < count {
            buffer.resize(count, [0; 4]);
        }
        let y = (y + row.y).clamp(self.limits[1].0, self.limits[1].1);
        image.pixels(x + row.x, y, self.limits[0], &mut buffer[..count])
    }

    /// The colours for a part of a block that starts at the pixel `x`, `y`.
    pub fn eval(&self, image: &PreparedImage, x: i32, y: i32, part: Range<usize>, out: &mut Quad) {
        /// Fewer pixels are faster one by one.
        const FEWEST: usize = 12;
        let x = x + part.start as i32;
        BUFFERS.with_borrow_mut(|buffers| {
            if part.len() < FEWEST && self.rows.iter().any(|r| r.count > 1) {
                self.single(image, (x, y), part, buffers, out);
                return;
            }
            let mut sums: Sums = [0.0; N * 4];
            self.block(image, (x, y, N), buffers, &mut sums);
            if part.start == 0 {
                spread(&sums, &self.add, out);
                return;
            }
            let mut q = Quad::default();
            spread(&sums, &self.add, &mut q);
            for i in part.clone() {
                out.set(i, q.get(i - part.start));
            }
        });
    }

    /// Adds up `N` pixels at once.
    fn block(
        &self,
        image: &PreparedImage,
        at: (i32, i32, usize),
        [one, two]: &mut [Vec<Px>; 2],
        sums: &mut Sums,
    ) {
        if self.rows.iter().any(|r| r.count > 1) {
            for row in &self.rows {
                if let Some(pixels) = self.pixels(image, row, at, one) {
                    add_columns(sums, pixels, self.weights(row));
                }
            }
            return;
        }
        // One pixel of each row. The upper and the lower half of a blur have the same weights, so both ends go together.
        let (mut first, mut last) = (0, self.rows.len());
        while first < last {
            last -= 1;
            let (a, b) = (&self.rows[first], &self.rows[last]);
            let above = self.pixels(image, a, at, one).unwrap_or(&NONE);
            if first < last {
                let below = self.pixels(image, b, at, two).unwrap_or(&NONE);
                add_both(sums, (above, self.weights[a.first]), (below, self.weights[b.first]));
            } else {
                add_row(sums, above, self.weights[a.first]);
            }
            first += 1;
        }
    }

    /// Adds up pixel after pixel.
    fn single(
        &self,
        image: &PreparedImage,
        (x, y): (i32, i32),
        part: Range<usize>,
        [one, _]: &mut [Vec<Px>; 2],
        out: &mut Quad,
    ) {
        let mut sums = [[0.0f32; 4]; N];
        for row in &self.rows {
            let Some(pixels) = self.pixels(image, row, (x, y, part.len()), one) else { continue };
            for (i, s) in sums[..part.len()].iter_mut().enumerate() {
                weighed(s, &pixels[i..], self.weights(row));
            }
        }
        for (i, s) in part.zip(&sums) {
            out.set(i, std::array::from_fn(|c| s[c] * (1.0 / 255.0) + self.add[c]));
        }
    }
}

const NONE: [Px; N + 1] = [[0; 4]; N + 1];

thread_local! {
    static BUFFERS: std::cell::RefCell<[Vec<Px>; 2]> = const { std::cell::RefCell::new([Vec::new(), Vec::new()]) };
}

/// Frees the buffers of the calling thread.
pub(super) fn forget_buffers() {
    BUFFERS.take();
}

/// Adds the columns of a row, those from both ends together.
fn add_columns(sums: &mut Sums, pixels: &[Px], weights: &[f32]) {
    let (mut first, mut last) = (0, weights.len());
    while first < last {
        last -= 1;
        if first < last {
            add_both(sums, (&pixels[first..], weights[first]), (&pixels[last..], weights[last]));
        } else {
            add_row(sums, &pixels[first..], weights[first]);
        }
        first += 1;
    }
}

/// Adds two rows, with one multiplication when they have the same weight.
fn add_both(sums: &mut Sums, (a, v): (&[Px], f32), (b, w): (&[Px], f32)) {
    if (v - w).abs() < SAME {
        add_pair(sums, a, b, (v + w) * 0.5);
    } else {
        add_row(sums, a, v);
        add_row(sums, b, w);
    }
}

kernels! {
    /// One pixel from the pixels of a row.
    fn weighed(sum: &mut [f32; 4], pixels: &[Px], weights: &[f32]) {
        // Four sums at a time, so that no addition waits for the one before.
        let mut sums = [[0.0f32; 4]; 4];
        let (pixels, weights) = (&pixels[..weights.len()], weights);
        let (p4, p1) = pixels.as_chunks::<4>();
        let (w4, w1) = weights.as_chunks::<4>();
        for (p, w) in p4.iter().zip(w4) {
            for k in 0..4 {
                for c in 0..4 {
                    sums[k][c] += p[k][c] as f32 * w[k];
                }
            }
        }
        for (p, w) in p1.iter().zip(w1) {
            for c in 0..4 {
                sums[0][c] += p[c] as f32 * w;
            }
        }
        for c in 0..4 {
            sum[c] += sums[0][c] + sums[1][c] + sums[2][c] + sums[3][c];
        }
    }

    fn add_row(sums: &mut Sums, row: &[Px], weight: f32) {
        let row = row[..N].as_flattened();
        for i in 0..N * 4 {
            sums[i] += row[i] as f32 * weight;
        }
    }

    fn add_pair(sums: &mut Sums, a: &[Px], b: &[Px], weight: f32) {
        let (a, b) = (a[..N].as_flattened(), b[..N].as_flattened());
        for i in 0..N * 4 {
            sums[i] += (a[i] as u16 + b[i] as u16) as f32 * weight;
        }
    }

    /// One array for each channel, from bytes to numbers up to one.
    fn spread(sums: &Sums, add: &[f32; 4], out: &mut Quad) {
        let k = 1.0 / 255.0;
        for i in 0..N {
            out.r.0[i] = sums[i * 4] * k + add[0];
            out.g.0[i] = sums[i * 4 + 1] * k + add[1];
            out.b.0[i] = sums[i * 4 + 2] * k + add[2];
            out.a.0[i] = sums[i * 4 + 3] * k + add[3];
        }
    }
}
