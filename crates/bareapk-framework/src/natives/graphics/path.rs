//! `Path`, `PathIterator` and `PathMeasure`.

use std::sync::Arc;

use bareapk_gfx::geom::{Matrix, Point, RRect, Rect, pt};
use bareapk_gfx::path::{Direction, FillType, Path, PathMeasure, PathOp, Verb};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::peers::{MatrixPeer, PathPeer, floats_at, points, write_rect_f};

type P = Peer<PathPeer>;
type M = Peer<MatrixPeer>;

fn direction(number: i32) -> Direction {
    if number == 1 { Direction::CounterClockwise } else { Direction::Clockwise }
}

fn new(env: &Env, path: Path) -> P {
    Peer::new(env, PathPeer::new(Arc::new(path)))
}

fn add_round_rect(
    env: &Env,
    p: P,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    radii: Ref,
    dir: i32,
) -> Result<(), Thrown> {
    let radii = points(&floats_at(env, radii, 0, 8)?);
    let radii: [Point; 4] = std::array::from_fn(|i| radii[i]);
    p.change(|p| p.add_rrect(&RRect::with_radii(Rect::new(l, t, r, b), radii), direction(dir)));
    Ok(())
}

fn as_rect(env: &Env, p: P, to: Ref) -> Result<bool, Thrown> {
    let Some(rect) = p.get().as_rect() else { return Ok(false) };
    write_rect_f(env, to, rect)?;
    Ok(true)
}

/// The platform gives `from` at 1 and `to` at 0, against its own documentation.
fn interpolate(_: &Env, from: P, to: P, t: f32, out: P) -> bool {
    let made = to.get().interpolate(&from.get(), t);
    let done = made.is_some();
    made.into_iter().for_each(|path| out.set(Arc::new(path)));
    done
}

fn op(_: &Env, a: P, b: P, op: i32, out: P) -> bool {
    let op = match op {
        0 => PathOp::Difference,
        1 => PathOp::Intersect,
        2 => PathOp::Union,
        3 => PathOp::Xor,
        _ => PathOp::ReverseDifference,
    };
    let made = Path::op(&a.get(), &b.get(), op);
    let done = made.is_some();
    made.into_iter().for_each(|path| out.set(Arc::new(path)));
    done
}

fn transform(_: &Env, p: P, m: M, to: Option<P>) {
    let made = Arc::new(p.get().transformed(&m.get()));
    to.unwrap_or(p).set(made);
}

fn register_path(reg: &mut Registry) {
    reg.class("android/graphics/Path")
        .method("nInit", "()J", |env: &Env| new(env, Path::new()))
        .method("nInit", "(J)J", |env: &Env, from: Option<P>| {
            Peer::new(env, PathPeer::new(from.map(|p| p.get()).unwrap_or_default()))
        })
        .method("nGetFinalizer", "()J", |env: &Env| Peer::<PathPeer>::finalizer(env))
        .method("nSet", "(JJ)V", |_: &Env, p: P, from: P| p.set(from.get()))
        .method("nReset", "(J)V", |_: &Env, p: P| p.change(Path::reset))
        .method("nRewind", "(J)V", |_: &Env, p: P| p.change(Path::rewind))
        .method("nIncReserve", "(JI)V", |_: &Env, _: P, _: i32| {})
        .method("nIsEmpty", "(J)Z", |_: &Env, p: P| p.get().is_empty())
        .method("nIsConvex", "(J)Z", |_: &Env, p: P| p.get().is_convex())
        .method("nIsRect", "(JLandroid/graphics/RectF;)Z", as_rect)
        .method("nGetFillType", "(J)I", |_: &Env, p: P| p.get().fill as i32)
        .method("nSetFillType", "(JI)V", |_: &Env, p: P, number: i32| {
            p.change(|p| {
                p.fill = match number {
                    1 => FillType::EvenOdd,
                    2 => FillType::InverseWinding,
                    3 => FillType::InverseEvenOdd,
                    _ => FillType::Winding,
                }
            });
        })
        .method("nGetGenerationID", "(J)I", |_: &Env, p: P| p.generation() as i32)
        .method("nComputeBounds", "(JLandroid/graphics/RectF;)V", |env: &Env, p: P, to: Ref| {
            write_rect_f(env, to, p.get().bounds())
        })
        .method("nApproximate", "(JF)[F", |env: &Env, p: P, error: f32| {
            env.new_array_from(&p.get().approximate(error))
        })
        .method("nIsInterpolatable", "(JJ)Z", |_: &Env, a: P, b: P| a.get().is_interpolatable(&b.get()))
        .method("nInterpolate", "(JJFJ)Z", interpolate)
        .method("nOp", "(JJIJ)Z", op)
        .method("nOffset", "(JFF)V", |_: &Env, p: P, x: f32, y: f32| p.change(|p| p.offset(x, y)))
        .method("nTransform", "(JJ)V", |env: &Env, p: P, m: M| transform(env, p, m, None))
        .method("nTransform", "(JJJ)V", transform)
        .method("nSetLastPoint", "(JFF)V", |_: &Env, p: P, x: f32, y: f32| {
            p.change(|p| p.set_last_point(pt(x, y)));
        });
}

fn register_verbs(reg: &mut Registry) {
    reg.class("android/graphics/Path")
        .method("nMoveTo", "(JFF)V", |_: &Env, p: P, x: f32, y: f32| {
            p.change(|p| _ = p.move_to(pt(x, y)));
        })
        .method("nRMoveTo", "(JFF)V", |_: &Env, p: P, x: f32, y: f32| {
            p.change(|p| _ = p.r_move_to(pt(x, y)));
        })
        .method("nLineTo", "(JFF)V", |_: &Env, p: P, x: f32, y: f32| {
            p.change(|p| _ = p.line_to(pt(x, y)));
        })
        .method("nRLineTo", "(JFF)V", |_: &Env, p: P, x: f32, y: f32| {
            p.change(|p| _ = p.r_line_to(pt(x, y)));
        })
        .method("nQuadTo", "(JFFFF)V", |_: &Env, p: P, a: f32, b: f32, x: f32, y: f32| {
            p.change(|p| _ = p.quad_to(pt(a, b), pt(x, y)));
        })
        .method("nRQuadTo", "(JFFFF)V", |_: &Env, p: P, a: f32, b: f32, x: f32, y: f32| {
            p.change(|p| _ = p.r_quad_to(pt(a, b), pt(x, y)));
        })
        .method("nConicTo", "(JFFFFF)V", |_: &Env, p: P, a: f32, b: f32, x: f32, y: f32, weight: f32| {
            p.change(|p| _ = p.conic_to(pt(a, b), pt(x, y), weight));
        })
        .method("nRConicTo", "(JFFFFF)V", |_: &Env, p: P, a: f32, b: f32, x: f32, y: f32, weight: f32| {
            p.change(|p| _ = p.r_conic_to(pt(a, b), pt(x, y), weight));
        })
        .method(
            "nCubicTo",
            "(JFFFFFF)V",
            |_: &Env, p: P, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32| {
                p.change(|p| _ = p.cubic_to(pt(a, b), pt(c, d), pt(x, y)));
            },
        )
        .method(
            "nRCubicTo",
            "(JFFFFFF)V",
            |_: &Env, p: P, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32| {
                p.change(|p| _ = p.r_cubic_to(pt(a, b), pt(c, d), pt(x, y)));
            },
        )
        .method("nClose", "(J)V", |_: &Env, p: P| p.change(|p| _ = p.close()));
}

fn register_shapes(reg: &mut Registry) {
    reg.class("android/graphics/Path")
        .method(
            "nArcTo",
            "(JFFFFFFZ)V",
            |_: &Env, p: P, l: f32, t: f32, r: f32, b: f32, start: f32, sweep: f32, moves: bool| {
                p.change(|p| p.arc_to(Rect::new(l, t, r, b), start, sweep, moves));
            },
        )
        .method(
            "nAddArc",
            "(JFFFFFF)V",
            |_: &Env, p: P, l: f32, t: f32, r: f32, b: f32, start: f32, sweep: f32| {
                p.change(|p| p.add_arc(Rect::new(l, t, r, b), start, sweep));
            },
        )
        .method("nAddRect", "(JFFFFI)V", |_: &Env, p: P, l: f32, t: f32, r: f32, b: f32, dir: i32| {
            p.change(|p| p.add_rect(Rect::new(l, t, r, b), direction(dir)));
        })
        .method("nAddOval", "(JFFFFI)V", |_: &Env, p: P, l: f32, t: f32, r: f32, b: f32, dir: i32| {
            p.change(|p| p.add_oval(Rect::new(l, t, r, b), direction(dir)));
        })
        .method("nAddCircle", "(JFFFI)V", |_: &Env, p: P, x: f32, y: f32, radius: f32, dir: i32| {
            p.change(|p| p.add_circle(pt(x, y), radius, direction(dir)));
        })
        .method(
            "nAddRoundRect",
            "(JFFFFFFI)V",
            |_: &Env, p: P, l: f32, t: f32, r: f32, b: f32, rx: f32, ry: f32, dir: i32| {
                p.change(|p| p.add_rrect(&RRect::new(Rect::new(l, t, r, b), rx, ry), direction(dir)));
            },
        )
        .method("nAddRoundRect", "(JFFFF[FI)V", add_round_rect)
        .method("nAddPath", "(JJ)V", |_: &Env, p: P, other: P| {
            let other = other.get();
            p.change(|p| p.add_path(&other, &Matrix::IDENTITY, false));
        })
        .method("nAddPath", "(JJFF)V", |_: &Env, p: P, other: P, x: f32, y: f32| {
            let other = other.get();
            p.change(|p| p.add_path(&other, &Matrix::translate(x, y), false));
        })
        .method("nAddPath", "(JJJ)V", |_: &Env, p: P, other: P, m: M| {
            let (other, m) = (other.get(), m.get());
            p.change(|p| p.add_path(&other, &m, false));
        });
}

/// `PathIterator`: goes through the verbs of a path as it was at the start.
struct Steps {
    path: Arc<Path>,
    at: Mutex<Place>,
}

/// Numbers of verbs, points and weights that are done.
#[derive(Clone, Copy, Default)]
struct Place {
    verb: usize,
    point: usize,
    weight: usize,
}

/// `PathIterator.VERB_DONE`.
const DONE: i32 = 6;

fn number(verb: Verb) -> i32 {
    match verb {
        Verb::Move => 0,
        Verb::Line => 1,
        Verb::Quad => 2,
        Verb::Conic => 3,
        Verb::Cubic => 4,
        Verb::Close => 5,
    }
}

fn peek(_: &Env, steps: Peer<Steps>) -> i32 {
    steps.path.verbs().get(steps.at.lock().verb).map_or(DONE, |v| number(*v))
}

impl Steps {
    /// The next verb with its points. A curve starts with the last point of the verb before it. A conic has its weight
    /// at 6.
    fn next(&self) -> (i32, [f32; 8], usize) {
        let mut at = self.at.lock();
        let mut out = [0.0; 8];
        let Some(verb) = self.path.verbs().get(at.verb).copied() else { return (DONE, out, 0) };
        let own = verb.points();
        let before = usize::from(!matches!(verb, Verb::Move | Verb::Close));
        let points = &self.path.points()[at.point - before..at.point + own];
        for (to, p) in out.as_chunks_mut::<2>().0.iter_mut().zip(points) {
            *to = [p.x, p.y];
        }
        let mut count = points.len() * 2;
        if verb == Verb::Conic {
            out[6] = self.path.weights()[at.weight];
            (at.weight, count) = (at.weight + 1, 7);
        }
        at.verb += 1;
        at.point += own;
        (number(verb), out, count)
    }
}

/// `to` is the address of an array of 8 floats that the iterator of Java keeps for itself.
fn next(_: &Env, steps: Peer<Steps>, to: i64) -> i32 {
    let (verb, points, count) = steps.next();
    if to != 0 {
        // SAFETY: the only caller is `PathIterator.next`, which passes the address of its own array of 8 floats. The array
        // cannot move and lives as long as the iterator, whose method is running.
        unsafe { std::ptr::copy_nonoverlapping(points.as_ptr(), to as usize as *mut f32, count) };
    }
    verb
}

fn register_iterator(reg: &mut Registry) {
    reg.class("android/graphics/PathIterator")
        .method("nCreate", "(J)J", |env: &Env, p: P| {
            Peer::new(env, Steps { path: p.get(), at: Mutex::default() })
        })
        .method("nGetFinalizer", "()J", |env: &Env| Peer::<Steps>::finalizer(env))
        .method("nPeek", "(J)I", peek)
        .method("nNext", "(JJ)I", next);
}

type Measure = Peer<Mutex<PathMeasure>>;

fn measure(path: Option<P>, closed: bool) -> PathMeasure {
    PathMeasure::new(&path.map(|p| p.get()).unwrap_or_default(), closed)
}

/// Writes the position and the direction at a distance. Both arrays can be null.
fn position(env: &Env, m: Measure, distance: f32, at: Ref, along: Ref) -> Result<bool, Thrown> {
    let Some((point, tangent)) = m.lock().position(distance) else { return Ok(false) };
    for (array, value) in [(at, point), (along, tangent)] {
        if let Some(array) = array.non_null() {
            env.array_range::<f32>(array, 0, 2)?.write(0, &[value.x, value.y]);
        }
    }
    Ok(true)
}

fn register_measure(reg: &mut Registry) {
    reg.class("android/graphics/PathMeasure")
        .method("native_create", "(JZ)J", |env: &Env, p: Option<P>, closed: bool| {
            Peer::new(env, Mutex::new(measure(p, closed)))
        })
        .method("native_destroy", "(J)V", |_: &Env, m: Measure| m.free())
        .method("native_setPath", "(JJZ)V", |_: &Env, m: Measure, p: Option<P>, closed: bool| {
            *m.lock() = measure(p, closed);
        })
        .method("native_getLength", "(J)F", |_: &Env, m: Measure| m.lock().length())
        .method("native_isClosed", "(J)Z", |_: &Env, m: Measure| m.lock().is_closed())
        .method("native_nextContour", "(J)Z", |_: &Env, m: Measure| m.lock().next_contour())
        .method("native_getPosTan", "(JF[F[F)Z", position)
        .method("native_getMatrix", "(JFJI)Z", |_: &Env, m: Measure, distance: f32, to: M, flags: i32| {
            let made = m.lock().matrix(distance, flags & 1 != 0, flags & 2 != 0);
            made.into_iter().for_each(|made| to.set(made));
            made.is_some()
        })
        .method(
            "native_getSegment",
            "(JFFJZ)Z",
            |_: &Env, m: Measure, start: f32, stop: f32, to: P, moves: bool| {
                to.change(|to| m.lock().segment(start, stop, to, moves))
            },
        );
}

pub(super) fn register(reg: &mut Registry) {
    register_path(reg);
    register_verbs(reg);
    register_shapes(reg);
    register_iterator(reg);
    register_measure(reg);
}
