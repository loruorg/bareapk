//! Nine-patch pictures: which parts of a picture grow when it is drawn larger.

use crate::geom::Rect;
use crate::path::Region;

/// Bytes before the first position.
const HEADER: usize = 32;
/// The mark of data that the platform has changed to its form in memory.
const IN_MEMORY: u8 = 1;
/// Stands for a part whose pixels are all transparent.
const TRANSPARENT: u32 = 0;

/// The data of a nine-patch picture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NinePatch {
    /// Where parts end, from the left. Fixed and growing parts take turns, a fixed one first. The picture begins with a
    /// growing part when the first number is 0.
    pub columns: Vec<i32>,
    /// The same from the top.
    pub rows: Vec<i32>,
    /// One for each part, row by row: 0 for a transparent part, 1 for a part with several colors.
    pub colors: Vec<u32>,
    /// Left, top, right and bottom.
    pub padding: [i32; 4],
}

#[derive(Clone, Copy)]
enum Order {
    File,
    Memory,
}

impl NinePatch {
    /// Reads the chunk `npTc` of a PNG file.
    pub fn from_file(bytes: &[u8]) -> Option<NinePatch> {
        let patch = NinePatch::parse(bytes, Order::File)?;
        (bytes.len() == patch.size()).then_some(patch)
    }

    /// Reads the bytes that [`to_memory`](Self::to_memory) wrote, which is what `Bitmap.getNinePatchChunk` gives.
    pub fn from_memory(bytes: &[u8]) -> Option<NinePatch> {
        NinePatch::parse(bytes, Order::Memory)
    }

    fn parse(bytes: &[u8], order: Order) -> Option<NinePatch> {
        let word = |at: usize| {
            let b = bytes.get(at..at + 4)?.try_into().ok()?;
            Some(match order {
                Order::File => u32::from_be_bytes(b),
                Order::Memory => u32::from_le_bytes(b),
            })
        };
        let [_, x, y, c] = *bytes.first_chunk::<HEADER>()?.first_chunk::<4>()?;
        let [x, y, c] = [x, y, c].map(usize::from);
        let numbers = |from: usize, count: usize| {
            (0..count).map(|i| word(HEADER + (from + i) * 4)).collect::<Option<Vec<u32>>>()
        };
        let signed = |v: Vec<u32>| v.into_iter().map(|v| v as i32).collect();
        let [left, right, top, bottom] = [word(12)?, word(16)?, word(20)?, word(24)?].map(|v| v as i32);
        Some(NinePatch {
            columns: signed(numbers(0, x)?),
            rows: signed(numbers(x, y)?),
            colors: numbers(x + y, c)?,
            padding: [left, top, right, bottom],
        })
    }

    fn size(&self) -> usize {
        HEADER + (self.columns.len() + self.rows.len() + self.colors.len()) * 4
    }

    pub fn to_memory(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size());
        let [x, y, c] = [self.columns.len(), self.rows.len(), self.colors.len()];
        out.extend([IN_MEMORY, x as u8, y as u8, c as u8]);
        let [left, top, right, bottom] = self.padding;
        let after = |count: usize| (HEADER + count * 4) as i32;
        for v in [HEADER as i32, after(x), left, right, top, bottom, after(x + y)] {
            out.extend(v.to_le_bytes());
        }
        out.extend(self.columns.iter().chain(&self.rows).flat_map(|v| v.to_le_bytes()));
        out.extend(self.colors.iter().flat_map(|v| v.to_le_bytes()));
        out
    }

    /// The data for the picture after it was scaled to a new size.
    pub fn scale(&mut self, x: f32, y: f32, width: i32, height: i32) {
        let near_one = |v: f32| (v - 1.0).abs() <= 1.0 / 4096.0;
        let [left, top, right, bottom] = &mut self.padding;
        if !near_one(x) {
            [left, right].into_iter().for_each(|v| *v = grown(*v, x));
            scale_ends(&mut self.columns, x, width - 1);
        }
        if !near_one(y) {
            [top, bottom].into_iter().for_each(|v| *v = grown(*v, y));
            scale_ends(&mut self.rows, y, height - 1);
        }
    }

    /// Where columns lie in a picture of this width and on the canvas.
    pub fn place_columns(&self, width: i32, from: f32, to: f32) -> Vec<(f32, f32)> {
        place(&self.columns, width, from, to)
    }

    /// Where rows lie in a picture of this height and on the canvas.
    pub fn place_rows(&self, height: i32, from: f32, to: f32) -> Vec<(f32, f32)> {
        place(&self.rows, height, from, to)
    }

    /// The parts without a color for a picture of this size that is drawn at `to`.
    pub fn transparent_region(&self, width: i32, height: i32, to: &Rect) -> Region {
        let columns = self.place_columns(width, to.left, to.right);
        let rows = self.place_rows(height, to.top, to.bottom);
        let mut parts = Vec::new();
        for y in rows.windows(2).filter(|y| y[1].0 > y[0].0) {
            for x in columns.windows(2).filter(|x| x[1].0 > x[0].0) {
                parts.push(Rect::new(x[0].1, y[0].1, x[1].1, y[1].1).round());
            }
        }
        if parts.len() != self.colors.len() {
            return Region::default();
        }
        let clear = parts.iter().zip(&self.colors).filter(|(_, color)| **color == TRANSPARENT);
        clear.fold(Region::default(), |all, (r, _)| all.op_rect(*r, crate::path::RegionOp::Union))
    }
}

fn grown(v: i32, scale: f32) -> i32 {
    (v as f32 * scale + 0.5) as i32
}

/// Scales ends of parts. Every part keeps at least one pixel.
fn scale_ends(ends: &mut [i32], scale: f32, most: i32) {
    for i in 0..ends.len() {
        ends[i] = grown(ends[i], scale);
        if i > 0 && ends[i] == ends[i - 1] {
            ends[i] += 1;
        }
    }
    if ends.last().is_some_and(|last| *last > most) {
        let mut highest = most;
        for i in (0..ends.len()).rev() {
            ends[i] = highest;
            if i == 0 || ends[i] > ends[i - 1] {
                break;
            }
            highest = ends[i] - 1;
        }
    }
}

/// Fixed parts keep their size, and the growing ones share the rest. Without enough room only the fixed ones are left,
/// smaller than they are.
fn place(ends: &[i32], size: i32, from: f32, to: f32) -> Vec<(f32, f32)> {
    let mut ends = ends;
    if let Some((last, rest)) = ends.split_last()
        && *last == size
    {
        ends = rest;
    }
    let grows_first = ends.first() == Some(&0);
    if grows_first {
        ends = &ends[1..];
    }
    let mut points = vec![0];
    points.extend(ends.iter().map(|v| (*v).clamp(0, size)));
    points.push(size);
    let growing = |i: usize| (i % 2 == 0) == grows_first;
    let lengths: Vec<i32> = points.windows(2).map(|p| (p[1] - p[0]).max(0)).collect();
    let total = |wanted: bool| -> i32 {
        lengths.iter().enumerate().filter(|(i, _)| growing(*i) == wanted).map(|(_, l)| l).sum()
    };
    let (fixed, grown) = (total(false) as f32, total(true) as f32);
    let room = to - from;
    let enough = fixed <= room;
    let scale = if enough { (room - fixed) / grown } else { room / fixed };
    let mut at = from;
    let mut out = vec![(0.0, from)];
    for (i, length) in lengths.iter().enumerate() {
        let length = *length as f32;
        at += match (enough, growing(i)) {
            (true, true) if grown > 0.0 => length * scale,
            (true, false) => length,
            (false, false) => length * scale,
            _ => 0.0,
        };
        out.push((points[i + 1] as f32, at));
    }
    if let Some(last) = out.last_mut() {
        last.1 = to;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::IRect;

    fn patch() -> NinePatch {
        NinePatch {
            columns: vec![3, 7],
            rows: vec![0, 5],
            colors: vec![1, 1, 0, 1, 1, 1],
            padding: [1, 2, 3, 4],
        }
    }

    #[test]
    fn memory_and_back() {
        let bytes = patch().to_memory();
        assert_eq!(bytes.len(), 32 + 10 * 4);
        assert_eq!(&bytes[..4], [1, 2, 2, 6]);
        assert_eq!(NinePatch::from_memory(&bytes), Some(patch()));
        assert_eq!(NinePatch::from_memory(&bytes[..60]), None);
        // The order of the bytes is another one in files.
        let mut file = bytes;
        file[4..].as_chunks_mut::<4>().0.iter_mut().for_each(|w| w.reverse());
        assert_eq!(NinePatch::from_file(&file), Some(patch()));
        assert_eq!(NinePatch::from_file(&[0; 31]), None);
    }

    #[test]
    fn parts_grow_in_turns() {
        let p = patch();
        assert_eq!(p.place_columns(10, 0.0, 30.0), [(0.0, 0.0), (3.0, 3.0), (7.0, 27.0), (10.0, 30.0)]);
        // Too narrow for the six fixed pixels.
        assert_eq!(p.place_columns(10, 0.0, 3.0), [(0.0, 0.0), (3.0, 1.5), (7.0, 1.5), (10.0, 3.0)]);
        assert_eq!(p.place_rows(8, 10.0, 30.0), [(0.0, 10.0), (5.0, 27.0), (8.0, 30.0)]);
        let clear = p.transparent_region(10, 8, &Rect::new(0.0, 0.0, 30.0, 20.0));
        assert_eq!(clear.bounds(), IRect::new(27, 0, 30, 17));
    }

    #[test]
    fn scaled_parts_keep_a_pixel() {
        let mut p = NinePatch { columns: vec![1, 2, 9, 10], rows: vec![4, 5], ..patch() };
        p.scale(0.25, 1.0, 3, 8);
        assert_eq!((p.columns, p.rows, p.padding), (vec![-1, 0, 1, 2], vec![4, 5], [0, 2, 1, 4]));
    }
}
