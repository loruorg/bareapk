//! Draws a scene. The target is divided into bands of rows, and each band is drawn from the first step to the
//! last by one thread. So its pixels stay in the cache of a core, and threads never wait for each other.

use std::cell::RefCell;

use super::brush::{Brush, Row, Scratch, mix_row};
use super::coverage::{Accumulator, Cov};
use super::format::PixelFormat;
use super::lanes::{N, Quad};
use super::pool::Pool;
use super::scene::{Geom, Item, Mask, PlacedMask, Scene};
use super::{blit, format};
use crate::geom::{IRect, Rect};

/// Rows of one band.
pub const BAND: i32 = 32;

/// Less work than this is done faster by one thread alone. Each further thread needs as much.
const ALONE: u64 = 48 * 1024;

/// Memory with pixels that a scene is drawn on.
pub(crate) struct Target<'a> {
    pub bytes: &'a mut [u8],
    pub stride: usize,
    /// The pixels in the coordinates of the scene.
    pub bounds: IRect,
    pub format: PixelFormat,
}

/// Draws the parts of a scene that lie in `damage`, which must not overlap.
pub(crate) fn render(scene: &Scene, target: Target<'_>, damage: &[IRect], pool: &Pool, band: i32) {
    let area = damage.iter().fold(IRect::EMPTY, |a, r| a.union(&r.intersect(&target.bounds)));
    if area.is_empty() || scene.items.is_empty() {
        return;
    }
    let stride = target.stride;
    let first = (area.top - target.bounds.top) as usize;
    let rows = area.height() as usize;
    let bytes = &mut target.bytes[first * stride..];
    let draw = |bytes: &mut [u8], top: i32| {
        let bottom = (top + band).min(area.bottom);
        WORKER.with_borrow_mut(|w| {
            for r in damage {
                let part = r.intersect(&IRect::new(target.bounds.left, top, target.bounds.right, bottom));
                if !part.is_empty() {
                    let mut layer = Layer {
                        bytes: Memory::Borrowed(bytes),
                        stride,
                        bounds: IRect::new(target.bounds.left, top, target.bounds.right, bottom),
                        format: target.format,
                        used: Vec::new(),
                    };
                    w.band(scene, part, &mut layer);
                }
            }
        });
    };
    let helpers = usize::try_from(scene.work() / ALONE).unwrap_or(usize::MAX);
    if pool.width() == 1 || rows <= band as usize || helpers == 0 {
        for (i, part) in
            bytes.chunks_mut(stride * band as usize).take(rows.div_ceil(band as usize)).enumerate()
        {
            draw(part, area.top + i as i32 * band);
        }
        return;
    }
    let bands: Vec<parking_lot::Mutex<&mut [u8]>> = bytes
        .chunks_mut(stride * band as usize)
        .take(rows.div_ceil(band as usize))
        .map(parking_lot::Mutex::new)
        .collect();
    pool.run_with(helpers, bands.len(), &|i| draw(&mut bands[i].lock(), area.top + i as i32 * band));
}

thread_local! {
    static WORKER: RefCell<Worker> = RefCell::default();
}

/// Frees the buffers of the calling thread.
pub(crate) fn forget_buffers() {
    WORKER.with_borrow_mut(|w| *w = Worker::default());
}

enum Memory<'a> {
    Borrowed(&'a mut [u8]),
    Owned(Vec<u8>),
}

/// Pixels of a band: a part of the target or of a layer above it.
struct Layer<'a> {
    bytes: Memory<'a>,
    stride: usize,
    bounds: IRect,
    format: PixelFormat,
    /// For layers: the columns of each row that were painted.
    used: Vec<(i32, i32)>,
}

impl Layer<'_> {
    #[inline]
    fn row(&mut self, x: i32, y: i32) -> Row<'_> {
        let at = (y - self.bounds.top) as usize * self.stride
            + (x - self.bounds.left) as usize * self.format.bytes();
        let bytes = match &mut self.bytes {
            Memory::Borrowed(b) => &mut b[at..],
            Memory::Owned(b) => &mut b[at..],
        };
        Row { bytes, format: self.format }
    }

    #[inline]
    fn touch(&mut self, x: i32, y: i32, len: usize) {
        if let Some(u) = self.used.get_mut((y - self.bounds.top) as usize) {
            *u = (u.0.min(x), u.1.max(x + len as i32));
        }
    }
}

/// Buffers that a thread keeps between bands.
#[derive(Default)]
struct Worker {
    shape: Accumulator,
    clips: ClipCache,
    scratch: Scratch,
    spare: Vec<Vec<u8>>,
    mask: Vec<u8>,
}

impl Worker {
    fn band(&mut self, scene: &Scene, area: IRect, base: &mut Layer<'_>) {
        self.clips.reset(area);
        let mut layers: Vec<Layer<'_>> = Vec::new();
        let mut aside: Vec<(IRect, Vec<u8>)> = Vec::new();
        let hides = first_visible(scene, area);
        if let (Some(_), Memory::Borrowed(bytes)) = (hides, &mut base.bytes)
            && area.width() == base.bounds.width()
        {
            // All pixels change, so all pages are needed.
            let row = |y: i32| ((y - base.bounds.top) as usize * base.stride).min(bytes.len());
            let rows = row(area.top)..row(area.bottom);
            bareapk_mem::populate_new(&mut bytes[rows]);
        }
        let mut i = hides.unwrap_or(0);
        while let Some(item) = scene.items.get(i) {
            i += 1;
            match item {
                Item::Draw { bounds, clip, geom, brush } => {
                    let r = bounds.intersect(&area);
                    if !r.is_empty() {
                        let to = layers.last_mut().unwrap_or(base);
                        self.draw(scene, r, *clip, geom, brush, to);
                    }
                }
                Item::Push { bounds, end } => {
                    let r = bounds.intersect(&area);
                    if r.is_empty() {
                        i = *end as usize + 1;
                        continue;
                    }
                    let format = scene.layer_format();
                    let stride = r.width() as usize * format.bytes();
                    let mut bytes = self.spare.pop().unwrap_or_default();
                    bytes.clear();
                    bytes.resize(stride * r.height() as usize, 0);
                    layers.push(Layer {
                        bytes: Memory::Owned(bytes),
                        stride,
                        bounds: r,
                        format,
                        used: vec![(i32::MAX, i32::MIN); r.height() as usize],
                    });
                }
                Item::Aside(bounds) => {
                    let r = bounds.intersect(&area);
                    let r = if r.is_empty() { IRect::EMPTY } else { r };
                    aside.push((r, take(layers.last_mut().unwrap_or(base), r)));
                }
                Item::Back => {
                    if let Some((r, mut pixels)) = aside.pop() {
                        put_below(layers.last_mut().unwrap_or(base), r, &mut pixels);
                    }
                }
                Item::Pop { bounds, clip, brush } => {
                    let Some(mut layer) = layers.pop() else { continue };
                    let to = layers.last_mut().unwrap_or(base);
                    let r = bounds.intersect(&area);
                    if !r.is_empty() {
                        self.pop(scene, r, *clip, brush, &mut layer, to);
                    }
                    if let Memory::Owned(b) = layer.bytes {
                        self.spare.push(b);
                    }
                }
            }
        }
    }

    fn draw(&mut self, scene: &Scene, r: IRect, clip: u32, geom: &Geom, brush: &Brush, to: &mut Layer<'_>) {
        let clip = self.clips.get(scene, clip, r);
        let scratch = &mut self.scratch;
        let mask = &mut self.mask;
        let mut paint = |x: i32, y: i32, len: usize, cov: Cov<'_>| {
            clipped(clip, mask, x, y, len, cov, |x, len, cov| {
                to.touch(x, y, len);
                brush.paint(to.row(x, y), x, y, len, cov, scratch);
            });
        };
        match geom {
            Geom::All => {
                for y in r.top..r.bottom {
                    paint(r.left, y, r.width() as usize, Cov::Full);
                }
            }
            Geom::Rect(f) => rect(f, r, &mut paint),
            Geom::Shape(s) => {
                self.shape.run(s, r.top, r.bottom, |y, x, len, cov| {
                    // The rows of the shape can be wider than the damaged part.
                    let (a, b) = (x.max(r.left), (x + len as i32).min(r.right));
                    if a < b {
                        let cov = match cov {
                            Cov::Mask(m) => Cov::Mask(&m[(a - x) as usize..(b - x) as usize]),
                            c => c,
                        };
                        paint(a, y, (b - a) as usize, cov);
                    }
                });
            }
            Geom::Masks(list) => {
                for m in list {
                    letter(m, r, &mut paint);
                }
            }
            Geom::Stretched { mask, to, hole } => {
                for r in around(r, hole) {
                    stretched(mask, to, r, &mut paint);
                }
            }
            Geom::Mesh(m) => {
                m.spans(r, |x, y, n, q: &mut Quad| {
                    clipped(clip, mask, x, y, n, Cov::Full, |a, len, cov| {
                        let from = (a - x) as usize;
                        if from > 0 {
                            for ch in [&mut q.r, &mut q.g, &mut q.b, &mut q.a] {
                                ch.0.copy_within(from..from + len, 0);
                            }
                        }
                        to.touch(a, y, len);
                        brush.paint_colors(to.row(a, y), len, q, cov);
                    });
                });
            }
        }
    }

    fn pop(
        &mut self,
        scene: &Scene,
        r: IRect,
        clip: u32,
        brush: &Brush,
        layer: &mut Layer<'_>,
        to: &mut Layer<'_>,
    ) {
        let clip = self.clips.get(scene, clip, r);
        let alpha =
            brush.row_alpha().filter(|_| layer.format == to.format && to.format == PixelFormat::Rgba8888);
        for y in r.top..r.bottom {
            let (mut left, mut right) = (r.left, r.right);
            if brush.keeps_dst() {
                let used = layer.used[(y - layer.bounds.top) as usize];
                left = left.max(used.0);
                right = right.min(used.1);
            }
            if left >= right {
                continue;
            }
            clipped(clip, &mut self.mask, left, y, (right - left) as usize, Cov::Full, |x, len, cov| {
                to.touch(x, y, len);
                let src = layer.row(x, y);
                if let Some(k) = alpha {
                    let src = src.bytes[..len * 4].as_chunks_mut::<4>().0;
                    if k < 255 {
                        blit::scale_row(src, k);
                    }
                    mix_row(to.row(x, y).bytes[..len * 4].as_chunks_mut::<4>().0, src, false, cov);
                    return;
                }
                let (from, size) = (src.format, src.format.bytes());
                for (i, part) in src.bytes[..len * size].chunks(N * size).enumerate() {
                    let n = part.len() / size;
                    let mut q = Quad::default();
                    format::load(from, part, n, &mut q);
                    let cov = match cov {
                        Cov::Mask(m) => Cov::Mask(&m[i * N..i * N + n]),
                        c => c,
                    };
                    brush.paint_colors(to.row(x + (i * N) as i32, y), n, &mut q, cov);
                }
            });
        }
    }
}

/// The pixels of a rectangle, which are transparent afterwards.
fn take(from: &mut Layer<'_>, r: IRect) -> Vec<u8> {
    let size = r.width() as usize * from.format.bytes();
    let mut out = Vec::with_capacity(size * r.height() as usize);
    for y in r.top..r.bottom {
        let row = &mut from.row(r.left, y).bytes[..size];
        out.extend_from_slice(row);
        row.fill(0);
    }
    out
}

/// Paints the pixels of a rectangle below those that are there. Afterwards `pixels` has no meaning.
fn put_below(to: &mut Layer<'_>, r: IRect, pixels: &mut [u8]) {
    let bytes = to.format.bytes();
    let width = r.width() as usize;
    if width == 0 {
        return;
    }
    for (y, saved) in (r.top..r.bottom).zip(pixels.chunks_exact_mut(width * bytes)) {
        to.touch(r.left, y, width);
        let row = to.row(r.left, y);
        if row.format == PixelFormat::Rgba8888 {
            let own = &mut row.bytes[..width * bytes];
            blit::over_row(saved.as_chunks_mut().0, own.as_chunks().0);
            own.copy_from_slice(saved);
            continue;
        }
        for (own, saved) in row.bytes[..width * bytes].chunks_mut(N * bytes).zip(saved.chunks(N * bytes)) {
            let n = own.len() / bytes;
            let (mut above, mut below) = (Quad::default(), Quad::default());
            format::load(row.format, own, n, &mut above);
            format::load(row.format, saved, n, &mut below);
            super::blend::blend(super::BlendMode::SrcOver, &mut above, &below, n);
            format::store(row.format, own, n, &above);
        }
    }
}

/// The last step that hides the whole area, if there is one. Those before it need not run.
fn first_visible(scene: &Scene, area: IRect) -> Option<usize> {
    let mut depth = 0;
    let mut first = None;
    for (i, item) in scene.items.iter().enumerate() {
        match item {
            Item::Push { .. } | Item::Aside(_) => depth += 1,
            Item::Pop { .. } | Item::Back => depth -= 1,
            Item::Draw { bounds, clip: 0, geom, brush } if depth == 0 => {
                let covers = match geom {
                    Geom::All => bounds.contains(&area),
                    Geom::Rect(r) => r.contains(&area.to_rect()),
                    _ => false,
                };
                if covers && brush.hides() {
                    first = Some(i);
                }
            }
            Item::Draw { .. } => {}
        }
    }
    first
}

/// Applies the mask of a clip to a run of pixels and calls `f` with what is left.
#[inline]
fn clipped(
    clip: Option<&ClipMask>,
    buffer: &mut Vec<u8>,
    x: i32,
    y: i32,
    len: usize,
    cov: Cov<'_>,
    mut f: impl FnMut(i32, usize, Cov<'_>),
) {
    let Some(c) = clip else { return f(x, len, cov) };
    let row = (y - c.bounds.top) as usize;
    let end = x + len as i32;
    let (full_left, full_right) = c.full[row];
    if x >= full_left && end <= full_right {
        return f(x, len, cov);
    }
    let w = c.bounds.width() as usize;
    let line = &c.data[row * w..][..w];
    let at = |x: i32| (x - c.bounds.left) as usize;
    // Three parts: before the free middle, the middle, and after it.
    let (a, b) = (full_left.clamp(x, end), full_right.clamp(x, end));
    let parts = if full_left < full_right && a < b {
        [(x, a, false), (a, b, true), (b, end, false)]
    } else {
        [(x, end, false), (end, end, true), (end, end, false)]
    };
    for (from, to, free) in parts {
        if from >= to {
            continue;
        }
        let n = (to - from) as usize;
        let part = match cov {
            Cov::Mask(m) => Cov::Mask(&m[(from - x) as usize..][..n]),
            c => c,
        };
        if free {
            f(from, n, part);
            continue;
        }
        let m = &line[at(from)..at(to)];
        let Some(first) = m.iter().position(|v| *v != 0) else { continue };
        let last = m.iter().rposition(|v| *v != 0).unwrap_or(first) + 1;
        let (from, n, m) = (from + first as i32, last - first, &m[first..last]);
        match part {
            Cov::Full | Cov::Const(255) => f(from, n, Cov::Mask(m)),
            Cov::Const(k) => {
                buffer.clear();
                buffer.extend_from_slice(m);
                blit::scale_mask_by(buffer, k);
                f(from, n, Cov::Mask(buffer));
            }
            Cov::Mask(p) => {
                buffer.clear();
                buffer.extend_from_slice(m);
                blit::scale_mask(buffer, &p[first..last]);
                f(from, n, Cov::Mask(buffer));
            }
        }
    }
}

/// The exact coverage of a rectangle.
fn rect(f: &Rect, r: IRect, paint: &mut impl FnMut(i32, i32, usize, Cov<'_>)) {
    let part = |a: f32, b: f32, i: i32| (b.min((i + 1) as f32) - a.max(i as f32)).clamp(0.0, 1.0);
    // The columns that are not fully covered are the first and the last.
    let (il, ir) = (f.left.ceil() as i32, f.right.floor() as i32);
    for y in r.top..r.bottom {
        let v = part(f.top, f.bottom, y);
        if v <= 0.0 {
            continue;
        }
        let mut side = |x: i32| {
            if x >= r.left && x < r.right {
                let c = (v * part(f.left, f.right, x) * 255.0 + 0.5) as u8;
                if c > 0 {
                    paint(x, y, 1, Cov::Const(c));
                }
            }
        };
        let first = f.left.floor() as i32;
        if first < il {
            side(first);
        }
        if ir as f32 != f.right && ir >= il {
            side(ir);
        }
        let (a, b) = (il.max(r.left), ir.min(r.right));
        if a < b {
            let c = (v * 255.0 + 0.5) as u8;
            paint(a, y, (b - a) as usize, if c == 255 { Cov::Full } else { Cov::Const(c) });
        }
    }
}

fn letter(m: &PlacedMask, r: IRect, paint: &mut impl FnMut(i32, i32, usize, Cov<'_>)) {
    let (a, b) = (m.x.max(r.left), (m.x + m.mask.width).min(r.right));
    if a >= b {
        return;
    }
    for y in m.y.max(r.top)..(m.y + m.mask.height).min(r.bottom) {
        let row = &m.mask.row(y - m.y)[(a - m.x) as usize..(b - m.x) as usize];
        let Some(first) = row.iter().position(|c| *c != 0) else { continue };
        let last = row.iter().rposition(|c| *c != 0).unwrap_or(first) + 1;
        paint(a + first as i32, y, last - first, Cov::Mask(&row[first..last]));
    }
}

/// The parts of a rectangle outside of a hole.
fn around(r: IRect, hole: &IRect) -> impl Iterator<Item = IRect> + use<> {
    let h = r.intersect(hole);
    let parts = if h.is_empty() {
        [r, IRect::EMPTY, IRect::EMPTY, IRect::EMPTY]
    } else {
        [
            IRect::new(r.left, r.top, r.right, h.top),
            IRect::new(r.left, h.top, h.left, h.bottom),
            IRect::new(h.right, h.top, r.right, h.bottom),
            IRect::new(r.left, h.bottom, r.right, r.bottom),
        ]
    };
    parts.into_iter().filter(|p| !p.is_empty())
}

/// Coverage from a mask whose middle is repeated.
fn stretched(m: &Mask, to: &IRect, r: IRect, paint: &mut impl FnMut(i32, i32, usize, Cov<'_>)) {
    let (cx, cy) = (m.width / 2, m.height / 2);
    let place = |i: i32, start: i32, end: i32, size: i32, mid: i32| {
        if i - start < mid {
            i - start
        } else if end - i < size - mid {
            size - (end - i)
        } else {
            mid
        }
    };
    for y in r.top..r.bottom {
        let row = m.row(place(y, to.top, to.bottom, m.height, cy).clamp(0, m.height - 1));
        let (a, b) = (to.left + cx, to.right - (m.width - cx - 1));
        let mut part = |from: i32, end: i32, first: i32| {
            let (x0, x1) = (from.max(r.left), end.min(r.right));
            if x0 < x1 {
                let i = (first + x0 - from) as usize;
                paint(x0, y, (x1 - x0) as usize, Cov::Mask(&row[i..i + (x1 - x0) as usize]));
            }
        };
        part(to.left, a.min(b), 0);
        part(b, to.right, cx + 1);
        let (x0, x1) = (a.max(r.left), b.min(r.right));
        if x0 < x1 && row[cx as usize] > 0 {
            paint(x0, y, (x1 - x0) as usize, Cov::Const(row[cx as usize]));
        }
    }
}

/// What a clip leaves of each pixel of a band.
#[derive(Default)]
struct ClipMask {
    id: u32,
    bounds: IRect,
    data: Vec<u8>,
    /// For each row a run of columns that the clip does not change.
    full: Vec<(i32, i32)>,
}

/// The last clips of a band. Steps change between few of them.
#[derive(Default)]
struct ClipCache {
    /// The part of the band that is drawn.
    area: IRect,
    masks: Vec<ClipMask>,
    used: usize,
    shape: Accumulator,
    row: Vec<u8>,
}

/// Clips that are kept at the same time.
const CLIPS: usize = 6;

impl ClipCache {
    fn reset(&mut self, area: IRect) {
        self.used = 0;
        self.area = area;
    }

    /// The mask for the rows of `r`, or `None` when the clip changes nothing.
    fn get(&mut self, scene: &Scene, id: u32, r: IRect) -> Option<&ClipMask> {
        if id == 0 {
            return None;
        }
        let known = self.masks[..self.used].iter().position(|m| m.id == id && m.bounds.contains(&r));
        if let Some(i) = known {
            return Some(&self.masks[i]);
        }
        let i = if self.used < CLIPS {
            self.used += 1;
            self.used - 1
        } else {
            // The oldest one goes.
            self.masks[..CLIPS].rotate_left(1);
            CLIPS - 1
        };
        if self.masks.len() <= i {
            self.masks.push(ClipMask::default());
        }
        let mut m = std::mem::take(&mut self.masks[i]);
        // All rows and columns that later steps of the band can ask for.
        self.fill(scene, id, scene.clips[id as usize].bounds.intersect(&self.area).union(&r), &mut m);
        self.masks[i] = m;
        Some(&self.masks[i])
    }

    fn fill(&mut self, scene: &Scene, id: u32, r: IRect, m: &mut ClipMask) {
        let clip = &scene.clips[id as usize];
        let w = r.width() as usize;
        m.id = id;
        m.bounds = r;
        m.data.clear();
        m.data.resize(w * r.height() as usize, 255);
        m.full.clear();
        m.full.resize(r.height() as usize, (r.left, r.right));
        self.row.resize(w, 0);
        for part in &clip.parts {
            if part.inside.contains(&r) {
                continue;
            }
            // Rows arrive in order, and rows without any run are missing.
            let mut last = r.top - 1;
            let mut open = false;
            let mut run = (r.left, r.left);
            let row = &mut self.row;
            row.fill(0);
            let finish = |m: &mut ClipMask, row: &mut [u8], y: i32, run: (i32, i32)| {
                let i = (y - r.top) as usize;
                let line = &mut m.data[i * w..][..w];
                if part.difference {
                    for v in row.iter_mut() {
                        *v = 255 - *v;
                    }
                }
                blit::scale_mask(line, row);
                let f = &mut m.full[i];
                let run = if part.difference { (r.left, r.left) } else { run };
                *f = (f.0.max(run.0), f.1.min(run.1));
                row.fill(0);
            };
            self.shape.run(&part.shape, r.top, r.bottom, |y, x, len, cov| {
                if open && y != last {
                    finish(m, row, last, run);
                    open = false;
                }
                if !open {
                    for gap in last + 1..y {
                        finish(m, row, gap, (r.left, r.left));
                    }
                    run = (r.left, r.left);
                }
                open = true;
                last = y;
                let (a, b) = (x.max(r.left), (x + len as i32).min(r.right));
                if a >= b {
                    return;
                }
                let to = &mut row[(a - r.left) as usize..(b - r.left) as usize];
                match cov {
                    Cov::Full | Cov::Const(255) => {
                        to.fill(255);
                        if b - a > run.1 - run.0 {
                            run = (a, b);
                        }
                    }
                    Cov::Const(c) => to.fill(c),
                    Cov::Mask(v) => to.copy_from_slice(&v[(a - x) as usize..(b - x) as usize]),
                }
            });
            if open {
                finish(m, row, last, run);
            }
            for gap in last + 1..r.bottom {
                finish(m, row, gap, (r.left, r.left));
            }
        }
    }
}
