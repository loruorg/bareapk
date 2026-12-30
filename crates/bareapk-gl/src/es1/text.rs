//! The text of the shaders for a combination of settings.

use std::fmt::Write;

use super::{Environment, UNITS};
use crate::device::Compare;
use crate::gl;
use crate::pixels::format::Base;

/// What decides about the text.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    /// None without lights, else one bit for each light that is on.
    pub lights: Option<u8>,
    pub two_sides: bool,
    pub color_material: bool,
    pub normalize: bool,
    pub flat: bool,
    pub fog: Option<u32>,
    pub alpha: Option<Compare>,
    /// Units with a texture, and which components it has.
    pub units: [Option<(Environment, Base)>; UNITS],
    pub points: bool,
    pub round_points: bool,
    pub planes: u8,
}

pub const UNIFORMS: &str = "uniform mat4 projection;\nuniform mat4 model;\nuniform vec4 normals[3];\n\
    uniform mat4 texture_matrix[4];\nuniform vec4 scene;\nuniform vec4 emission;\nuniform vec4 ambient;\n\
    uniform vec4 diffuse;\nuniform vec4 specular;\nuniform float shininess;\nuniform vec4 light_ambient[8];\n\
    uniform vec4 light_diffuse[8];\nuniform vec4 light_specular[8];\nuniform vec4 light_position[8];\n\
    uniform vec4 light_direction[8];\nuniform vec4 light_attenuation[8];\nuniform vec4 point;\n\
    uniform vec4 point_attenuation;\nuniform vec4 planes[6];\nuniform vec4 fog;\nuniform vec4 fog_color;\n\
    uniform float reference;\nuniform vec4 environment[4];\n";

pub fn vertex(k: &Key) -> String {
    let mut s = format!(
        "#version 300 es\nprecision highp float;\n{UNIFORMS}\
         layout(location = 0) in vec4 at;\nlayout(location = 1) in vec4 color;\n\
         layout(location = 2) in vec3 normal;\nlayout(location = 3) in float size;\n"
    );
    let flat = if k.flat { "flat " } else { "" };
    let _ = writeln!(s, "{flat}out vec4 front;");
    if k.two_sides {
        let _ = writeln!(s, "{flat}out vec4 back;");
    }
    s += "out vec4 eye;\n";
    for (i, unit) in k.units.iter().enumerate() {
        if unit.is_some() {
            let _ = writeln!(s, "layout(location = {}) in vec4 texture{i};\nout vec4 coordinate{i};", 4 + i);
        }
    }
    if let Some(lights) = k.lights {
        let (ambient, diffuse) = if k.color_material { ("color", "color") } else { ("ambient", "diffuse") };
        let _ = write!(
            s,
            "vec4 lit(vec3 n, vec3 p) {{\nvec3 c = emission.rgb + scene.rgb * {ambient}.rgb;\n\
             vec3 l; float d; float a; float k; vec3 h;\n"
        );
        for i in (0..8).filter(|i| lights >> i & 1 != 0) {
            let _ = write!(
                s,
                "if (light_position[{i}].w == 0.0) {{ l = normalize(light_position[{i}].xyz); a = 1.0; }} else {{\n\
                 l = light_position[{i}].xyz / light_position[{i}].w - p; d = length(l); l /= d;\n\
                 a = 1.0 / (light_attenuation[{i}].x + light_attenuation[{i}].y * d + light_attenuation[{i}].z * d * d);\n\
                 if (light_attenuation[{i}].w > -1.0) {{ k = dot(-l, normalize(light_direction[{i}].xyz));\n\
                 a *= k < light_attenuation[{i}].w ? 0.0 : pow(max(k, 0.0), light_direction[{i}].w); }} }}\n\
                 k = max(dot(n, l), 0.0);\n\
                 c += a * (light_ambient[{i}].rgb * {ambient}.rgb + k * light_diffuse[{i}].rgb * {diffuse}.rgb);\n\
                 if (k > 0.0) {{ h = normalize(l + vec3(0.0, 0.0, 1.0)); k = max(dot(n, h), 0.0);\n\
                 c += a * (shininess == 0.0 ? 1.0 : pow(k, shininess)) * light_specular[{i}].rgb * specular.rgb; }}\n"
            );
        }
        let _ = write!(s, "return clamp(vec4(c, {diffuse}.a), 0.0, 1.0);\n}}\n");
    }
    s += "void main() {\neye = model * at;\ngl_Position = projection * eye;\n";
    if k.lights.is_some() {
        s += "vec3 n = normals[0].xyz * normal.x + normals[1].xyz * normal.y + normals[2].xyz * normal.z;\n";
        if k.normalize {
            s += "n = normalize(n);\n";
        }
        s += "front = lit(n, eye.xyz / eye.w);\n";
        if k.two_sides {
            s += "back = lit(-n, eye.xyz / eye.w);\n";
        }
    } else {
        s += "front = clamp(color, 0.0, 1.0);\n";
        if k.two_sides {
            s += "back = front;\n";
        }
    }
    for (i, unit) in k.units.iter().enumerate() {
        if unit.is_some() {
            let _ = writeln!(s, "coordinate{i} = texture_matrix[{i}] * texture{i};");
        }
    }
    if k.points {
        s += "float far = length(eye.xyz);\n\
            float wide = size * inversesqrt(max(dot(point_attenuation.xyz, vec3(1.0, far, far * far)), 1e-9));\n\
            gl_PointSize = clamp(wide, max(point.x, 1.0), point.y);\n";
    }
    s + "}\n"
}

/// A source of a unit that joins colors, with its operand.
fn argument(i: usize, source: u32, operand: u32, alpha: bool) -> String {
    let value = match source {
        gl::TEXTURE => "t".to_owned(),
        gl::CONSTANT => format!("environment[{i}]"),
        gl::PRIMARY_COLOR => "first".to_owned(),
        _ => "c".to_owned(),
    };
    match (operand, alpha) {
        (gl::ONE_MINUS_SRC_COLOR, false) => format!("(1.0 - {value}.rgb)"),
        (gl::SRC_ALPHA, false) => format!("vec3({value}.a)"),
        (gl::ONE_MINUS_SRC_ALPHA, false) => format!("vec3(1.0 - {value}.a)"),
        (gl::ONE_MINUS_SRC_ALPHA, true) => format!("(1.0 - {value}.a)"),
        (_, true) => format!("{value}.a"),
        _ => format!("{value}.rgb"),
    }
}

/// The function of a unit that joins colors.
fn combined(i: usize, e: &Environment, alpha: bool) -> String {
    let (function, sources, operands) = e.combine[usize::from(alpha)];
    let a: Vec<String> = (0..3).map(|n| argument(i, sources[n], operands[n], alpha)).collect();
    match function {
        gl::REPLACE => a[0].clone(),
        gl::ADD => format!("{} + {}", a[0], a[1]),
        gl::ADD_SIGNED => format!("{} + {} - 0.5", a[0], a[1]),
        gl::INTERPOLATE => format!("mix({}, {}, {})", a[1], a[0], a[2]),
        gl::SUBTRACT => format!("{} - {}", a[0], a[1]),
        gl::DOT3_RGB | gl::DOT3_RGBA => format!("vec3(4.0 * dot({} - 0.5, {} - 0.5))", a[0], a[1]),
        _ => format!("{} * {}", a[0], a[1]),
    }
}

/// Joins the color `c` with the texel `t`.
fn join(i: usize, e: &Environment, base: Base) -> String {
    let (has_color, has_alpha) =
        (base != Base::Alpha, matches!(base, Base::Alpha | Base::Rgba | Base::LuminanceAlpha));
    let (color, alpha) = match e.mode {
        gl::REPLACE => ("t.rgb".to_owned(), "t.a"),
        gl::DECAL => ("mix(c.rgb, t.rgb, t.a)".to_owned(), "c.a"),
        gl::BLEND => (format!("mix(c.rgb, environment[{i}].rgb, t.rgb)"), "c.a * t.a"),
        gl::ADD => ("c.rgb + t.rgb".to_owned(), "c.a * t.a"),
        gl::COMBINE => {
            let (color, alpha) = (combined(i, e, false), combined(i, e, true));
            let dot = e.combine[0].0 == gl::DOT3_RGBA;
            let alpha = if dot { "j.r".to_owned() } else { format!("({alpha}) * {}.0", e.scale[1]) };
            return format!(
                "{{ vec3 j = ({color}) * {}.0; c = clamp(vec4(j, {alpha}), 0.0, 1.0); }}\n",
                e.scale[0]
            );
        }
        _ => ("c.rgb * t.rgb".to_owned(), "c.a * t.a"),
    };
    let color = if has_color { color } else { "c.rgb".to_owned() };
    let alpha = if has_alpha { alpha } else { "c.a" };
    format!("c = clamp(vec4({color}, {alpha}), 0.0, 1.0);\n")
}

pub fn fragment(k: &Key) -> String {
    let external = k.units.iter().flatten().any(|(e, _)| e.external);
    let mut s = "#version 300 es\n".to_owned();
    if external {
        s += "#extension GL_OES_EGL_image_external_essl3 : require\n";
    }
    s += "precision highp float;\n";
    s += UNIFORMS;
    let flat = if k.flat { "flat " } else { "" };
    let _ = writeln!(s, "{flat}in vec4 front;");
    if k.two_sides {
        let _ = writeln!(s, "{flat}in vec4 back;");
    }
    s += "in vec4 eye;\nlayout(location = 0) out vec4 result;\n";
    for (i, unit) in k.units.iter().enumerate() {
        let Some((e, _)) = unit else { continue };
        let sampler = if e.cube {
            "samplerCube"
        } else if e.external {
            "samplerExternalOES"
        } else {
            "sampler2D"
        };
        let _ = writeln!(s, "in vec4 coordinate{i};\nuniform {sampler} map{i};");
    }
    s += "void main() {\n";
    for i in (0..6).filter(|i| k.planes >> i & 1 != 0) {
        let _ = writeln!(s, "if (dot(planes[{i}], eye) < 0.0) discard;");
    }
    if k.points && k.round_points {
        s += "if (distance(gl_PointCoord, vec2(0.5)) > 0.5) discard;\n";
    }
    s += if k.two_sides { "vec4 first = gl_FrontFacing ? front : back;\n" } else { "vec4 first = front;\n" };
    s += "vec4 c = first;\nvec4 t;\n";
    for (i, unit) in k.units.iter().enumerate() {
        let Some((e, base)) = unit else { continue };
        let _ = if e.cube {
            writeln!(s, "t = texture(map{i}, coordinate{i}.xyz);")
        } else if k.points && e.replaces {
            writeln!(s, "t = texture(map{i}, gl_PointCoord);")
        } else {
            writeln!(s, "t = textureProj(map{i}, coordinate{i});")
        };
        s += &join(i, e, *base);
    }
    if let Some(mode) = k.fog {
        // `fog` has density, start and end.
        s += match mode {
            gl::LINEAR => "float f = (fog.z - abs(eye.z)) / (fog.z - fog.y);\n",
            gl::EXP2 => "float f = exp(-fog.x * fog.x * eye.z * eye.z);\n",
            _ => "float f = exp(-fog.x * abs(eye.z));\n",
        };
        s += "c.rgb = mix(fog_color.rgb, c.rgb, clamp(f, 0.0, 1.0));\n";
    }
    if let Some(compare) = k.alpha {
        let fails = match compare {
            Compare::Never => "true",
            Compare::Less => "c.a >= reference",
            Compare::Equal => "c.a != reference",
            Compare::LessEqual => "c.a > reference",
            Compare::Greater => "c.a <= reference",
            Compare::NotEqual => "c.a == reference",
            Compare::GreaterEqual => "c.a < reference",
            Compare::Always => "false",
        };
        let _ = writeln!(s, "if ({fails}) discard;");
    }
    s + "result = c;\n}\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glsl::{Stage, compile};

    #[test]
    fn all_settings_make_shaders() {
        let plain = Key {
            lights: None,
            two_sides: false,
            color_material: false,
            normalize: false,
            flat: false,
            fog: None,
            alpha: None,
            units: [None; UNITS],
            points: false,
            round_points: false,
            planes: 0,
        };
        let mut keys = vec![plain.clone()];
        for mode in [gl::MODULATE, gl::REPLACE, gl::DECAL, gl::BLEND, gl::ADD, gl::COMBINE] {
            for base in [Base::Rgba, Base::Alpha, Base::Rgb] {
                let mut key = plain.clone();
                key.units[1] = Some((Environment { mode, ..Environment::default() }, base));
                key.units[2] = Some((Environment { cube: true, ..Environment::default() }, base));
                keys.push(key);
            }
        }
        for function in [gl::ADD_SIGNED, gl::INTERPOLATE, gl::SUBTRACT, gl::DOT3_RGB, gl::DOT3_RGBA] {
            let mut e = Environment { mode: gl::COMBINE, replaces: true, ..Environment::default() };
            (e.combine[0].0, e.scale) = (function, [2, 4]);
            let mut key = Key { points: true, round_points: true, ..plain.clone() };
            key.units[0] = Some((e, Base::Rgba));
            keys.push(key);
        }
        for fog in [gl::LINEAR, gl::EXP, gl::EXP2] {
            keys.push(Key {
                lights: Some(0x81),
                two_sides: fog != gl::EXP,
                color_material: fog == gl::EXP,
                normalize: true,
                flat: fog == gl::EXP2,
                fog: Some(fog),
                alpha: Some(Compare::Greater),
                planes: 3,
                ..plain.clone()
            });
        }
        for key in keys {
            for (text, stage) in [(vertex(&key), Stage::Vertex), (fragment(&key), Stage::Fragment)] {
                if let Err(e) = compile(&text, stage, 320) {
                    panic!("{e}\n{text}");
                }
            }
        }
    }
}
