//! Drawing calls for shapes and bitmaps.

use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Grid, Op, Paint, PointMode, VertexMode, Vertices};
use bareapk_gfx::color::Color;
use bareapk_gfx::geom::{Matrix, Point, RRect, Rect, pt};
use bareapk_gfx::path::Path;
use bareapk_gfx::raster::{BlendMode, PixelFormat};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::super::bitmap::BitmapPeer;
use super::super::nine_patch;
use super::super::paint::{PaintRef, paint_or_default};
use super::super::peers::{
    MatrixPeer, PathPeer, RegionPeer, SpacePeer, blend_mode, color_in_srgb, floats_at, points,
};
use super::super::pixels::write_colors;
use super::CanvasPeer;

type C = Peer<CanvasPeer>;
type B = Peer<BitmapPeer>;

impl CanvasPeer {
    fn shape(&self, paint: PaintRef, make: impl FnOnce(Arc<Paint>) -> Op) {
        self.op(make(Arc::new(self.paint(paint_or_default(paint)))));
    }
}

impl CanvasPeer {
    /// Draws a bitmap that no object of Java has.
    pub fn draw_picture(&self, bitmap: Bitmap, x: f32, y: f32, paint: PaintRef) {
        let paint = Arc::new(self.paint(paint_or_default(paint)));
        self.op(at_place(bitmap, x, y, paint));
    }
}

fn rounded(env: &Env, rect: Rect, radii: Ref) -> Result<RRect, Thrown> {
    let radii = points(&floats_at(env, radii, 0, 8)?);
    Ok(RRect::with_radii(rect, std::array::from_fn(|i| radii[i])))
}

fn register_shapes(reg: &mut Registry, class: &str) {
    reg.class(class)
        .method("nDrawPaint", "(JJ)V", |_: &Env, c: C, p: PaintRef| c.shape(p, Op::Fill))
        .method("nDrawColor", "(JII)V", |_: &Env, c: C, color: i32, mode: i32| {
            c.op(Op::Color(Color::from_argb(color as u32), blend_mode(mode)));
        })
        .method(
            "nDrawColor",
            "(JJJI)V",
            |_: &Env, c: C, space: Option<Peer<SpacePeer>>, color: i64, mode: i32| {
                c.op(Op::Color(color_in_srgb(color, space), blend_mode(mode)));
            },
        )
        .method("nDrawPoint", "(JFFJ)V", |_: &Env, c: C, x: f32, y: f32, p: PaintRef| {
            c.shape(p, |p| Op::Points(PointMode::Points, Arc::new([pt(x, y)]), p));
        })
        .method(
            "nDrawPoints",
            "(J[FIIJ)V",
            |env: &Env, c: C, from: Ref, start: i32, count: i32, p: PaintRef| {
                draw_points(env, &c, PointMode::Points, from, (start, count), p)
            },
        )
        .method("nDrawLine", "(JFFFFJ)V", |_: &Env, c: C, x0: f32, y0: f32, x1: f32, y1: f32, p: PaintRef| {
            c.shape(p, |p| Op::Points(PointMode::Lines, Arc::new([pt(x0, y0), pt(x1, y1)]), p));
        })
        .method(
            "nDrawLines",
            "(J[FIIJ)V",
            |env: &Env, c: C, from: Ref, start: i32, count: i32, p: PaintRef| {
                draw_points(env, &c, PointMode::Lines, from, (start, count), p)
            },
        )
        .method("nDrawRect", "(JFFFFJ)V", |_: &Env, c: C, l: f32, t: f32, r: f32, b: f32, p: PaintRef| {
            c.shape(p, |p| Op::Rect(Rect::new(l, t, r, b), p));
        })
        .method("nDrawRegion", "(JJJ)V", |_: &Env, c: C, region: Peer<RegionPeer>, p: PaintRef| {
            let path = Arc::new(region.0.lock().to_path());
            c.shape(p, |p| Op::Path(path, p));
        })
        .method(
            "nDrawRoundRect",
            "(JFFFFFFJ)V",
            |_: &Env, c: C, l: f32, t: f32, r: f32, b: f32, rx: f32, ry: f32, p: PaintRef| {
                c.shape(p, |p| Op::RRect(RRect::new(Rect::new(l, t, r, b), rx, ry), p));
            },
        )
        .method("nDrawDoubleRoundRect", "(JFFFFFFFFFFFFJ)V", draw_ring)
        .method("nDrawDoubleRoundRect", "(JFFFF[FFFFF[FJ)V", draw_ring_with_radii)
        .method("nDrawCircle", "(JFFFJ)V", |_: &Env, c: C, x: f32, y: f32, radius: f32, p: PaintRef| {
            if radius > 0.0 {
                c.shape(p, |p| Op::Circle(pt(x, y), radius, p));
            }
        })
        .method("nDrawOval", "(JFFFFJ)V", |_: &Env, c: C, l: f32, t: f32, r: f32, b: f32, p: PaintRef| {
            c.shape(p, |p| Op::Oval(Rect::new(l, t, r, b), p));
        })
        .method("nDrawArc", "(JFFFFFFZJ)V", draw_arc)
        .method("nDrawPath", "(JJJ)V", |_: &Env, c: C, path: Peer<PathPeer>, p: PaintRef| {
            let path: Arc<Path> = path.get();
            c.shape(p, |p| Op::Path(path, p));
        })
        .method(
            "nPunchHole",
            "(JFFFFFFF)V",
            |_: &Env, c: C, l: f32, t: f32, r: f32, b: f32, rx: f32, ry: f32, alpha: f32| {
                let paint = Paint::fill(Color::BLACK.with_alpha(alpha)).with_blend(BlendMode::DstOut);
                c.op(Op::RRect(RRect::new(Rect::new(l, t, r, b), rx, ry), Arc::new(paint)));
            },
        );
}

fn draw_points(
    env: &Env,
    c: &CanvasPeer,
    mode: PointMode,
    from: Ref,
    (start, count): (i32, i32),
    paint: PaintRef,
) -> Result<(), Thrown> {
    let mut all = points(&floats_at(env, from, start, count)?);
    if mode == PointMode::Lines {
        all.truncate(all.len() / 2 * 2);
    }
    if !all.is_empty() {
        c.shape(paint, |p| Op::Points(mode, all.into(), p));
    }
    Ok(())
}

fn draw_arc(
    _: &Env,
    c: C,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    start: f32,
    sweep: f32,
    center: bool,
    p: PaintRef,
) {
    let oval = Rect::new(l, t, r, b);
    c.shape(p, |paint| {
        if sweep.abs() >= 360.0 {
            Op::Oval(oval, paint)
        } else {
            Op::Arc { oval, start, sweep, center, paint }
        }
    });
}

fn draw_ring(
    _: &Env,
    c: C,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    rx: f32,
    ry: f32,
    il: f32,
    it: f32,
    ir: f32,
    ib: f32,
    irx: f32,
    iry: f32,
    p: PaintRef,
) {
    let outer = RRect::new(Rect::new(l, t, r, b), rx, ry);
    let inner = RRect::new(Rect::new(il, it, ir, ib), irx, iry);
    c.shape(p, |p| Op::DoubleRRect(Box::new((outer, inner)), p));
}

fn draw_ring_with_radii(
    env: &Env,
    c: C,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    radii: Ref,
    il: f32,
    it: f32,
    ir: f32,
    ib: f32,
    inner_radii: Ref,
    p: PaintRef,
) -> Result<(), Thrown> {
    let outer = rounded(env, Rect::new(l, t, r, b), radii)?;
    let inner = rounded(env, Rect::new(il, it, ir, ib), inner_radii)?;
    c.shape(p, |p| Op::DoubleRRect(Box::new((outer, inner)), p));
    Ok(())
}

fn draw_vertices(
    env: &Env,
    c: C,
    mode: i32,
    numbers: i32,
    positions: Ref,
    start: i32,
    texture: Ref,
    _texture_start: i32,
    colors: Ref,
    color_start: i32,
    indices: Ref,
    index_start: i32,
    index_count: i32,
    p: PaintRef,
) -> Result<(), Thrown> {
    let count = numbers / 2;
    // The platform reads the places in the texture from the start of the positions.
    let texture = texture.non_null().map(|t| floats_at(env, t, start, count * 2)).transpose()?;
    let colors = match colors.non_null() {
        Some(colors) => env.array_range::<i32>(colors, color_start, count)?.to_vec(),
        None => Vec::new(),
    };
    let indices = match indices.non_null() {
        Some(indices) => env.array_range::<i16>(indices, index_start, index_count)?.to_vec(),
        None => Vec::new(),
    };
    let vertices = Vertices {
        mode: match mode {
            1 => VertexMode::Strip,
            2 => VertexMode::Fan,
            _ => VertexMode::Triangles,
        },
        points: points(&floats_at(env, positions, start, count * 2)?),
        colors: colors.iter().map(|c| Color::from_argb(*c as u32)).collect(),
        indices: indices.iter().map(|i| *i as u16).collect(),
        texture: texture.as_deref().map(points).unwrap_or_default(),
    };
    let mut paint = c.paint(paint_or_default(p));
    if vertices.texture.is_empty() {
        paint.shader = None;
    }
    let mode = if paint.shader.is_some() { BlendMode::Modulate } else { BlendMode::Dst };
    c.op(Op::Vertices(Arc::new(vertices), mode, Arc::new(paint)));
    Ok(())
}

/// The bitmap and the paint of a call. Pixels are mixed when `smooth` is set, whatever the paint says.
fn parts(
    env: &Env,
    c: &CanvasPeer,
    b: &B,
    p: PaintRef,
    smooth: bool,
) -> Result<(Bitmap, Arc<Paint>), Thrown> {
    let mut paint = c.paint(paint_or_default(p));
    paint.filter_bitmap |= smooth;
    Ok((b.live(env)?, Arc::new(paint)))
}

fn at_place(bitmap: Bitmap, x: f32, y: f32, paint: Arc<Paint>) -> Op {
    let (width, height) = (bitmap.width() as f32, bitmap.height() as f32);
    let src = Rect::new(0.0, 0.0, width, height);
    Op::Bitmap { bitmap, src, dst: src.offset(x, y), paint }
}

/// Draws a bitmap that was made for one density on a canvas for another one.
fn draw_bitmap(
    env: &Env,
    c: C,
    b: B,
    x: f32,
    y: f32,
    p: PaintRef,
    canvas_density: i32,
    screen_density: i32,
    density: i32,
) -> Result<(), Thrown> {
    if canvas_density == density || canvas_density == 0 || density == 0 {
        let smooth = screen_density != 0 && screen_density != density;
        let (bitmap, paint) = parts(env, &c, &b, p, smooth)?;
        c.op(at_place(bitmap, x, y, paint));
        return Ok(());
    }
    let (bitmap, paint) = parts(env, &c, &b, p, true)?;
    let scale = canvas_density as f32 / density as f32;
    let m = Matrix::translate(x, y).concat(&Matrix::scale(scale, scale));
    c.op(Op::BitmapMatrix(bitmap, m, paint));
    Ok(())
}

fn draw_bitmap_part(
    env: &Env,
    c: C,
    b: B,
    l: f32,
    t: f32,
    r: f32,
    bottom: f32,
    dl: f32,
    dt: f32,
    dr: f32,
    db: f32,
    p: PaintRef,
    screen_density: i32,
    density: i32,
) -> Result<(), Thrown> {
    let smooth = screen_density != 0 && screen_density != density;
    let (bitmap, paint) = parts(env, &c, &b, p, smooth)?;
    c.op(Op::Bitmap { bitmap, src: Rect::new(l, t, r, bottom), dst: Rect::new(dl, dt, dr, db), paint });
    Ok(())
}

fn draw_colors(
    env: &Env,
    c: C,
    colors: Ref,
    offset: i32,
    stride: i32,
    x: f32,
    y: f32,
    width: i32,
    height: i32,
    alpha: bool,
    p: PaintRef,
) -> Result<(), Thrown> {
    let format = if alpha { PixelFormat::Rgba8888 } else { PixelFormat::Rgb565 };
    let info = ImageInfo::rgba(width.max(0) as u32, height.max(0) as u32).with_format(format);
    // Without memory nothing is drawn, as on a device.
    let Some(bitmap) = Bitmap::new(info) else { return Ok(()) };
    write_colors(env, &bitmap, colors, offset, stride, (0, 0, width, height))?;
    let paint = Arc::new(c.paint(paint_or_default(p)));
    c.op(at_place(bitmap, x, y, paint));
    Ok(())
}

fn draw_mesh_of_bitmap(
    env: &Env,
    c: C,
    b: B,
    columns: i32,
    rows: i32,
    positions: Ref,
    start: i32,
    colors: Ref,
    color_start: i32,
    p: PaintRef,
) -> Result<(), Thrown> {
    // Apps for old versions get the start of the arrays, whatever they ask for.
    let (start, color_start) = if CanvasPeer::is_modern(env) { (start, color_start) } else { (0, 0) };
    if columns <= 0 || rows <= 0 {
        return Ok(());
    }
    let count = (columns.saturating_add(1)).saturating_mul(rows.saturating_add(1));
    let places: Vec<Point> = points(&floats_at(env, positions, start, count.saturating_mul(2))?);
    let colors = match colors.non_null() {
        Some(colors) => env.array_range::<i32>(colors, color_start, count)?.to_vec(),
        None => Vec::new(),
    };
    let colors = colors.iter().map(|c| Color::from_argb(*c as u32)).collect();
    let (bitmap, paint) = parts(env, &c, &b, p, false)?;
    let (columns, rows) = (columns as usize, rows as usize);
    c.op(Op::BitmapMesh { bitmap, columns, rows, mesh: Arc::new((places, colors)), paint });
    Ok(())
}

fn draw_nine_patch(
    env: &Env,
    c: C,
    b: B,
    chunk: i64,
    l: f32,
    t: f32,
    r: f32,
    bottom: f32,
    p: PaintRef,
    to_density: i32,
    density: i32,
) -> Result<(), Thrown> {
    let same = to_density == density || to_density == 0 || density == 0;
    // Pictures on the screen are always smooth.
    let (bitmap, paint) = parts(env, &c, &b, p, !same || c.is_recording())?;
    let (width, height) = (bitmap.width() as i32, bitmap.height() as i32);
    let patch = nine_patch::patch(env, chunk)?;
    let grid = |to: Rect| Grid {
        columns: patch.place_columns(width, to.left, to.right),
        rows: patch.place_rows(height, to.top, to.bottom),
    };
    if same {
        let grid = Arc::new(grid(Rect::new(l, t, r, bottom)));
        c.op(Op::BitmapGrid { bitmap, grid, paint });
        return Ok(());
    }
    let scale = to_density as f32 / density as f32;
    let grid = Arc::new(grid(Rect::new(0.0, 0.0, (r - l) / scale, (bottom - t) / scale)));
    let mut board = c.0.lock();
    let count = board.save(Op::Save);
    board.op(Op::Concat(Matrix::translate(l, t).concat(&Matrix::scale(scale, scale))));
    board.op(Op::BitmapGrid { bitmap, grid, paint });
    board.op(Op::RestoreToCount(count as usize));
    Ok(())
}

pub(super) fn register(reg: &mut Registry, class: &str) {
    register_shapes(reg, class);
    reg.class(class)
        .method("nDrawVertices", "(JII[FI[FI[II[SIIJ)V", draw_vertices)
        .method("nDrawBitmap", "(JJFFJIII)V", draw_bitmap)
        .method("nDrawBitmap", "(JJFFFFFFFFJII)V", draw_bitmap_part)
        .method("nDrawBitmap", "(J[IIIFFIIZJ)V", draw_colors)
        .method("nDrawBitmapMatrix", "(JJJJ)V", |env: &Env, c: C, b: B, m: Peer<MatrixPeer>, p: PaintRef| {
            let (bitmap, paint) = parts(env, &c, &b, p, false)?;
            c.op(Op::BitmapMatrix(bitmap, m.get(), paint));
            Ok::<(), Thrown>(())
        })
        .method("nDrawBitmapMesh", "(JJII[FI[IIJ)V", draw_mesh_of_bitmap)
        .method("nDrawNinePatch", "(JJJFFFFJII)V", draw_nine_patch);
}
