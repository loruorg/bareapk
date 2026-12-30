//! The fast way for programs that only add up samples of a picture: finds their lists, keeps them from frame to frame, and
//! uses them.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;

use super::taps::{self, ChildValue, Taps};
use super::{ChildKind, Coords, Kind, PreparedChild, PreparedEffect, Program};
use crate::geom::Matrix;
use crate::raster::blit::Px;
use crate::raster::format;
use crate::raster::lanes::{Lanes, N, Quad};
use crate::shader::image::PreparedImage;
use crate::shader::{Filter, Prepared};

/// Lists for one program. Each pixel near a border can need its own.
const MOST_LISTS: usize = 256;
/// Programs whose lists are kept.
const MOST_KNOWN: usize = 12;

static KNOWN: Mutex<Vec<Arc<Known>>> = Mutex::new(Vec::new());

/// Frees the lists of all programs.
pub(crate) fn clear_caches() {
    KNOWN.lock().clear();
}

/// The lists of a program with its numbers. Threads read them without a lock.
#[derive(Debug)]
pub(super) struct Known {
    program: Arc<Program>,
    numbers: Vec<f32>,
    children: Vec<ChildValue>,
    lists: Box<[OnceLock<Taps>]>,
    /// The list that was right last time.
    last: AtomicUsize,
    /// Places without a list.
    failed: AtomicU32,
    search: Mutex<()>,
    /// The lists of single rows, when a child has another colour in each of them.
    rows: Option<Mutex<HashMap<i32, RowLists>>>,
}

/// The lists for the parts of one row.
#[derive(Debug, Default)]
struct RowLists {
    lists: Vec<Arc<Taps>>,
    /// The program has no list for some part.
    failed: bool,
}

impl Known {
    /// The lists that belong to a program with these numbers and children, those of an earlier frame if there are any.
    fn find(program: &Arc<Program>, bank: &[Lanes], children: Vec<ChildValue>) -> Arc<Known> {
        let same = |k: &Arc<Known>| {
            Arc::ptr_eq(&k.program, program)
                && k.children == children
                && k.numbers.iter().zip(bank).all(|(a, b)| *a == b.0[0])
        };
        let mut all = KNOWN.lock();
        if let Some(at) = all.iter().position(same) {
            all[..=at].rotate_right(1);
            return all[0].clone();
        }
        let in_rows = children.iter().any(|c| matches!(c, ChildValue::Rows(_)));
        let new = Arc::new(Known {
            program: program.clone(),
            numbers: bank.iter().map(|l| l.0[0]).collect(),
            children,
            lists: (0..if in_rows { 0 } else { MOST_LISTS }).map(|_| OnceLock::new()).collect(),
            last: AtomicUsize::new(0),
            failed: AtomicU32::new(0),
            search: Mutex::new(()),
            rows: in_rows.then(Mutex::default),
        });
        all.truncate(MOST_KNOWN - 1);
        all.insert(0, new.clone());
        new
    }

    fn found(&self, x: f32, y: f32) -> Option<&Taps> {
        let right = |l: &OnceLock<Taps>| l.get().is_some_and(|t| t.covers(x, y));
        let last = self.last.load(Relaxed);
        if right(&self.lists[last]) {
            return self.lists[last].get();
        }
        let at = self.lists.iter().take_while(|l| l.get().is_some()).position(right)?;
        self.last.store(at, Relaxed);
        self.lists[at].get()
    }

    /// The list for a pixel.
    fn get(&self, x: f32, y: f32, bank: &[Lanes]) -> Option<&Taps> {
        /// After this many the search costs more than it gives.
        const MOST_FAILED: u32 = 4;
        if let Some(taps) = self.found(x, y) {
            return Some(taps);
        }
        if self.failed.load(Relaxed) >= MOST_FAILED {
            return None;
        }
        let _one_search = self.search.lock();
        if let Some(taps) = self.found(x, y) {
            return Some(taps);
        }
        let free = self.lists.iter().find(|l| l.get().is_none());
        let made = free.and_then(|_| taps::find(&self.program.code, bank, [x, y], &self.children));
        let (Some(free), Some(taps)) = (free, made) else {
            self.failed.fetch_add(1, Relaxed);
            return None;
        };
        Some(free.get_or_init(|| taps))
    }
}

impl Known {
    /// The list for a pixel of a row. Pixels near both ends of the row can need another one.
    fn of_row(
        &self,
        rows: &Mutex<HashMap<i32, RowLists>>,
        (x, y): (i32, i32),
        bank: &[Lanes],
    ) -> Option<Arc<Taps>> {
        /// More rows than a screen has.
        const MOST: usize = 8192;
        /// Each pixel near an end would have a list of its own.
        const MOST_IN_ROW: usize = 4;
        let place = [x as f32 + 0.5, y as f32 + 0.5];
        if let Some(row) = rows.lock().get(&y) {
            let known = row.lists.iter().find(|t| t.covers(place[0], place[1]));
            if known.is_some() || row.failed || row.lists.len() >= MOST_IN_ROW {
                return known.cloned();
            }
        }
        // Without the lock, so that other threads can make their rows meanwhile.
        let made = taps::find(&self.program.code, bank, place, &self.children).map(Arc::new);
        let mut rows = rows.lock();
        if rows.len() >= MOST {
            rows.clear();
        }
        let row = rows.entry(y).or_default();
        row.failed |= made.is_none();
        row.lists.extend(made.clone());
        made
    }
}

/// What a program can find out about a child without a run.
fn value(child: &PreparedChild, kind: ChildKind) -> ChildValue {
    match child {
        PreparedChild::Shader(Prepared::Image(image)) if image.constant().is_none() => {
            image.moved().map_or(ChildValue::Other, |(dx, dy, filter)| ChildValue::Picture(dx, dy, filter))
        }
        PreparedChild::Shader(Prepared::Gradient(g)) if g.constant().is_none() && g.is_in_rows() => {
            ChildValue::Rows(Arc::new((**g).clone()))
        }
        PreparedChild::Shader(s) => s.constant().map_or(ChildValue::Other, ChildValue::Color),
        PreparedChild::Empty => ChildValue::Color([0.0; 4]),
        PreparedChild::Missing if kind == ChildKind::Shader => ChildValue::Color([0.0; 4]),
        _ => ChildValue::Other,
    }
}

/// The lists for a program, or None for one that looks at no picture.
pub(super) fn known(
    program: &Arc<Program>,
    bank: &[Lanes],
    children: &[PreparedChild],
) -> Option<Arc<Known>> {
    let values: Vec<_> =
        children.iter().zip(&program.children).map(|(c, (_, kind))| value(c, *kind)).collect();
    let has_picture = values.iter().any(|v| matches!(v, ChildValue::Picture(..)));
    has_picture.then(|| Known::find(program, bank, values))
}

impl PreparedEffect {
    /// Takes the picture out of a program that shows it without any change of its colours, at another place or in another
    /// size. None for a program that does more.
    pub(crate) fn take_picture(&mut self) -> Option<PreparedImage> {
        let is_picture = |c: &PreparedChild| matches!(c, PreparedChild::Shader(Prepared::Image(_)));
        if self.program.kind != Kind::Shader || !self.children.iter().any(is_picture) {
            return None;
        }
        let read = |c: &PreparedChild| {
            if is_picture(c) { ChildValue::Picture(0.0, 0.0, Filter::Linear) } else { ChildValue::Other }
        };
        let values: Vec<_> = self.children.iter().map(read).collect();
        let (child, [x, y]) = taps::moved(&self.program.code, &self.bank, &values)?;
        let way = Matrix([x[0], 0.0, x[1], 0.0, y[0], y[1], 0.0, 0.0, 1.0]);
        match std::mem::replace(&mut self.children[child as usize], PreparedChild::Empty) {
            PreparedChild::Shader(Prepared::Image(image)) => Some(image.after(&way.concat(&self.matrix))),
            // Only pictures have the value of one.
            _ => None,
        }
    }

    /// Whether the program can be a list of samples.
    pub(crate) fn is_samples(&self) -> bool {
        self.known.is_some()
    }

    /// The colours of a row of pixels as bytes. False when the program must run for them.
    pub(crate) fn bytes(&self, x: i32, y: i32, out: &mut [Px]) -> bool {
        const NEAR: f32 = 1e-3;
        let (dx, dy) = (self.matrix.0[2], self.matrix.0[5]);
        let whole = (dx - dx.round()).abs() < NEAR && (dy - dy.round()).abs() < NEAR;
        let Some(known) = self.known.as_ref().filter(|_| whole) else { return false };
        let (x, y) = (x + dx.round() as i32, y + dy.round() as i32);
        if let Some(rows) = &known.rows {
            let middle = x + (out.len() / 2) as i32;
            let Some(taps) = known.of_row(rows, (middle, y), &self.bank) else { return false };
            let Some(image) = self.picture(&taps) else { return false };
            let from = taps.before(x as f32 + 0.5, out.len());
            let (first, out) = out.split_at_mut(from);
            let start = x + from as i32;
            let inside = !out.is_empty() && taps.covers(start as f32 + 0.5, y as f32 + 0.5);
            let count = if inside { taps.length(start as f32 + 0.5, out.len()) } else { 0 };
            let (part, last) = out.split_at_mut(count);
            if !part.is_empty() && !taps.bytes(image, start, y, part) {
                return false;
            }
            self.run_row(x, y, first);
            self.run_row(start + count as i32, y, last);
            return true;
        }
        let mut from = 0;
        while from < out.len() {
            let x = x + from as i32;
            let Some((taps, image)) = self.samples(known, x, y) else { return false };
            let end = from + taps.length(x as f32 + 0.5, out.len() - from);
            if !taps.bytes(image, x, y, &mut out[from..end]) {
                return false;
            }
            from = end;
        }
        true
    }

    /// Runs the program for a row of pixels of its own space.
    fn run_row(&self, x: i32, y: i32, out: &mut [Px]) {
        for (i, out) in out.chunks_mut(N).enumerate() {
            let (mut at, mut colors) = (Coords::default(), Quad::default());
            at.pixels(x + (i * N) as i32, y);
            self.run(&[&at.x, &at.y], out.len(), &mut colors);
            let mut bytes = [[0; 4]; N];
            format::pack_8888(&colors, &mut bytes);
            out.copy_from_slice(&bytes[..out.len()]);
        }
    }

    /// The same for a block of colours.
    pub(super) fn add_samples(&self, p: &Coords, n: usize, out: &mut Quad) -> bool {
        const FEWEST: usize = 8;
        let Some(known) = self.known.as_ref().filter(|_| n >= FEWEST) else { return false };
        // The centres of the pixels must be those of the program's space.
        let Some((column, row)) = p.pixel() else { return false };
        if let Some(rows) = &known.rows {
            let taps = known.of_row(rows, (column + (n / 2) as i32, row), &self.bank);
            let last = (column + n as i32) as f32 - 0.5;
            let place = (column as f32 + 0.5, row as f32 + 0.5);
            let Some(taps) = taps.filter(|t| t.covers(place.0, place.1) && t.covers(last, place.1)) else {
                return false;
            };
            let Some(image) = self.picture(&taps) else { return false };
            taps.eval(image, column, row, 0..n, out);
            return true;
        }
        let mut from = 0;
        while from < n {
            let x = column + from as i32;
            let Some((taps, image)) = self.samples(known, x, row) else { return false };
            let part: Range<usize> = from..from + taps.length(x as f32 + 0.5, n - from);
            taps.eval(image, column, row, part.clone(), out);
            from = part.end;
        }
        true
    }

    /// The list for a pixel of the program's space, with its picture.
    fn samples<'a>(&'a self, known: &'a Known, x: i32, y: i32) -> Option<(&'a Taps, &'a PreparedImage)> {
        let taps = known.get(x as f32 + 0.5, y as f32 + 0.5, &self.bank)?;
        Some((taps, self.picture(taps)?))
    }

    /// The picture that a list reads.
    fn picture(&self, taps: &Taps) -> Option<&PreparedImage> {
        match &self.children[taps.child as usize] {
            PreparedChild::Shader(Prepared::Image(image)) => Some(image),
            _ => None,
        }
    }
}
