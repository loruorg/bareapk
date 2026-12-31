//! The equations of blending that no card has a command for, such as `GL_OVERLAY`. The draw goes to a picture of its own.
//! After it, a rectangle mixes that picture with what the target had.

use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;

use super::tools::{make_program, rectangle, whole};
use super::{
    Attachment, Channel, Clear, Description, Device, Kind, OutOfMemory, Program, Raster, Rect, Sampled,
    SamplerState, Target, Texture,
};
use crate::pixels::format::{Base, Format};

/// The alpha of pixels that a draw has not reached.
const EMPTY: f32 = -2.0;

/// The mixture, with colors that are not multiplied by their alpha. The equations have the order that the names of
/// `layout(blend_support_...)` have.
const MIX: &str = "
uniform int equation;
float light(vec3 c) { return dot(c, vec3(0.30, 0.59, 0.11)); }
float least(vec3 c) { return min(min(c.r, c.g), c.b); }
float most(vec3 c) { return max(max(c.r, c.g), c.b); }
vec3 with_light(vec3 c, float to) {
    c += to - light(c);
    float l = light(c), low = least(c), high = most(c);
    if (low < 0.0) c = l + (c - l) * l / (l - low);
    if (high > 1.0) c = l + (c - l) * (1.0 - l) / (high - l);
    return c;
}
vec3 with_range(vec3 c, float to) {
    float range = most(c) - least(c);
    return range > 0.0 ? (c - least(c)) * to / range : vec3(0.0);
}
float one(float s, float d) {
    switch (equation) {
    case 0: return s * d;
    case 1: return s + d - s * d;
    case 2: return d <= 0.5 ? 2.0 * s * d : 1.0 - 2.0 * (1.0 - s) * (1.0 - d);
    case 3: return min(s, d);
    case 4: return max(s, d);
    case 5: return d <= 0.0 ? 0.0 : s < 1.0 ? min(1.0, d / (1.0 - s)) : 1.0;
    case 6: return d >= 1.0 ? 1.0 : s > 0.0 ? 1.0 - min(1.0, (1.0 - d) / s) : 0.0;
    case 7: return s <= 0.5 ? 2.0 * s * d : 1.0 - 2.0 * (1.0 - s) * (1.0 - d);
    case 8:
        if (s <= 0.5) return d - (1.0 - 2.0 * s) * d * (1.0 - d);
        if (d <= 0.25) return d + (2.0 * s - 1.0) * d * ((16.0 * d - 12.0) * d + 3.0);
        return d + (2.0 * s - 1.0) * (sqrt(d) - d);
    case 9: return abs(d - s);
    default: return s + d - 2.0 * s * d;
    }
}
vec3 mixed(vec3 s, vec3 d) {
    switch (equation) {
    case 11: return with_light(with_range(s, most(d) - least(d)), light(d));
    case 12: return with_light(with_range(d, most(s) - least(s)), light(d));
    case 13: return with_light(s, light(d));
    case 14: return with_light(d, light(s));
    default: return vec3(one(s.r, d.r), one(s.g, d.g), one(s.b, d.b));
    }
}";

/// Reads the pixel of a picture that lies below. Pictures with several samples have a program that runs once for each.
fn fetch(samples: bool, name: &str, layer: &str) -> String {
    if samples {
        format!("texelFetch({name}, ivec2(vec2(textureSize({name})) * at), gl_SampleID)")
    } else {
        format!("texelFetch({name}, ivec3(vec2(textureSize({name}, 0).xy) * at, {layer}), 0)")
    }
}

fn text(samples: bool, mixes: bool) -> String {
    let kind = if samples { "sampler2DMS" } else { "sampler2DArray" };
    let head = format!(
        "#version 310 es\n#extension GL_OES_sample_variables : require\nprecision highp float; precision highp int; precision highp sampler2DArray;\n\
         precision highp sampler2DMS;\nin vec2 at; uniform float layer; out vec4 c;\n\
         layout(binding = 0) uniform {kind} own; layout(binding = 1) uniform {kind} old;\n"
    );
    if !mixes {
        return format!("{head}void main() {{ c = {}; }}", fetch(samples, "own", "layer"));
    }
    let (own, old) = (fetch(samples, "own", "0"), fetch(samples, "old", "0"));
    format!(
        "{head}{MIX}\nvoid main() {{\n\
         vec4 s = {own}; if (s.a < -1.0) discard;\n\
         s = clamp(s, 0.0, 1.0); vec4 d = {old};\n\
         vec3 cs = s.a > 0.0 ? s.rgb / s.a : vec3(0.0), cd = d.a > 0.0 ? d.rgb / d.a : vec3(0.0);\n\
         float both = s.a * d.a, first = s.a * (1.0 - d.a), last = d.a * (1.0 - s.a);\n\
         c = vec4(mixed(cs, cd) * both + cs * first + cd * last, both + first + last); }}"
    )
}

/// The pictures for targets of one size.
struct Pictures {
    description: Description,
    /// What the draw makes, and what the target had before it.
    own: Arc<dyn Texture>,
    old: Arc<dyn Texture>,
}

#[derive(Default)]
pub struct Advanced {
    /// To copy the target and to mix, each for one sample and for several.
    programs: [OnceLock<Option<Arc<dyn Program>>>; 4],
    pictures: Mutex<Option<Pictures>>,
}

fn attachment(texture: &Arc<dyn Texture>) -> Attachment {
    Attachment { texture: texture.clone(), level: 0, layer: 0, layers: 1, base: Base::Rgba }
}

fn sampled(texture: &Arc<dyn Texture>, level: u32, order: [Channel; 4]) -> Sampled {
    Sampled {
        texture: Some(texture.clone()),
        first_level: level,
        levels: 1,
        named_levels: 1,
        order,
        stencil: false,
        skip_srgb: false,
        state: SamplerState::default(),
        texels: 0,
    }
}

impl Advanced {
    /// Gives up the pictures. The next draw makes them again.
    pub fn rest(&self) {
        *self.pictures.lock() = None;
    }

    fn program(&self, device: &dyn Device, samples: bool, mixes: bool) -> Option<Arc<dyn Program>> {
        let place = &self.programs[usize::from(samples) * 2 + usize::from(mixes)];
        place.get_or_init(|| make_program(device, &text(samples, mixes))).clone()
    }

    /// The target for a draw with such an equation. It has the depth and the stencil of the real one.
    pub fn begin(&self, device: &dyn Device, target: &Target, area: Rect) -> Result<Target, OutOfMemory> {
        let description = Description {
            kind: Kind::D2,
            format: Format::Rgba16Float,
            width: target.width,
            height: target.height,
            depth: 1,
            levels: 1,
            samples: target.samples,
            target: true,
            storage: false,
        };
        let mut pictures = self.pictures.lock();
        let own = match &*pictures {
            Some(p) if p.description == description => p.own.clone(),
            _ => {
                let made = || device.texture(description.clone());
                let (own, old) = (made()?, made()?);
                *pictures = Some(Pictures { description, own: own.clone(), old });
                own
            }
        };
        let colors = vec![Some(attachment(&own))];
        let own = Target { colors, number: super::next_target_number(), ..target.clone() };
        let mut clear = Clear { area, ..Clear::default() };
        clear.colors[0] = Some(([0.0, 0.0, 0.0, EMPTY].map(f32::to_bits), 15));
        device.clear(&own, &clear);
        Ok(own)
    }

    /// Puts what the draw made over the target.
    pub fn finish(&self, device: &dyn Device, target: &Target, equation: u32, mask: u8, area: Rect) {
        let pictures = self.pictures.lock();
        let (Some(p), Some(color)) = (&*pictures, target.colors.first().and_then(Option::as_ref)) else {
            return;
        };
        let samples = target.samples > 1;
        let programs = (self.program(device, samples, false), self.program(device, samples, true));
        let (Some(copy), Some(mix)) = programs else { return };
        let bare = |a: Attachment| Target {
            colors: vec![Some(a)],
            depth: None,
            stencil: None,
            number: super::next_target_number(),
            ..target.clone()
        };
        let place = [-1.0f32, -1.0, 1.0, 1.0].map(f32::to_bits);
        let from = [0.0f32, 0.0, 1.0, 1.0].map(f32::to_bits);
        let area = area.intersect(&whole(target));
        let layer = [(color.layer as f32).to_bits()];
        let values: [(&str, &[u32]); 4] =
            [("place", &place), ("from", &from), ("layer", &layer), ("equation", &[equation])];
        // The alpha of a color without one counts as 1.
        let order = if color.base == Base::Rgba {
            Channel::PLAIN
        } else {
            [Channel::R, Channel::G, Channel::B, Channel::One]
        };
        let old = bare(attachment(&p.old));
        let raster = Raster { depth_write: false, ..Raster::default() };
        let before = [sampled(&color.texture, color.level, order), sampled(&p.own, 0, Channel::PLAIN)];
        rectangle(
            device,
            &copy,
            &values,
            &before[..copy.linked().samplers.len()],
            &[],
            &old,
            &raster,
            area,
            0,
        );
        let mut raster = raster;
        raster.color_mask[0] = mask;
        let both = [sampled(&p.own, 0, Channel::PLAIN), sampled(&p.old, 0, Channel::PLAIN)];
        rectangle(device, &mix, &values, &both, &[], &bare(color.clone()), &raster, area, 0);
    }
}
