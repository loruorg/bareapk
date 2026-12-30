//! `Matrix` and `Camera`.

use bareapk_gfx::geom::{Camera, Matrix, ScaleToFit};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::canvas::CanvasPeer;
use super::peers::{MatrixPeer, floats_at, matrix, points, read_rect_f, write_rect_f};

type M = Peer<MatrixPeer>;

fn new(env: &Env, from: Option<M>) -> M {
    Peer::new(env, MatrixPeer::new(matrix(from).unwrap_or_default()))
}

fn map_points(
    env: &Env,
    m: M,
    to: Ref,
    to_start: i32,
    from: Ref,
    from_start: i32,
    count: i32,
    are_points: bool,
) -> Result<(), Thrown> {
    let m = m.get();
    let numbers = count.saturating_mul(2);
    let mut p = points(&floats_at(env, from, from_start, numbers)?);
    if are_points {
        m.map_points(&mut p);
    } else {
        p.iter_mut().for_each(|p| *p = m.map_vector(*p));
    }
    let out: Vec<f32> = p.iter().flat_map(|p| [p.x, p.y]).collect();
    env.array_range::<f32>(to, to_start, numbers)?.write(0, &out);
    Ok(())
}

fn map_rect(env: &Env, m: M, to: Ref, from: Ref) -> Result<bool, Thrown> {
    let m = m.get();
    write_rect_f(env, to, m.map_rect(&read_rect_f(env, from)?))?;
    Ok(m.rect_stays_rect())
}

fn rect_to_rect(env: &Env, m: M, from: Ref, to: Ref, fit: i32) -> Result<bool, Thrown> {
    let fit = match fit {
        0 => ScaleToFit::Fill,
        1 => ScaleToFit::Start,
        3 => ScaleToFit::End,
        _ => ScaleToFit::Center,
    };
    let made = Matrix::rect_to_rect(&read_rect_f(env, from)?, &read_rect_f(env, to)?, fit);
    m.set(made.unwrap_or_default());
    Ok(made.is_some())
}

fn poly_to_poly(
    env: &Env,
    m: M,
    from: Ref,
    from_start: i32,
    to: Ref,
    to_start: i32,
    count: i32,
) -> Result<bool, Thrown> {
    let numbers = count.saturating_mul(2);
    let from = points(&floats_at(env, from, from_start, numbers)?);
    let to = points(&floats_at(env, to, to_start, numbers)?);
    let made = Matrix::poly_to_poly(&from, &to);
    made.into_iter().for_each(|made| m.set(made));
    Ok(made.is_some())
}

fn get_values(env: &Env, m: M, to: Ref) -> Result<(), Thrown> {
    env.array_range::<f32>(to, 0, 9)?.write(0, &m.get().0);
    Ok(())
}

fn set_values(env: &Env, m: M, from: Ref) -> Result<(), Thrown> {
    let mut values = [0.0; 9];
    env.array_range::<f32>(from, 0, 9)?.read(0, &mut values);
    m.set(Matrix(values));
    Ok(())
}

fn invert(_: &Env, m: M, to: Option<M>) -> bool {
    let inverse = m.get().invert();
    if let (Some(to), Some(inverse)) = (to, inverse) {
        to.set(inverse);
    }
    inverse.is_some()
}

fn register_matrix(reg: &mut Registry) {
    reg.class("android/graphics/Matrix")
        .method("nCreate", "(J)J", new)
        .method("nGetNativeFinalizer", "()J", |env: &Env| Peer::<MatrixPeer>::finalizer(env))
        .method("nEquals", "(JJ)Z", |_: &Env, a: M, b: M| a.get() == b.get())
        .method("nIsAffine", "(J)Z", |_: &Env, m: M| m.get().is_affine())
        .method("nIsIdentity", "(J)Z", |_: &Env, m: M| m.get().is_identity())
        .method("nRectStaysRect", "(J)Z", |_: &Env, m: M| m.get().rect_stays_rect())
        .method("nReset", "(J)V", |_: &Env, m: M| m.set(Matrix::IDENTITY))
        .method("nSet", "(JJ)V", |_: &Env, m: M, from: Option<M>| m.set(matrix(from).unwrap_or_default()))
        .method("nGetValues", "(J[F)V", get_values)
        .method("nSetValues", "(J[F)V", set_values)
        .method("nInvert", "(JJ)Z", invert)
        .method("nMapPoints", "(J[FI[FIIZ)V", map_points)
        .method("nMapRadius", "(JF)F", |_: &Env, m: M, radius: f32| m.get().map_radius(radius))
        .method("nMapRect", "(JLandroid/graphics/RectF;Landroid/graphics/RectF;)Z", map_rect)
        .method("nSetRectToRect", "(JLandroid/graphics/RectF;Landroid/graphics/RectF;I)Z", rect_to_rect)
        .method("nSetPolyToPoly", "(J[FI[FII)Z", poly_to_poly)
        .method("nSetConcat", "(JJJ)V", |_: &Env, m: M, a: Option<M>, b: Option<M>| {
            m.set(matrix(a).unwrap_or_default().concat(&matrix(b).unwrap_or_default()));
        })
        .method("nPreConcat", "(JJ)V", |_: &Env, m: M, o: Option<M>| pre(&m, matrix(o).unwrap_or_default()))
        .method("nPostConcat", "(JJ)V", |_: &Env, m: M, o: Option<M>| {
            post(&m, matrix(o).unwrap_or_default())
        });
}

fn pre(m: &MatrixPeer, other: Matrix) {
    m.change(|own| own.concat(&other));
}

fn post(m: &MatrixPeer, other: Matrix) {
    m.change(|own| other.concat(&own));
}

/// `set`, `pre` and `post` of translation, scale, turn and skew.
fn register_changes(reg: &mut Registry) {
    reg.class("android/graphics/Matrix")
        .method("nSetTranslate", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| m.set(Matrix::translate(x, y)))
        .method("nPreTranslate", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| pre(&m, Matrix::translate(x, y)))
        .method("nPostTranslate", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| post(&m, Matrix::translate(x, y)))
        .method("nSetScale", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| m.set(Matrix::scale(x, y)))
        .method("nPreScale", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| pre(&m, Matrix::scale(x, y)))
        .method("nPostScale", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| post(&m, Matrix::scale(x, y)))
        .method("nSetScale", "(JFFFF)V", |_: &Env, m: M, x: f32, y: f32, px: f32, py: f32| {
            m.set(Matrix::scale(x, y).around(px, py));
        })
        .method("nPreScale", "(JFFFF)V", |_: &Env, m: M, x: f32, y: f32, px: f32, py: f32| {
            pre(&m, Matrix::scale(x, y).around(px, py));
        })
        .method("nPostScale", "(JFFFF)V", |_: &Env, m: M, x: f32, y: f32, px: f32, py: f32| {
            post(&m, Matrix::scale(x, y).around(px, py));
        })
        .method("nSetRotate", "(JF)V", |_: &Env, m: M, degrees: f32| m.set(Matrix::rotate(degrees)))
        .method("nPreRotate", "(JF)V", |_: &Env, m: M, degrees: f32| pre(&m, Matrix::rotate(degrees)))
        .method("nPostRotate", "(JF)V", |_: &Env, m: M, degrees: f32| post(&m, Matrix::rotate(degrees)))
        .method("nSetRotate", "(JFFF)V", |_: &Env, m: M, degrees: f32, px: f32, py: f32| {
            m.set(Matrix::rotate(degrees).around(px, py));
        })
        .method("nPreRotate", "(JFFF)V", |_: &Env, m: M, degrees: f32, px: f32, py: f32| {
            pre(&m, Matrix::rotate(degrees).around(px, py));
        })
        .method("nPostRotate", "(JFFF)V", |_: &Env, m: M, degrees: f32, px: f32, py: f32| {
            post(&m, Matrix::rotate(degrees).around(px, py));
        })
        .method("nSetSinCos", "(JFF)V", |_: &Env, m: M, sin: f32, cos: f32| m.set(Matrix::sin_cos(sin, cos)))
        .method("nSetSinCos", "(JFFFF)V", |_: &Env, m: M, sin: f32, cos: f32, px: f32, py: f32| {
            m.set(Matrix::sin_cos(sin, cos).around(px, py));
        })
        .method("nSetSkew", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| m.set(Matrix::skew(x, y)))
        .method("nPreSkew", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| pre(&m, Matrix::skew(x, y)))
        .method("nPostSkew", "(JFF)V", |_: &Env, m: M, x: f32, y: f32| post(&m, Matrix::skew(x, y)))
        .method("nSetSkew", "(JFFFF)V", |_: &Env, m: M, x: f32, y: f32, px: f32, py: f32| {
            m.set(Matrix::skew(x, y).around(px, py));
        })
        .method("nPreSkew", "(JFFFF)V", |_: &Env, m: M, x: f32, y: f32, px: f32, py: f32| {
            pre(&m, Matrix::skew(x, y).around(px, py));
        })
        .method("nPostSkew", "(JFFFF)V", |_: &Env, m: M, x: f32, y: f32, px: f32, py: f32| {
            post(&m, Matrix::skew(x, y).around(px, py));
        });
}

type CameraPeer = Mutex<Camera>;

/// The camera of a Java object, whose methods are not static.
fn camera(env: &Env, this: Ref) -> Result<Peer<CameraPeer>, Thrown> {
    let raw = env.field::<i64>(this, "native_instance")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the camera was freed"))
}

fn with(env: &Env, this: Ref, f: impl FnOnce(&mut Camera)) -> Result<(), Thrown> {
    f(&mut camera(env, this)?.lock());
    Ok(())
}

fn location(env: &Env, this: Ref, axis: usize) -> Result<f32, Thrown> {
    Ok(camera(env, this)?.lock().location()[axis])
}

fn register_camera(reg: &mut Registry) {
    reg.class("android/graphics/Camera")
        .method("nativeConstructor", "()V", |env: &Env, this: Ref| {
            env.set_field(this, "native_instance", Peer::new(env, CameraPeer::default()).raw())
        })
        .method("nativeDestructor", "()V", |env: &Env, this: Ref| {
            let raw = env.field::<i64>(this, "native_instance")?;
            env.free_peer(raw);
            env.set_field(this, "native_instance", 0i64)
        })
        .method("save", "()V", |env: &Env, this: Ref| with(env, this, Camera::save))
        .method("restore", "()V", |env: &Env, this: Ref| with(env, this, Camera::restore))
        .method("translate", "(FFF)V", |env: &Env, this: Ref, x: f32, y: f32, z: f32| {
            with(env, this, |c| c.translate(x, y, z))
        })
        .method("rotateX", "(F)V", |env: &Env, this: Ref, d: f32| with(env, this, |c| c.rotate_x(d)))
        .method("rotateY", "(F)V", |env: &Env, this: Ref, d: f32| with(env, this, |c| c.rotate_y(d)))
        .method("rotateZ", "(F)V", |env: &Env, this: Ref, d: f32| with(env, this, |c| c.rotate_z(d)))
        .method("rotate", "(FFF)V", |env: &Env, this: Ref, x: f32, y: f32, z: f32| {
            with(env, this, |c| {
                c.rotate_x(x);
                c.rotate_y(y);
                c.rotate_z(z);
            })
        })
        .method("setLocation", "(FFF)V", |env: &Env, this: Ref, x: f32, y: f32, z: f32| {
            with(env, this, |c| c.set_location(x, y, z))
        })
        .method("getLocationX", "()F", |env: &Env, this: Ref| location(env, this, 0))
        .method("getLocationY", "()F", |env: &Env, this: Ref| location(env, this, 1))
        .method("getLocationZ", "()F", |env: &Env, this: Ref| location(env, this, 2))
        .method("dotWithNormal", "(FFF)F", |env: &Env, this: Ref, x: f32, y: f32, z: f32| {
            Ok::<f32, Thrown>(camera(env, this)?.lock().dot_with_normal([x, y, z]))
        })
        .method("nativeGetMatrix", "(J)V", |env: &Env, this: Ref, to: M| {
            to.set(camera(env, this)?.lock().matrix());
            Ok::<(), Thrown>(())
        })
        .method("nativeApplyToCanvas", "(J)V", |env: &Env, this: Ref, canvas: Peer<CanvasPeer>| {
            let m = camera(env, this)?.lock().matrix();
            canvas.concat(&m);
            Ok::<(), Thrown>(())
        });
}

pub(super) fn register(reg: &mut Registry) {
    register_matrix(reg);
    register_changes(reg);
    register_camera(reg);
}
