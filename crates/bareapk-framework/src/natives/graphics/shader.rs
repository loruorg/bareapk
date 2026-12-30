//! `Shader` and its subclasses: gradients, bitmaps, two shaders in one, and AGSL programs.

use std::sync::Arc;

use bareapk_gfx::color::{Color, ColorSpace};
use bareapk_gfx::geom::{Matrix, pt};
use bareapk_gfx::shader::gradient::{Gradient, GradientKind};
use bareapk_gfx::shader::runtime::{Child, Kind, Program, RuntimeEffect, SetError, UniformKind};
use bareapk_gfx::shader::{Filter, Shader};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::bitmap::BitmapPeer;
use super::peers::{MatrixPeer, ShaderPeer, SpacePeer, blend_mode, color, matrix, tile_mode};

type S = Peer<ShaderPeer>;
type M = Option<Peer<MatrixPeer>>;
type Space = Option<Peer<SpacePeer>>;
/// The builder behind a `RuntimeShader`.
pub(super) type Builder = Mutex<RuntimeEffect>;

fn new(env: &Env, shader: Shader) -> S {
    Peer::new(env, ShaderPeer(Arc::new(shader)))
}

fn gradient(
    env: &Env,
    kind: GradientKind,
    local: M,
    colors: Ref,
    positions: Ref,
    tile: i32,
    space: Space,
) -> Result<S, Thrown> {
    let colors: Vec<Color> = env.read_array::<i64>(colors)?.into_iter().map(color).collect();
    let positions = positions.non_null().map(|p| env.read_array::<f32>(p)).transpose()?.unwrap_or_default();
    let space = space.map_or(ColorSpace::SRGB, |s| s.0);
    let made = Gradient::new(kind, &colors, &positions, space, tile_mode(tile));
    let made = made.ok_or_else(|| env.throw_argument("color and position arrays must be of equal length"))?;
    Ok(new(env, Shader::Gradient(Arc::new(made), matrix(local).unwrap_or_default())))
}

fn linear(
    env: &Env,
    _this: Ref,
    local: M,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    colors: Ref,
    positions: Ref,
    tile: i32,
    space: Space,
) -> Result<S, Thrown> {
    let kind = GradientKind::Linear { from: pt(x0, y0), to: pt(x1, y1) };
    gradient(env, kind, local, colors, positions, tile, space)
}

fn radial(
    env: &Env,
    local: M,
    x0: f32,
    y0: f32,
    r0: f32,
    x1: f32,
    y1: f32,
    r1: f32,
    colors: Ref,
    positions: Ref,
    tile: i32,
    space: Space,
) -> Result<S, Thrown> {
    if r0 < 0.0 || r1 < 0.0 {
        return Err(env.throw_argument("the radius of a gradient is negative"));
    }
    let (start, end) = (pt(x0, y0), pt(x1, y1));
    let kind = if start == end && r0 == 0.0 {
        GradientKind::Radial { center: end, radius: r1 }
    } else {
        GradientKind::Focal { start, start_radius: r0, end, end_radius: r1 }
    };
    gradient(env, kind, local, colors, positions, tile, space)
}

fn sweep(
    env: &Env,
    local: M,
    x: f32,
    y: f32,
    colors: Ref,
    positions: Ref,
    space: Space,
) -> Result<S, Thrown> {
    gradient(env, GradientKind::Sweep { center: pt(x, y) }, local, colors, positions, 0, space)
}

fn bitmap(
    env: &Env,
    local: M,
    bitmap: Option<Peer<BitmapPeer>>,
    x: i32,
    y: i32,
    filter: Filter,
) -> Result<S, Thrown> {
    let local = matrix(local).unwrap_or_default();
    let Some(bitmap) = bitmap.and_then(|b| b.get()) else {
        return Ok(new(env, Shader::Color(Color::TRANSPARENT, ColorSpace::SRGB)));
    };
    Ok(new(env, Shader::Image { bitmap, tile: (tile_mode(x), tile_mode(y)), filter, local }))
}

fn compose(env: &Env, local: M, dst: S, src: S, mode: i32) -> S {
    let local = matrix(local).unwrap_or_default();
    new(env, Shader::Compose { dst: dst.0.clone(), src: src.0.clone(), mode: blend_mode(mode), local })
}

fn builder(env: &Env, text: String) -> Result<Peer<Builder>, Thrown> {
    let program = Program::compile(&text, Kind::Shader).map_err(|e| env.throw_argument(&e.to_string()))?;
    Ok(Peer::new(env, Mutex::new(RuntimeEffect::new(Arc::new(program)))))
}

/// Sets a uniform if its kind fits, and says otherwise which method the app should use. `own` is the kind that the program
/// declares.
pub(super) fn check_uniform(
    env: &Env,
    own: Option<UniformKind>,
    name: &str,
    kind: UniformKind,
    values: &[f32],
    set: impl FnOnce() -> Result<(), SetError>,
) -> Result<(), Thrown> {
    let text = match (own, kind) {
        (None, _) => format!("unable to find uniform named {name}"),
        (Some(UniformKind::Float | UniformKind::Int), UniformKind::Color) => {
            format!("attempting to set a color uniform using the non-color specific APIs: {name}")
        }
        (Some(UniformKind::Color), UniformKind::Float) => {
            format!("attempting to set a non-color uniform using the setColorUniform APIs: {name}")
        }
        (Some(UniformKind::Int), UniformKind::Float) => {
            format!("attempting to set a int uniform using the setUniform APIs: {name}")
        }
        (Some(UniformKind::Float | UniformKind::Color), UniformKind::Int) => {
            format!("attempting to set a non-int uniform using the setIntUniform APIs: {name}")
        }
        _ => match set() {
            Ok(()) => return Ok(()),
            Err(SetError::WrongCount { wanted }) => format!(
                "mismatch in byte size for uniform [expected: {} actual: {}]",
                wanted * 4,
                values.len() * 4
            ),
            Err(_) => format!("the uniform {name} does not take these values"),
        },
    };
    Err(env.throw_argument(&text))
}

/// Sets a uniform, or throws what the platform throws.
pub(super) fn set_uniform(
    env: &Env,
    effect: &mut RuntimeEffect,
    name: &str,
    kind: UniformKind,
    values: &[f32],
) -> Result<(), Thrown> {
    let own = effect.program().uniform(name).map(|u| u.kind);
    check_uniform(env, own, name, kind, values, || effect.set(name, kind, values))
}

fn count_of(count: i32) -> usize {
    count.clamp(0, 4) as usize
}

fn set_floats(
    env: &Env,
    to: Peer<Builder>,
    name: String,
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    count: i32,
) -> Result<(), Thrown> {
    set_uniform(env, &mut to.lock(), &name, UniformKind::Float, &[a, b, c, d][..count_of(count)])
}

fn set_ints(
    env: &Env,
    to: Peer<Builder>,
    name: String,
    a: i32,
    b: i32,
    c: i32,
    d: i32,
    count: i32,
) -> Result<(), Thrown> {
    let values = [a, b, c, d].map(|v| v as f32);
    set_uniform(env, &mut to.lock(), &name, UniformKind::Int, &values[..count_of(count)])
}

fn set_float_array(
    env: &Env,
    to: Peer<Builder>,
    name: String,
    values: Ref,
    color: bool,
) -> Result<(), Thrown> {
    let values = env.read_array::<f32>(values)?;
    let kind = if color { UniformKind::Color } else { UniformKind::Float };
    set_uniform(env, &mut to.lock(), &name, kind, &values)
}

fn set_int_array(env: &Env, to: Peer<Builder>, name: String, values: Ref) -> Result<(), Thrown> {
    let values: Vec<f32> = env.read_array::<i32>(values)?.into_iter().map(|v| v as f32).collect();
    set_uniform(env, &mut to.lock(), &name, UniformKind::Int, &values)
}

fn set_child(env: &Env, to: Peer<Builder>, name: String, shader: S) -> Result<(), Thrown> {
    let set = to.lock().set_child(&name, Child::Shader((*shader.0).clone()));
    set.map_err(|_| env.throw_argument(&format!("unable to find shader named {name}")))
}

fn register_runtime(reg: &mut Registry) {
    reg.class("android/graphics/RuntimeShader")
        .method("nativeCreateBuilder", "(Ljava/lang/String;)J", builder)
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<Builder>::finalizer(env))
        .method("nativeCreateShader", "(JJ)J", |env: &Env, from: Peer<Builder>, local: M| {
            let effect = Arc::new(from.lock().clone());
            new(env, Shader::Runtime(effect, matrix(local).unwrap_or(Matrix::IDENTITY)))
        })
        .method("nativeUpdateShader", "(JLjava/lang/String;J)V", set_child)
        .method("nativeUpdateUniforms", "(JLjava/lang/String;FFFFI)V", set_floats)
        .method("nativeUpdateUniforms", "(JLjava/lang/String;IIIII)V", set_ints)
        .method("nativeUpdateUniforms", "(JLjava/lang/String;[FZ)V", set_float_array)
        .method("nativeUpdateUniforms", "(JLjava/lang/String;[I)V", set_int_array);
}

/// `Color.RGBToHSV`: the hue in degrees, then saturation and value from 0 to 1.
fn to_hsv(red: i32, green: i32, blue: i32) -> [f32; 3] {
    let [r, g, b] = [red, green, blue].map(|v| f32::from(v as u8));
    let (low, high) = (r.min(g).min(b), r.max(g).max(b));
    let (delta, value) = (high - low, high / 255.0);
    if delta == 0.0 {
        return [0.0, 0.0, value];
    }
    let hue = if r == high {
        (g - b) / delta
    } else if g == high {
        2.0 + (b - r) / delta
    } else {
        4.0 + (r - g) / delta
    };
    let hue = hue * 60.0;
    [if hue < 0.0 { hue + 360.0 } else { hue }, delta / high, value]
}

fn from_hsv(alpha: i32, [hue, saturation, value]: [f32; 3]) -> i32 {
    let (s, v) = (saturation.clamp(0.0, 1.0), value.clamp(0.0, 1.0));
    let byte = |v: f32| (v * 255.0 + 0.5).floor() as u8;
    let full = byte(v);
    let (r, g, b) = if s <= 1.0 / 4096.0 {
        (full, full, full)
    } else {
        let sixth = if (0.0..360.0).contains(&hue) { hue / 60.0 } else { 0.0 };
        let part = sixth.fract();
        let (p, q, t) = (byte((1.0 - s) * v), byte((1.0 - s * part) * v), byte((1.0 - s * (1.0 - part)) * v));
        match sixth as i32 {
            0 => (full, t, p),
            1 => (q, full, p),
            2 => (p, full, t),
            3 => (p, q, full),
            4 => (t, p, full),
            _ => (full, p, q),
        }
    };
    i32::from_be_bytes([alpha as u8, r, g, b])
}

fn register_colors(reg: &mut Registry) {
    reg.class("android/graphics/Color")
        .method("nativeRGBToHSV", "(III[F)V", |env: &Env, r: i32, g: i32, b: i32, to: Ref| {
            env.array_range::<f32>(to, 0, 3)?.write(0, &to_hsv(r, g, b));
            Ok::<(), Thrown>(())
        })
        .method("nativeHSVToColor", "(I[F)I", |env: &Env, alpha: i32, from: Ref| {
            let mut hsv = [0.0; 3];
            env.array_range::<f32>(from, 0, 3)?.read(0, &mut hsv);
            Ok::<i32, Thrown>(from_hsv(alpha, hsv))
        });
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/Shader")
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<ShaderPeer>::finalizer(env));
    reg.class("android/graphics/LinearGradient").method("nativeCreate", "(JFFFF[J[FIJ)J", linear);
    reg.class("android/graphics/RadialGradient").method("nativeCreate", "(JFFFFFF[J[FIJ)J", radial);
    reg.class("android/graphics/SweepGradient").method("nativeCreate", "(JFF[J[FJ)J", sweep);
    reg.class("android/graphics/ComposeShader").method("nativeCreate", "(JJJI)J", compose);
    reg.class("android/graphics/BitmapShader")
        .method(
            "nativeCreate",
            "(JJIIZZ)J",
            |env: &Env, m: M, b: Option<Peer<BitmapPeer>>, x: i32, y: i32, smooth: bool, _direct: bool| {
                bitmap(env, m, b, x, y, if smooth { Filter::Linear } else { Filter::Nearest })
            },
        )
        .method(
            "nativeCreateWithMaxAniso",
            "(JJIIIZ)J",
            |env: &Env, m: M, b: Option<Peer<BitmapPeer>>, x: i32, y: i32, _most: i32, _direct: bool| {
                bitmap(env, m, b, x, y, Filter::Linear)
            },
        );
    register_runtime(reg);
    register_colors(reg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hue_and_back() {
        assert_eq!(to_hsv(255, 0, 0), [0.0, 1.0, 1.0]);
        assert_eq!(to_hsv(0, 0, 255), [240.0, 1.0, 1.0]);
        assert_eq!(to_hsv(128, 128, 128)[..2], [0.0, 0.0]);
        for color in [0xff12_3456u32, 0x80fe_dcba, 0x0000_ff00, 0xffff_ff01] {
            let [a, r, g, b] = color.to_be_bytes().map(i32::from);
            assert_eq!(from_hsv(a, to_hsv(r, g, b)) as u32, color, "{color:08x}");
        }
        assert_eq!(from_hsv(255, [400.0, 2.0, 1.0]) as u32, 0xffff_0000);
    }
}
