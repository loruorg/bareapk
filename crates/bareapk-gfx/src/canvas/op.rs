//! Recorded drawing calls.

use std::fmt;
use std::sync::Arc;

use super::node::Node;
use super::{GlyphRun, LayerPaint, Paint, Painter, PointMode, Vertices};
use crate::bitmap::Bitmap;
use crate::color::Color;
use crate::geom::{Matrix, Point, RRect, Rect, pt};
use crate::path::Path;
use crate::raster::BlendMode;
use crate::shader::runtime::ProgramMesh;

/// Something that decides at the time of drawing what it draws, for example an animated picture.
pub trait Live: Send + Sync {
    fn draw(&self, painter: &mut Painter);

    /// Goes on to the time of a frame. True when it will look different. `take` is false for frames that must not show what
    /// the app has changed since the last one.
    fn advance(&self, nanos: i64, take: bool) -> bool;

    /// True when it needs another frame.
    fn is_running(&self) -> bool;

    /// The place that it can change.
    fn bounds(&self) -> Rect;

    /// The same with other colours. None when it has none of its own.
    fn recolored(&self, _change: &dyn Fn(Color) -> Color) -> Option<Arc<dyn Live>> {
        None
    }

    /// The number of the thing that is drawn, and one that is higher after each change of its look. None when it can always look
    /// different.
    fn shown(&self) -> Option<(usize, u64)> {
        None
    }

    /// A call that shows what it looks like now, for a `Picture`. None when it cannot be in one.
    fn still(&self) -> Option<Op> {
        None
    }
}

/// One call on a canvas.
#[derive(Clone)]
pub enum Op {
    Save,
    /// Fills the state stack up to this count again.
    RestoreToCount(usize),
    Restore,
    SaveLayer(Option<Rect>, Arc<LayerPaint>),
    /// See [`Painter::save_behind`].
    SaveBehind(Rect),
    /// The count and the paint of [`Painter::restore_behind`].
    RestoreBehind(usize, Arc<Paint>),
    Concat(Matrix),
    SetMatrix(Matrix),
    /// The flag takes the shape away instead of keeping it.
    ClipRect(Rect, bool),
    ClipPath(Arc<Path>, bool),
    /// See [`Painter::reset_clip`].
    ResetClip,
    /// Fills the clip.
    Fill(Arc<Paint>),
    Color(Color, BlendMode),
    Rect(Rect, Arc<Paint>),
    RRect(RRect, Arc<Paint>),
    DoubleRRect(Box<(RRect, RRect)>, Arc<Paint>),
    Oval(Rect, Arc<Paint>),
    Circle(Point, f32, Arc<Paint>),
    Arc {
        oval: Rect,
        start: f32,
        sweep: f32,
        center: bool,
        paint: Arc<Paint>,
    },
    Path(Arc<Path>, Arc<Paint>),
    Points(PointMode, Arc<[Point]>, Arc<Paint>),
    Vertices(Arc<Vertices>, BlendMode, Arc<Paint>),
    Mesh(Arc<ProgramMesh>, BlendMode, Arc<Paint>),
    Bitmap {
        bitmap: Bitmap,
        src: Rect,
        dst: Rect,
        paint: Arc<Paint>,
    },
    BitmapMatrix(Bitmap, Matrix, Arc<Paint>),
    BitmapMesh {
        bitmap: Bitmap,
        columns: usize,
        rows: usize,
        mesh: Arc<(Vec<Point>, Vec<Color>)>,
        paint: Arc<Paint>,
    },
    /// Pairs of positions in the bitmap and on the canvas, for columns and rows.
    BitmapGrid {
        bitmap: Bitmap,
        grid: Arc<Grid>,
        paint: Arc<Paint>,
    },
    /// Letters with the start of their base line.
    Text(Arc<GlyphRun>, Point, Arc<Paint>),
    TextOnPath {
        run: Arc<GlyphRun>,
        path: Arc<Path>,
        along: f32,
        above: f32,
        paint: Arc<Paint>,
    },
    Node(Arc<Node>),
    /// `RecordingCanvas.enableZ` and `disableZ`: nodes between them are drawn in the order of their height.
    ZOrder(bool),
    Picture(Arc<DisplayList>),
    Live(Arc<dyn Live>),
}

/// The cells of a stretched picture.
#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub columns: Vec<(f32, f32)>,
    pub rows: Vec<(f32, f32)>,
}

impl fmt::Debug for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::Save => "save",
            Op::RestoreToCount(_) => "restoreToCount",
            Op::Restore => "restore",
            Op::SaveLayer(..) => "saveLayer",
            Op::SaveBehind(_) => "saveUnclippedLayer",
            Op::RestoreBehind(..) => "restoreUnclippedLayer",
            Op::Concat(_) => "concat",
            Op::SetMatrix(_) => "setMatrix",
            Op::ClipRect(..) => "clipRect",
            Op::ClipPath(..) => "clipPath",
            Op::ResetClip => "resetClip",
            Op::Fill(_) => "drawPaint",
            Op::Color(..) => "drawColor",
            Op::Rect(..) => "drawRect",
            Op::RRect(..) => "drawRoundRect",
            Op::DoubleRRect(..) => "drawDoubleRoundRect",
            Op::Oval(..) => "drawOval",
            Op::Circle(..) => "drawCircle",
            Op::Arc { .. } => "drawArc",
            Op::Path(..) => "drawPath",
            Op::Points(..) => "drawPoints",
            Op::Vertices(..) => "drawVertices",
            Op::Mesh(..) => "drawMesh",
            Op::Bitmap { .. } | Op::BitmapMatrix(..) => "drawBitmap",
            Op::BitmapMesh { .. } => "drawBitmapMesh",
            Op::BitmapGrid { .. } => "drawNinePatch",
            Op::Text(..) => "drawText",
            Op::TextOnPath { .. } => "drawTextOnPath",
            Op::Node(_) => "drawRenderNode",
            Op::ZOrder(_) => "enableZ",
            Op::Picture(_) => "drawPicture",
            Op::Live(_) => "drawDrawable",
        }
    }

    /// True for calls that can paint something.
    pub fn draws(&self) -> bool {
        !matches!(
            self,
            Op::Save
                | Op::RestoreToCount(_)
                | Op::Restore
                | Op::Concat(_)
                | Op::SetMatrix(_)
                | Op::ClipRect(..)
                | Op::ClipPath(..)
                | Op::ResetClip
                | Op::ZOrder(_)
        )
    }

    /// Makes a call of a list. Counts were taken on a canvas that started with one state, and here it had `count` of them
    /// before the list saved its own.
    pub(super) fn play_in_list(&self, c: &mut Painter, base: &Matrix, count: usize) {
        match self {
            Op::RestoreToCount(n) => c.restore_to_count((count + n).max(count + 1)),
            Op::RestoreBehind(n, p) => c.restore_behind((count + n).max(count + 1), p),
            Op::Restore if c.save_count() <= count + 1 => {}
            op => op.play(c, base),
        }
    }

    /// Makes the call on a canvas. Nodes are drawn in place, without the order of heights. `base` is the matrix
    /// that `setMatrix` starts from.
    pub fn play(&self, c: &mut Painter, base: &Matrix) {
        match self {
            Op::Save => {
                c.save();
            }
            Op::RestoreToCount(n) => c.restore_to_count(*n),
            Op::Restore => {
                c.restore();
            }
            Op::SaveLayer(b, p) => {
                c.save_layer(b.as_ref(), p);
            }
            Op::SaveBehind(r) => {
                c.save_behind(r);
            }
            Op::RestoreBehind(n, p) => c.restore_behind(*n, p),
            Op::Concat(m) => c.concat(m),
            Op::SetMatrix(m) => c.set_matrix(&base.concat(m)),
            Op::ClipRect(r, difference) => {
                c.clip_rect(r, *difference);
            }
            Op::ClipPath(p, difference) => {
                c.clip_path(p, *difference);
            }
            Op::ResetClip => c.reset_clip(),
            Op::Fill(p) => c.draw_paint(p),
            Op::Color(color, mode) => c.draw_color(*color, *mode),
            Op::Rect(r, p) => c.draw_rect(r, p),
            Op::RRect(r, p) => c.draw_rrect(r, p),
            Op::DoubleRRect(b, p) => c.draw_drrect(&b.0, &b.1, p),
            Op::Oval(r, p) => c.draw_oval(r, p),
            Op::Circle(q, r, p) => c.draw_circle(*q, *r, p),
            Op::Arc { oval, start, sweep, center, paint } => c.draw_arc(oval, *start, *sweep, *center, paint),
            Op::Path(path, p) => c.draw_path(path, p),
            Op::Points(mode, points, p) => c.draw_points(*mode, points, p),
            Op::Vertices(v, mode, p) => c.draw_vertices(v, *mode, p),
            Op::Mesh(mesh, mode, p) => c.draw_program_mesh(mesh, *mode, p),
            Op::Bitmap { bitmap, src, dst, paint } => c.draw_bitmap_rect(bitmap, src, dst, paint),
            Op::BitmapMatrix(b, m, p) => c.draw_bitmap_matrix(b, m, p),
            Op::BitmapMesh { bitmap, columns, rows, mesh, paint } => {
                c.draw_bitmap_mesh(bitmap, *columns, *rows, &mesh.0, &mesh.1, paint);
            }
            Op::BitmapGrid { bitmap, grid, paint } => {
                c.draw_bitmap_grid(bitmap, &grid.columns, &grid.rows, paint);
            }
            Op::Text(run, at, p) => c.draw_glyphs(run, at.x, at.y, p),
            Op::TextOnPath { run, path, along, above, paint } => {
                c.draw_glyphs_on_path(run, path, *along, *above, paint);
            }
            Op::Node(n) => n.draw(c),
            Op::ZOrder(_) => {}
            Op::Picture(list) => list.play(c),
            Op::Live(l) => l.draw(c),
        }
    }
}

/// Calls in the order in which they were made.
#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    pub(crate) ops: Vec<Op>,
    /// The nodes in the list: index of the call and the matrix at that time.
    pub(crate) nodes: Vec<(usize, Matrix)>,
    /// Something in the list animates by itself.
    pub(crate) live: bool,
}

/// Without nodes, which only a recorder can place.
impl FromIterator<Op> for DisplayList {
    fn from_iter<I: IntoIterator<Item = Op>>(ops: I) -> DisplayList {
        DisplayList { ops: ops.into_iter().collect(), ..DisplayList::default() }
    }
}

impl DisplayList {
    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Makes all calls and undoes every change of the state.
    pub fn play(&self, c: &mut Painter) {
        let base = *c.matrix();
        let count = c.save();
        for op in &self.ops {
            op.play_in_list(c, &base, count);
        }
        c.restore_to_count(count);
    }

    /// The bytes of the list, not of bitmaps and paints.
    pub fn size(&self) -> usize {
        self.ops.len() * size_of::<Op>() + self.nodes.len() * size_of::<(usize, Matrix)>()
    }
}

/// A canvas that records. It knows its matrix and its clip, because apps ask for them.
#[derive(Clone, Debug)]
pub struct Recorder {
    list: DisplayList,
    stack: Vec<(Matrix, Rect)>,
    size: (i32, i32),
    still: bool,
}

impl Recorder {
    pub fn new(width: i32, height: i32) -> Recorder {
        // Without a size the clip has no limit.
        let clip = if width <= 0 && height <= 0 {
            Rect::new(-1e9, -1e9, 1e9, 1e9)
        } else {
            Rect::new(0.0, 0.0, width as f32, height as f32)
        };
        Recorder {
            list: DisplayList::default(),
            stack: vec![(Matrix::IDENTITY, clip)],
            size: (width, height),
            still: false,
        }
    }

    /// The canvas of a `Picture`, which keeps what things look like while it is recorded.
    pub fn for_picture(width: i32, height: i32) -> Recorder {
        Recorder { still: true, ..Recorder::new(width, height) }
    }

    pub fn width(&self) -> i32 {
        self.size.0
    }

    pub fn height(&self) -> i32 {
        self.size.1
    }

    pub fn matrix(&self) -> &Matrix {
        &self.stack[self.stack.len() - 1].0
    }

    pub fn save_count(&self) -> usize {
        self.stack.len()
    }

    /// The clip in the space of the next call.
    pub fn local_clip(&self) -> Rect {
        let (m, clip) = &self.stack[self.stack.len() - 1];
        if clip.is_empty() {
            return Rect::EMPTY;
        }
        m.invert().map_or(Rect::EMPTY, |i| i.map_rect(clip))
    }

    pub fn quick_reject(&self, r: &Rect) -> bool {
        let (m, clip) = &self.stack[self.stack.len() - 1];
        clip.is_empty() || !m.map_rect(r).intersects(clip)
    }

    pub fn clip_is_empty(&self) -> bool {
        self.stack[self.stack.len() - 1].1.is_empty()
    }

    /// Records a call.
    pub fn push(&mut self, op: Op) {
        let op = match &op {
            Op::Live(live) if self.still => live.still().unwrap_or(op),
            _ => op,
        };
        let top = self.stack.len() - 1;
        match &op {
            Op::Save | Op::SaveLayer(..) | Op::SaveBehind(_) => {
                let s = self.stack[top];
                self.stack.push(s);
            }
            Op::Restore => {
                if top == 0 {
                    return;
                }
                self.stack.pop();
            }
            Op::RestoreToCount(n) | Op::RestoreBehind(n, _) => {
                if *n > top {
                    return;
                }
                self.stack.truncate((*n).max(1));
            }
            Op::Concat(m) => self.stack[top].0 = self.stack[top].0.concat(m),
            Op::SetMatrix(m) => self.stack[top].0 = *m,
            Op::ClipRect(r, false) => {
                let (m, clip) = &mut self.stack[top];
                *clip = clip.intersect(&m.map_rect(r));
            }
            Op::ClipPath(p, false) if !p.fill.is_inverse() => {
                let (m, clip) = &mut self.stack[top];
                *clip = clip.intersect(&m.map_rect(&p.bounds()));
            }
            Op::ResetClip => self.stack[top].1 = Recorder::new(self.size.0, self.size.1).stack[0].1,
            Op::Node(_) => self.list.nodes.push((self.list.ops.len(), self.stack[top].0)),
            Op::Live(_) => self.list.live = true,
            Op::Picture(p) => self.list.live |= p.live,
            _ => {}
        }
        self.list.ops.push(op);
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        if pt(dx, dy) != Point::ZERO {
            self.push(Op::Concat(Matrix::translate(dx, dy)));
        }
    }

    /// Ends the recording. States that are still saved are restored when the list is played.
    pub fn finish(&mut self) -> DisplayList {
        let first = Recorder::new(self.size.0, self.size.1);
        std::mem::replace(self, first).list
    }
}
