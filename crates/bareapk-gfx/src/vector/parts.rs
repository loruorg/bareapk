//! Groups, paths and clips of a vector picture.

use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;

use super::Versions;
use crate::canvas::{Paint, Painter, Style};
use crate::color::Color;
use crate::geom::Matrix;
use crate::path::{Cap, FillType, Join, Path, PathData, PathMeasure, Stroke};
use crate::shader::Shader;

/// The two sides of the properties of a part.
#[derive(Debug, Default)]
struct Sides<T> {
    staged: T,
    shown: T,
    changed: bool,
}

/// Properties that tell the picture about their changes.
#[derive(Debug, Default)]
struct Watched<T> {
    sides: Mutex<Sides<T>>,
    versions: OnceLock<Arc<Versions>>,
}

impl<T: Clone + PartialEq> Watched<T> {
    fn new(value: T) -> Watched<T> {
        let sides = Sides { staged: value.clone(), shown: value, changed: true };
        Watched { sides: Mutex::new(sides), versions: OnceLock::new() }
    }

    fn bump(&self, staged: bool) {
        if let Some(versions) = self.versions.get() {
            versions.bump(staged);
        }
    }

    fn watch(&self, versions: &Arc<Versions>) {
        // A part belongs to one picture for its whole life.
        let _ = self.versions.set(versions.clone());
    }

    fn staged(&self) -> T {
        self.sides.lock().staged.clone()
    }

    fn get(&self, staged: bool) -> T {
        let sides = self.sides.lock();
        if staged { sides.staged.clone() } else { sides.shown.clone() }
    }

    /// The app changes something.
    fn stage<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut sides = self.sides.lock();
        let old = sides.staged.clone();
        let out = f(&mut sides.staged);
        if sides.staged != old {
            sides.changed = true;
            drop(sides);
            self.bump(true);
        }
        out
    }

    /// An animator changes something.
    fn show(&self, f: impl FnOnce(&mut T)) {
        let mut sides = self.sides.lock();
        let old = sides.shown.clone();
        f(&mut sides.shown);
        if sides.shown != old {
            drop(sides);
            self.bump(false);
        }
    }

    /// Both sides become the same: what the app has set, or what animators have made of it.
    fn sync(&self) {
        let mut sides = self.sides.lock();
        let Sides { staged, shown, changed } = &mut *sides;
        if std::mem::take(changed) {
            shown.clone_from(staged);
            drop(sides);
            self.bump(false);
        } else if staged != shown {
            staged.clone_from(shown);
            drop(sides);
            self.bump(true);
        }
    }
}

/// How a group moves its parts.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupProperties {
    pub rotation: f32,
    pub pivot: (f32, f32),
    pub scale: (f32, f32),
    pub translation: (f32, f32),
}

impl Default for GroupProperties {
    fn default() -> GroupProperties {
        GroupProperties { rotation: 0.0, pivot: (0.0, 0.0), scale: (1.0, 1.0), translation: (0.0, 0.0) }
    }
}

impl GroupProperties {
    /// Rotation, pivot, scale and translation, in the order that Java has.
    pub fn numbers(&self) -> [f32; 7] {
        let (p, s, t) = (self.pivot, self.scale, self.translation);
        [self.rotation, p.0, p.1, s.0, s.1, t.0, t.1]
    }

    /// Changes the value with an index of [`numbers`](Self::numbers).
    pub fn set(&mut self, index: usize, v: f32) {
        let all = [
            &mut self.rotation,
            &mut self.pivot.0,
            &mut self.pivot.1,
            &mut self.scale.0,
            &mut self.scale.1,
            &mut self.translation.0,
            &mut self.translation.1,
        ];
        if let Some(own) = all.into_iter().nth(index) {
            *own = v;
        }
    }

    fn matrix(&self) -> Matrix {
        let (px, py) = self.pivot;
        Matrix::translate(self.translation.0 + px, self.translation.1 + py)
            .concat(&Matrix::rotate(self.rotation))
            .concat(&Matrix::scale(self.scale.0, self.scale.1))
            .concat(&Matrix::translate(-px, -py))
    }
}

/// How a path is painted.
#[derive(Clone, Debug)]
pub struct PathProperties {
    pub stroke_width: f32,
    pub stroke_color: u32,
    pub stroke_alpha: f32,
    pub fill_color: u32,
    pub fill_alpha: f32,
    /// Start, end and offset of the part that is painted.
    pub trim: [f32; 3],
    pub cap: Cap,
    pub join: Join,
    pub miter: f32,
    pub even_odd: bool,
    pub fill: Option<Arc<Shader>>,
    pub stroke: Option<Arc<Shader>>,
}

impl Default for PathProperties {
    fn default() -> PathProperties {
        PathProperties {
            stroke_width: 0.0,
            stroke_color: 0,
            stroke_alpha: 1.0,
            fill_color: 0,
            fill_alpha: 1.0,
            trim: [0.0, 1.0, 0.0],
            cap: Cap::Butt,
            join: Join::Miter,
            miter: 4.0,
            even_odd: false,
            fill: None,
            stroke: None,
        }
    }
}

impl PartialEq for PathProperties {
    fn eq(&self, o: &PathProperties) -> bool {
        let numbers = |p: &PathProperties| {
            ([p.stroke_width, p.stroke_alpha, p.fill_alpha, p.miter], p.trim, [p.stroke_color, p.fill_color])
        };
        let shader = |a: &Option<Arc<Shader>>, b: &Option<Arc<Shader>>| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        numbers(self) == numbers(o)
            && (self.cap, self.join, self.even_odd) == (o.cap, o.join, o.even_odd)
            && shader(&self.fill, &o.fill)
            && shader(&self.stroke, &o.stroke)
    }
}

impl PathProperties {
    /// Changes a number by its index in Java: the width of lines, their alpha, the alpha of the fill, and the trim.
    pub fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.stroke_width = v,
            2 => self.stroke_alpha = v,
            4 => self.fill_alpha = v,
            5..=7 => self.trim[index - 5] = v,
            _ => {}
        }
    }

    pub fn set_color(&mut self, index: usize, color: u32) {
        match index {
            1 => self.stroke_color = color,
            3 => self.fill_color = color,
            _ => {}
        }
    }
}

type Data = Arc<PathData>;

/// A shape with its data.
#[derive(Debug, Default)]
struct Outline(Watched<Data>);

impl Outline {
    fn copy(&self) -> Outline {
        Outline(Watched::new(self.0.staged()))
    }
}

/// A painted path.
#[derive(Debug, Default)]
pub struct VectorPath {
    outline: Outline,
    properties: Watched<PathProperties>,
}

/// A path that limits the parts after it in its group.
#[derive(Debug, Default)]
pub struct Clip {
    outline: Outline,
}

#[derive(Debug, Default)]
pub struct Group {
    properties: Watched<GroupProperties>,
    parts: Mutex<Vec<Part>>,
    versions: OnceLock<Arc<Versions>>,
}

/// Something in a group.
#[derive(Clone, Debug)]
pub enum Part {
    Group(Arc<Group>),
    Path(Arc<VectorPath>),
    Clip(Arc<Clip>),
}

impl Part {
    fn watch(&self, versions: &Arc<Versions>) {
        match self {
            Part::Group(g) => g.watch(versions),
            Part::Path(p) => {
                p.outline.0.watch(versions);
                p.properties.watch(versions);
            }
            Part::Clip(c) => c.outline.0.watch(versions),
        }
    }

    /// Replaces the shape. Groups have none.
    pub fn set_data(&self, data: Data) {
        match self {
            Part::Group(_) => {}
            Part::Path(p) => p.outline.0.stage(|own| *own = data),
            Part::Clip(c) => c.outline.0.stage(|own| *own = data),
        }
    }

    pub(super) fn show_data(&self, data: Data) {
        match self {
            Part::Group(_) => {}
            Part::Path(p) => p.outline.0.show(|own| *own = data),
            Part::Clip(c) => c.outline.0.show(|own| *own = data),
        }
    }
}

impl Clip {
    pub fn copy(&self) -> Clip {
        Clip { outline: self.outline.copy() }
    }
}

impl VectorPath {
    pub fn copy(&self) -> VectorPath {
        VectorPath { outline: self.outline.copy(), properties: Watched::new(self.properties.staged()) }
    }

    pub fn read<R>(&self, f: impl FnOnce(&PathProperties) -> R) -> R {
        f(&self.properties.sides.lock().staged)
    }

    pub fn update(&self, f: impl FnOnce(&mut PathProperties)) {
        self.properties.stage(f);
    }

    pub(super) fn show(&self, f: impl FnOnce(&mut PathProperties)) {
        self.properties.show(f);
    }

    fn draw(&self, c: &mut Painter, staged: bool, smooth: bool) {
        let p = self.properties.get(staged);
        let mut path = trimmed(self.outline.0.get(staged).to_path(), p.trim);
        let fills = p.fill.is_some() || p.fill_color != 0;
        if fills {
            path.fill = if p.even_odd { FillType::EvenOdd } else { FillType::Winding };
        }
        let paint = |color: u32, shader: &Option<Arc<Shader>>, alpha: f32| Paint {
            color: faded(if shader.is_some() { 0xff00_0000 } else { color }, alpha),
            shader: shader.clone(),
            anti_alias: smooth,
            ..Paint::default()
        };
        if fills {
            c.draw_path(&path, &paint(p.fill_color, &p.fill, p.fill_alpha));
        }
        if p.stroke.is_some() || p.stroke_color != 0 {
            let paint = Paint {
                style: Style::Stroke,
                stroke: Stroke { width: p.stroke_width, cap: p.cap, join: p.join, miter: p.miter },
                // The platform paints lines with the gradient of the fill when they have none of their own.
                shader: p.stroke.clone().or_else(|| p.fill.clone()),
                ..paint(p.stroke_color, &p.stroke, p.stroke_alpha)
            };
            c.draw_path(&path, &paint);
        }
    }
}

/// Alpha in steps of 1/255, rounded down as on a device.
fn faded(color: u32, alpha: f32) -> Color {
    let own = ((color >> 24) as f32 * alpha) as i32 as u8;
    Color::from_argb(color & 0xff_ffff | u32::from(own) << 24)
}

fn trimmed(path: Path, [start, end, offset]: [f32; 3]) -> Path {
    if (start, end) == (0.0, 1.0) {
        return path;
    }
    let mut out = Path::new();
    if start == end {
        return out;
    }
    let measure = PathMeasure::new(&path, false);
    let length = measure.length();
    let (from, to) = (length * ((start + offset) % 1.0), length * ((end + offset) % 1.0));
    if from > to {
        measure.segment(from, length, &mut out, true);
        if to > 0.0 {
            measure.segment(0.0, to, &mut out, true);
        }
    } else {
        measure.segment(from, to, &mut out, true);
    }
    out
}

impl Group {
    /// A copy without the parts.
    pub fn copy(&self) -> Group {
        Group { properties: Watched::new(self.properties.staged()), ..Group::default() }
    }

    pub fn add(&self, part: Part) {
        if let Some(versions) = self.versions.get() {
            part.watch(versions);
        }
        self.parts.lock().push(part);
    }

    pub(super) fn watch(&self, versions: &Arc<Versions>) {
        let _ = self.versions.set(versions.clone());
        self.properties.watch(versions);
        self.parts.lock().iter().for_each(|p| p.watch(versions));
    }

    pub fn read<R>(&self, f: impl FnOnce(&GroupProperties) -> R) -> R {
        f(&self.properties.sides.lock().staged)
    }

    pub fn update(&self, f: impl FnOnce(&mut GroupProperties)) {
        self.properties.stage(f);
    }

    pub(super) fn show(&self, f: impl FnOnce(&mut GroupProperties)) {
        self.properties.show(f);
    }

    pub(super) fn sync(&self) {
        self.properties.sync();
        for part in self.parts.lock().iter() {
            match part {
                Part::Group(g) => g.sync(),
                Part::Path(p) => {
                    p.outline.0.sync();
                    p.properties.sync();
                }
                Part::Clip(c) => c.outline.0.sync(),
            }
        }
    }

    pub(super) fn draw(&self, c: &mut Painter, staged: bool, smooth: bool) {
        let outer = c.save();
        c.concat(&self.properties.get(staged).matrix());
        for part in self.parts.lock().iter() {
            match part {
                Part::Group(g) => g.draw(c, staged, smooth),
                Part::Path(p) => p.draw(c, staged, smooth),
                Part::Clip(clip) => _ = c.clip_path(&clip.outline.0.get(staged).to_path(), false),
            }
        }
        c.restore_to_count(outer);
    }
}
