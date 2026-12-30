//! Programs that only add up samples of one picture, such as a blur that an app writes as a loop.
//!
//! Such a program does the same work for each pixel but for the pixels that it reads. So it runs once with numbers for its
//! uniforms and with a place that stays unknown. What comes out is a list of distances and weights, and a loop over rows
//! of the picture does the rest. Everything else gives no list, and then the program runs for each pixel.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use parking_lot::Mutex;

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
pub(super) enum ChildValue {
    /// The program can ask for a place in a picture.
    Picture,
    Color([f32; 4]),
    Other,
}

/// The part of the plane where all comparisons have the same result, from low to high for x and y.
type Range = [(f32, f32); 2];

struct Trace<'a> {
    bank: &'a [Lanes],
    regs: Vec<Value>,
    /// The place where comparisons are decided.
    point: [f32; 2],
    range: Range,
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
            (Bin::Less | Bin::LessEqual, Value::Place(p), Number(k)) => self.compare(p, k, true),
            (Bin::Less | Bin::LessEqual, Number(k), Value::Place(p)) => self.compare(p, k, false),
            (Bin::Or, Number(k), v) | (Bin::Or, v, Number(k)) => match k {
                0.0 => v,
                _ => Number(1.0),
            },
            _ => Unknown,
        }
    }

    /// Whether a place is below or above a number. The answer is that for the point, and the range gets so small that it
    /// is right everywhere in it.
    fn compare(&mut self, p: Place, k: f32, below: bool) -> Value {
        if p.low > f32::NEG_INFINITY || p.high < f32::INFINITY || p.slope == 0.0 {
            return Unknown;
        }
        let (border, at) = ((k - p.add) / p.slope, self.point[p.axis]);
        if border == at || !border.is_finite() {
            return Unknown;
        }
        let range = &mut self.range[p.axis];
        if at < border {
            range.1 = range.1.min(border);
        } else {
            range.0 = range.0.max(border);
        }
        let is_below = (at < border) == (p.slope > 0.0);
        Number(if is_below == below { 1.0 } else { 0.0 })
    }

    fn write(&mut self, to: Slot, v: Value) {
        self.regs[to as usize] = v;
    }

    /// Runs the code. None when the way through it depends on the pixel.
    fn run(&mut self, code: &Code, child: &dyn Fn(u16) -> ChildValue) -> Option<()> {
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
                        let v = match (child(index), &place) {
                            (ChildValue::Color(c), _) => Number(c[channel as usize]),
                            (ChildValue::Picture, [Value::Place(x), Value::Place(y)])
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
    /// Added to each channel, as the program computes it.
    add: [f32; 4],
    /// The first and the last column and row that the program reads.
    limits: [(i32, i32); 2],
    range: Range,
}

#[derive(Debug)]
struct TapRow {
    y: i32,
    /// Distance of the first weight.
    x: i32,
    weights: Vec<f32>,
}

/// Finds the list for the pixel at a point of the program's space. `moved` gives the way of a picture and its filter.
pub(super) fn find(
    code: &Code,
    bank: &[Lanes],
    point: [f32; 2],
    child: &dyn Fn(u16) -> ChildValue,
    moved: &dyn Fn(u16) -> Option<(f32, f32, Filter)>,
) -> Option<Taps> {
    let mut regs = vec![Unknown; code.registers];
    for axis in 0..2 {
        *regs.get_mut(code.input as usize + axis)? =
            Value::Place(Place { axis, slope: 1.0, add: 0.0, low: f32::NEG_INFINITY, high: f32::INFINITY });
    }
    let whole = (f32::NEG_INFINITY, f32::INFINITY);
    let mut trace = Trace { bank, regs, point, range: [whole; 2] };
    trace.run(code, child)?;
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
    let (dx, dy, filter) = moved(first.child)?;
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
    let mut rows: Vec<TapRow> = Vec::new();
    for ((y, x), w) in taps {
        match rows.last_mut() {
            Some(r) if r.y == y && (x - r.x) as usize <= r.weights.len() + 8 => {
                r.weights.resize((x - r.x) as usize, 0.0);
                r.weights.push(w);
            }
            _ => rows.push(TapRow { y, x, weights: vec![w] }),
        }
    }
    Some(Taps { child: first.child, rows, add, limits, range: trace.range })
}

type Sums = [f32; N * 4];

impl Taps {
    /// Whether the list is right for the pixels from `x` on, in the space of the program.
    pub fn covers(&self, x: f32, y: f32, n: usize) -> bool {
        let [rx, ry] = self.range;
        rx.0 < x && x + ((n - 1) as f32) < rx.1 && ry.0 < y && y < ry.1
    }

    /// The pixels of the picture for a row of the list, for the pixel at `x`, `y` and those after it.
    fn pixels<'a>(
        &self,
        image: &'a PreparedImage,
        row: &TapRow,
        (x, y): (i32, i32),
        buffer: &'a mut Vec<Px>,
    ) -> Option<&'a [Px]> {
        let count = N + row.weights.len();
        if buffer.len() < count {
            buffer.resize(count, [0; 4]);
        }
        let y = (y + row.y).clamp(self.limits[1].0, self.limits[1].1);
        image.pixels(x + row.x, y, self.limits[0], &mut buffer[..count])
    }

    /// The colours of `N` pixels from a pixel on.
    pub fn eval(&self, image: &PreparedImage, x: i32, y: i32, out: &mut Quad) {
        let mut sums: Sums = [0.0; N * 4];
        BUFFERS.with_borrow_mut(|[one, two]| {
            if self.rows.iter().any(|r| r.weights.len() > 1) {
                for row in &self.rows {
                    if let Some(pixels) = self.pixels(image, row, (x, y), one) {
                        add_columns(&mut sums, pixels, &row.weights);
                    }
                }
                return;
            }
            // One pixel of each row. The upper and the lower half of a blur have the same weights, so both ends go
            // together.
            let (mut first, mut last) = (0, self.rows.len());
            while first < last {
                last -= 1;
                let (a, b) = (&self.rows[first], &self.rows[last]);
                let above = self.pixels(image, a, (x, y), one).unwrap_or(&NONE);
                if first < last {
                    let below = self.pixels(image, b, (x, y), two).unwrap_or(&NONE);
                    add_both(&mut sums, (above, a.weights[0]), (below, b.weights[0]));
                } else {
                    add_row(&mut sums, above, a.weights[0]);
                }
                first += 1;
            }
        });
        spread(&sums, &self.add, out);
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

/// Lists for one program.
const MOST_LISTS: usize = 16;

/// The lists that were found for a program: one for its middle and some for its borders. Threads read them without a lock.
#[derive(Debug, Default)]
pub(super) struct Known {
    lists: [OnceLock<Taps>; MOST_LISTS],
    /// Places without a list.
    failed: AtomicU32,
    search: Mutex<()>,
}

impl Known {
    fn found(&self, x: f32, y: f32, n: usize) -> Option<&Taps> {
        self.lists.iter().map_while(OnceLock::get).find(|t| t.covers(x, y, n))
    }

    /// The list for a row of pixels. `make` looks for a new one at a point.
    pub fn get(
        &self,
        (x, y): (f32, f32),
        n: usize,
        make: impl FnOnce([f32; 2]) -> Option<Taps>,
    ) -> Option<&Taps> {
        /// After this many the search costs more than it gives.
        const MOST_FAILED: u32 = 4;
        if let Some(taps) = self.found(x, y, n) {
            return Some(taps);
        }
        let middle = x + (n / 2) as f32;
        let gave_up =
            || self.failed.load(Relaxed) >= MOST_FAILED || self.lists[MOST_LISTS - 1].get().is_some();
        // Pixels on both sides of a border have no list in common.
        if gave_up() || self.found(middle, y, 1).is_some() {
            return None;
        }
        let _one_search = self.search.lock();
        if gave_up() || self.found(middle, y, 1).is_some() {
            return self.found(x, y, n);
        }
        let Some(taps) = make([middle, y]) else {
            self.failed.fetch_add(1, Relaxed);
            return None;
        };
        let free = self.lists.iter().find(|l| l.get().is_none())?;
        Some(free.get_or_init(|| taps)).filter(|t| t.covers(x, y, n))
    }
}
