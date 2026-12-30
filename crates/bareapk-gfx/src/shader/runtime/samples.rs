//! The fast way for programs that only add up samples of a picture: finds their lists, keeps them from frame to frame, and
//! uses them.

use std::ops::Range;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;

use super::taps::{self, ChildValue, Taps};
use super::{ChildKind, Coords, PreparedChild, PreparedEffect, Program};
use crate::raster::lanes::{Lanes, Quad};
use crate::shader::Prepared;
use crate::shader::image::is_row;

/// Lists for one program. Each pixel near a border can need its own.
const MOST_LISTS: usize = 256;
/// Programs whose lists are kept.
const MOST_KNOWN: usize = 6;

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
        let new = Arc::new(Known {
            program: program.clone(),
            numbers: bank.iter().map(|l| l.0[0]).collect(),
            children,
            lists: (0..MOST_LISTS).map(|_| OnceLock::new()).collect(),
            last: AtomicUsize::new(0),
            failed: AtomicU32::new(0),
            search: Mutex::new(()),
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

/// What a program can find out about a child without a run.
fn value(child: &PreparedChild, kind: ChildKind) -> ChildValue {
    match child {
        PreparedChild::Shader(Prepared::Image(image)) if image.constant().is_none() => {
            image.moved().map_or(ChildValue::Other, |(dx, dy, filter)| ChildValue::Picture(dx, dy, filter))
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
    /// False when the program must run for these pixels.
    pub(super) fn add_samples(&self, p: &Coords, n: usize, out: &mut Quad) -> bool {
        const FEWEST: usize = 8;
        let Some(known) = self.known.as_ref().filter(|_| n >= FEWEST && is_row(&p.x, &p.y)) else {
            return false;
        };
        let (x, y) = (p.x.0[0], p.y.0[0]);
        // The centres of the pixels must be those of the program's space.
        let (column, row) = ((x - 0.5).round(), (y - 0.5).round());
        if (x - 0.5 - column).abs() > 1e-3 || (y - 0.5 - row).abs() > 1e-3 {
            return false;
        }
        let mut from = 0;
        while from < n {
            let x = x + from as f32;
            let Some(taps) = known.get(x, y, &self.bank) else { return false };
            let PreparedChild::Shader(Prepared::Image(image)) = &self.children[taps.child as usize] else {
                return false;
            };
            let part: Range<usize> = from..from + taps.length(x, n - from);
            taps.eval(image, column as i32, row as i32, part.clone(), out);
            from = part.end;
        }
        true
    }
}
