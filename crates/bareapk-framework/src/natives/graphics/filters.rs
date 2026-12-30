//! `ColorFilter`, `MaskFilter`, `PathEffect` and `RenderEffect` with their subclasses, and `ColorSpace.Rgb`.

use std::sync::Arc;

use bareapk_gfx::color::{Color, ColorFilter, ColorSpace, Transfer};
use bareapk_gfx::filter::{BlurStyle, ImageFilter, MaskFilter, sigma_of_radius};
use bareapk_gfx::geom::Rect;
use bareapk_gfx::path::{Path1DStyle, PathEffect};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::bitmap::BitmapPeer;
use super::peers::{
    ColorFilterPeer, EffectPeer, MaskFilterPeer, PathEffectPeer, PathPeer, ShaderPeer, SpacePeer, blend_mode,
    tile_mode,
};
use super::shader::Builder;

type Effect = Option<Peer<EffectPeer>>;

fn color_filter(env: &Env, filter: ColorFilter) -> Peer<ColorFilterPeer> {
    Peer::new(env, ColorFilterPeer(Arc::new(filter)))
}

fn blend_filter(env: &Env, color: i32, mode: i32) -> Peer<ColorFilterPeer> {
    color_filter(env, ColorFilter::Blend(Color::from_argb(color as u32), blend_mode(mode)))
}

fn matrix_filter(env: &Env, from: Ref) -> Result<Peer<ColorFilterPeer>, Thrown> {
    let mut m = [0.0; 20];
    env.array_range::<f32>(from, 0, 20)?.read(0, &mut m);
    // Java adds numbers from 0 to 255.
    m.iter_mut().skip(4).step_by(5).for_each(|v| *v /= 255.0);
    Ok(color_filter(env, ColorFilter::Matrix(m)))
}

fn register_color_filters(reg: &mut Registry) {
    reg.class("android/graphics/ColorFilter")
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<ColorFilterPeer>::finalizer(env));
    reg.class("android/graphics/PorterDuffColorFilter").method(
        "native_CreateBlendModeFilter",
        "(II)J",
        blend_filter,
    );
    reg.class("android/graphics/BlendModeColorFilter").method(
        "native_CreateBlendModeFilter",
        "(II)J",
        blend_filter,
    );
    reg.class("android/graphics/LightingColorFilter").method(
        "native_CreateLightingFilter",
        "(II)J",
        |env: &Env, mul: i32, add: i32| {
            let [mul, add] = [mul, add].map(|c| Color::from_argb(c as u32));
            color_filter(env, ColorFilter::Lighting { mul, add })
        },
    );
    reg.class("android/graphics/ColorMatrixColorFilter").method(
        "nativeColorMatrixFilter",
        "([F)J",
        matrix_filter,
    );
}

fn mask_filter(env: &Env, filter: MaskFilter) -> Peer<MaskFilterPeer> {
    Peer::new(env, MaskFilterPeer(Some(filter)))
}

fn blur(env: &Env, radius: f32, style: i32) -> Result<Peer<MaskFilterPeer>, Thrown> {
    let style = match style {
        1 => BlurStyle::Solid,
        2 => BlurStyle::Outer,
        3 => BlurStyle::Inner,
        _ => BlurStyle::Normal,
    };
    let made = MaskFilter::blur(radius, style);
    made.map(|f| mask_filter(env, f)).ok_or_else(|| env.throw_argument("the radius must be above 0"))
}

fn emboss(
    env: &Env,
    direction: Ref,
    ambient: f32,
    specular: f32,
    radius: f32,
) -> Result<Peer<MaskFilterPeer>, Thrown> {
    let mut to_light = [0.0; 3];
    env.array_range::<f32>(direction, 0, 3)?.read(0, &mut to_light);
    let made = MaskFilter::emboss(to_light, ambient, specular, radius);
    made.map(|f| mask_filter(env, f))
        .ok_or_else(|| env.throw_argument("the light has no direction or radius"))
}

fn table(env: &Env, from: Ref) -> Result<Peer<MaskFilterPeer>, Thrown> {
    let mut table = [0i8; 256];
    env.array_range::<i8>(from, 0, 256)?.read(0, &mut table);
    Ok(mask_filter(env, MaskFilter::Table(Arc::new(table.map(|v| v as u8)))))
}

fn register_mask_filters(reg: &mut Registry) {
    reg.class("android/graphics/MaskFilter")
        .method("nativeDestructor", "(J)V", |env: &Env, raw: i64| _ = env.free_peer(raw));
    reg.class("android/graphics/BlurMaskFilter").method("nativeConstructor", "(FI)J", blur);
    reg.class("android/graphics/EmbossMaskFilter").method("nativeConstructor", "([FFFF)J", emboss);
    reg.class("android/graphics/TableMaskFilter")
        .method("nativeNewTable", "([B)J", table)
        .method("nativeNewClip", "(II)J", |env: &Env, min: i32, max: i32| {
            mask_filter(env, MaskFilter::clip(min.clamp(0, 255) as u8, max.clamp(0, 255) as u8))
        })
        .method("nativeNewGamma", "(F)J", |env: &Env, exponent: f32| {
            mask_filter(env, MaskFilter::gamma(exponent))
        });
}

fn path_effect(env: &Env, effect: Option<PathEffect>) -> Peer<PathEffectPeer> {
    Peer::new(env, PathEffectPeer(effect.map(Arc::new)))
}

/// Two effects in one. Where one of them changes nothing, the other is left.
fn two_effects(
    env: &Env,
    a: Peer<PathEffectPeer>,
    b: Peer<PathEffectPeer>,
    join: impl FnOnce(Arc<PathEffect>, Arc<PathEffect>) -> PathEffect,
) -> Peer<PathEffectPeer> {
    match (a.0.clone(), b.0.clone()) {
        (Some(a), Some(b)) => path_effect(env, Some(join(a, b))),
        (one, other) => Peer::new(env, PathEffectPeer(one.or(other))),
    }
}

fn register_path_effects(reg: &mut Registry) {
    type E = Peer<PathEffectPeer>;
    reg.class("android/graphics/PathEffect")
        .method("nativeDestructor", "(J)V", |env: &Env, raw: i64| _ = env.free_peer(raw));
    reg.class("android/graphics/DashPathEffect").method(
        "nativeCreate",
        "([FF)J",
        |env: &Env, intervals: Ref, phase: f32| {
            let intervals = env.read_array::<f32>(intervals)?;
            Ok::<E, Thrown>(path_effect(env, PathEffect::dash(&intervals, phase)))
        },
    );
    reg.class("android/graphics/CornerPathEffect").method(
        "nativeCreate",
        "(F)J",
        |env: &Env, radius: f32| path_effect(env, (radius > 0.0).then_some(PathEffect::Corner { radius })),
    );
    reg.class("android/graphics/DiscretePathEffect").method(
        "nativeCreate",
        "(FF)J",
        |env: &Env, length: f32, deviation: f32| {
            let real = length > 1.0 / 4096.0 && deviation.is_finite();
            path_effect(env, real.then_some(PathEffect::Discrete { length, deviation }))
        },
    );
    reg.class("android/graphics/PathDashPathEffect").method(
        "nativeCreate",
        "(JFFI)J",
        |env: &Env, shape: Peer<PathPeer>, advance: f32, phase: f32, style: i32| {
            let style = match style {
                1 => Path1DStyle::Rotate,
                2 => Path1DStyle::Morph,
                _ => Path1DStyle::Translate,
            };
            let shape = shape.get();
            let real = advance > 0.0 && phase.is_finite() && !shape.is_empty();
            path_effect(env, real.then_some(PathEffect::Stamp { shape, advance, phase, style }))
        },
    );
    reg.class("android/graphics/ComposePathEffect").method(
        "nativeCreate",
        "(JJ)J",
        |env: &Env, outer: E, inner: E| {
            two_effects(env, outer, inner, |outer, inner| PathEffect::Compose { outer, inner })
        },
    );
    reg.class("android/graphics/SumPathEffect")
        .method("nativeCreate", "(JJ)J", |env: &Env, a: E, b: E| two_effects(env, a, b, PathEffect::Sum));
}

fn effect(env: &Env, filter: ImageFilter) -> Peer<EffectPeer> {
    Peer::new(env, EffectPeer(Arc::new(filter)))
}

fn input(effect: Effect) -> Option<Arc<ImageFilter>> {
    effect.map(|e| e.0.clone())
}

fn bitmap_effect(
    env: &Env,
    bitmap: Peer<BitmapPeer>,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    dl: f32,
    dt: f32,
    dr: f32,
    db: f32,
) -> Result<Peer<EffectPeer>, Thrown> {
    let (src, dst) = (Rect::new(l, t, r, b), Rect::new(dl, dt, dr, db));
    Ok(effect(env, ImageFilter::Bitmap { bitmap: bitmap.live(env)?, src, dst }))
}

fn register_render_effects(reg: &mut Registry) {
    reg.class("android/graphics/RenderEffect")
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<EffectPeer>::finalizer(env))
        .method("nativeCreateOffsetEffect", "(FFJ)J", |env: &Env, dx: f32, dy: f32, from: Effect| {
            effect(env, ImageFilter::Offset { dx, dy, input: input(from) })
        })
        .method("nativeCreateBlurEffect", "(FFJI)J", |env: &Env, x: f32, y: f32, from: Effect, edge: i32| {
            let (sigma_x, sigma_y) = (sigma_of_radius(x), sigma_of_radius(y));
            effect(env, ImageFilter::Blur { sigma_x, sigma_y, edge: tile_mode(edge), input: input(from) })
        })
        .method("nativeCreateBitmapEffect", "(JFFFFFFFF)J", bitmap_effect)
        .method(
            "nativeCreateColorFilterEffect",
            "(JJ)J",
            |env: &Env, filter: Peer<ColorFilterPeer>, from: Effect| {
                effect(env, ImageFilter::Color { filter: filter.0.clone(), input: input(from) })
            },
        )
        .method("nativeCreateBlendModeEffect", "(JJI)J", |env: &Env, dst: Effect, src: Effect, mode: i32| {
            effect(env, ImageFilter::Blend { mode: blend_mode(mode), dst: input(dst), src: input(src) })
        })
        .method(
            "nativeCreateChainEffect",
            "(JJ)J",
            |env: &Env, outer: Peer<EffectPeer>, inner: Peer<EffectPeer>| {
                effect(env, ImageFilter::Chain { outer: outer.0.clone(), inner: inner.0.clone() })
            },
        )
        .method("nativeCreateShaderEffect", "(J)J", |env: &Env, shader: Peer<ShaderPeer>| {
            effect(env, ImageFilter::Shader(shader.0.clone()))
        })
        .method(
            "nativeCreateRuntimeShaderEffect",
            "(JLjava/lang/String;)J",
            |env: &Env, from: Peer<Builder>, child: String| {
                let program = Arc::new(from.lock().clone());
                if !program.program().children().iter().any(|c| c.0 == child) {
                    return Err(env.throw_argument(&format!("unable to find shader named {child}")));
                }
                Ok(effect(env, ImageFilter::Runtime { effect: program, child, input: None }))
            },
        );
}

fn color_space(
    env: &Env,
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
    g: f32,
    xyz: Ref,
) -> Result<Peer<SpacePeer>, Thrown> {
    let mut m = [0.0; 9];
    env.array_range::<f32>(xyz, 0, 9)?.read(0, &mut m);
    // Java has the columns first.
    let to_xyz = std::array::from_fn(|i| m[i % 3 * 3 + i / 3]);
    Ok(Peer::new(env, SpacePeer(ColorSpace { transfer: Transfer { g, a, b, c, d, e, f }, to_xyz }.settled())))
}

pub(super) fn register(reg: &mut Registry) {
    register_color_filters(reg);
    register_mask_filters(reg);
    register_path_effects(reg);
    register_render_effects(reg);
    reg.class("android/graphics/ColorSpace$Rgb").method("nativeCreate", "(FFFFFFF[F)J", color_space).method(
        "nativeGetNativeFinalizer",
        "()J",
        |env: &Env| Peer::<SpacePeer>::finalizer(env),
    );
}
