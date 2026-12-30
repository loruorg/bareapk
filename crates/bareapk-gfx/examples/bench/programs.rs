//! A frosted background as apps draw it: a blur along both axes, then grain and a tint, each as a program.

use std::sync::Arc;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::color::Color;
use bareapk_gfx::filter::ImageFilter;
use bareapk_gfx::geom::Matrix;
use bareapk_gfx::shader::runtime::{Child, Kind, Program, RuntimeEffect, UniformKind};
use bareapk_gfx::shader::{Filter, Shader, TileMode};

use super::Result;

const BLUR: &str = "
    uniform shader content;
    uniform float radius;
    uniform float2 way;
    uniform float4 area;
    const half MOST = 150.0;

    half4 look(float2 at, bool inside) {
        return content.eval(inside ? clamp(at, area.xy + 0.5, area.zw - 0.5) : at);
    }

    half4 main(float2 p) {
        half r = floor(radius + 0.5);
        float sigma = max(radius / 2.0, 1.0);
        bool inside = all(greaterThanEqual(p, area.xy)) && all(lessThanEqual(p, area.zw));
        half4 sum = look(p, inside);
        float weights = 1.0;
        float k = exp(-0.5 / (sigma * sigma));
        float weight = k;
        float next = k * k * k;
        for (half i = 1.0; i < MOST; i += 2.0) {
            if (i < r) {
                float a = weight;
                weight *= next;
                next *= k * k;
                float b = weight;
                weight *= next;
                next *= k * k;
                float2 away = way * (i + b / (a + b));
                float2 at = p - away;
                if (at.x >= area.x && at.y >= area.y) {
                    sum += (a + b) * look(at, inside);
                    weights += a + b;
                }
                at = p + away;
                if (at.x <= area.z && at.y <= area.w) {
                    sum += (a + b) * look(at, inside);
                    weights += a + b;
                }
            } else {
                break;
            }
        }
        return sum / weights;
    }";

const TINT: &str = "
    uniform shader content;
    uniform shader grain;
    uniform float amount;
    layout(color) uniform half4 tint;

    half soft(half s, half sa, half d, half da) {
        if (2.0 * s <= sa) {
            half k = da == 0.0 ? 0.0 : d * d * (sa - 2.0 * s) / da;
            return k + (1.0 - da) * s + d * (1.0 + 2.0 * s - sa);
        }
        if (4.0 * d <= da) {
            half n = da == 0.0 ? 0.0 : d / da;
            half curve = ((16.0 * n - 12.0) * n + 4.0) * n;
            return d + (2.0 * s - sa) * da * (curve - n) + s * (1.0 - da);
        }
        return d + (2.0 * s - sa) * (sqrt(d * da) - d) + s * (1.0 - da);
    }

    half4 main(float2 p) {
        half4 d = content.eval(p);
        half4 s = grain.eval(p) * amount;
        half4 mixed = d.a == 0.0 ? s : half4(
            soft(s.r, s.a, d.r, d.a), soft(s.g, s.a, d.g, d.a), soft(s.b, s.a, d.b, d.a), s.a + d.a * (1.0 - s.a));
        return tint.rgb1 * tint.a + mixed * (1.0 - tint.a);
    }";

fn effect(text: &str) -> Result<RuntimeEffect> {
    Ok(RuntimeEffect::new(Arc::new(Program::compile(text, Kind::Shader)?)))
}

fn filter(effect: RuntimeEffect) -> ImageFilter {
    ImageFilter::Runtime { effect: Arc::new(effect), child: "content".into(), input: None }
}

/// The blur for a radius along both axes.
pub fn blur(radius: f32, width: f32, height: f32) -> Result<ImageFilter> {
    let along = |way: [f32; 2]| -> Result<Arc<ImageFilter>> {
        let mut e = effect(BLUR)?;
        for (name, values) in [("radius", &[radius][..]), ("way", &way), ("area", &[0.0, 0.0, width, height])]
        {
            e.set(name, UniformKind::Float, values).map_err(|e| format!("{name}: {e:?}"))?;
        }
        Ok(Arc::new(filter(e)))
    };
    Ok(ImageFilter::Chain { outer: along([0.0, 1.0])?, inner: along([1.0, 0.0])? })
}

pub fn tint(grain: Bitmap) -> Result<ImageFilter> {
    let mut e = effect(TINT)?;
    let tile = (TileMode::Repeat, TileMode::Repeat);
    let grain = Shader::Image { bitmap: grain, tile, filter: Filter::Linear, local: Matrix::IDENTITY };
    e.set_child("grain", Child::Shader(grain)).map_err(|e| format!("{e:?}"))?;
    e.set("amount", UniformKind::Float, &[0.15]).map_err(|e| format!("{e:?}"))?;
    let color = Color::from_argb(0x99fa_f8f0);
    let values = [color.r, color.g, color.b, color.a];
    e.set("tint", UniformKind::Color, &values).map_err(|e| format!("{e:?}"))?;
    Ok(filter(e))
}
