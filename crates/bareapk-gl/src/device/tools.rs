//! Draws with shaders of our own, for what a graphics card has no command for: scaled copies, clears of a part, smaller
//! levels, and depth from memory.

use std::sync::{Arc, OnceLock};

use super::{
    Attachment, Attribute, Blend, BlendFactor, Blit, Channel, Clear, Compare, Device, Draw, Filter, Kind,
    Program, Range, Raster, Rect, Resources, Sampled, SamplerState, StencilOp, StencilSide, Target, Texture,
    Topology, Vertices, Wrap,
};
use crate::glsl::link::{Wishes, link};
use crate::glsl::{Stage, compile};
use crate::pixels::format::{Base, Class};

/// The corners of a rectangle, and where they lie in the source.
pub(super) const VERTEX: &str = "#version 310 es
uniform vec4 place;
uniform vec4 from;
uniform float depth;
out vec2 at;
void main() {
    vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    at = mix(from.xy, from.zw, corner);
    gl_Position = vec4(mix(place.xy, place.zw, corner), depth, 1.0);
}";

/// The ways to use a picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kernel {
    FillFloat,
    FillInt,
    FillUint,
    CopyFloat,
    CopyInt,
    CopyUint,
    CopyFloatSamples,
    CopyIntSamples,
    CopyUintSamples,
    CopyDepth,
    CopyDepthSamples,
    CopyStencil,
    CopyStencilSamples,
    /// Depth from numbers.
    MakeDepth,
    /// The middle of the texels above.
    Halve,
    HalveDeep,
    /// A picture with a transparency for all of it. The second number is 1 when the picture itself has none.
    Show,
    /// A picture in another size, in one direction. The first number has the texels for each pixel of the target, and the second is
    /// 1 for the way from above to below. `bareapk_gfx::scale` has the same curve.
    Scale,
    /// Texels into a buffer. Each pixel of the target stands for four by four of them.
    Pack,
}

const COUNT: usize = 19;

impl Kernel {
    fn text(self) -> String {
        let array = "layout(binding = 0) uniform highp sampler2DArray t; uniform float layer;";
        // Several samples have no filter. Colors are their middle, and other numbers are the first one.
        let samples = |kind: &str| format!("layout(binding = 0) uniform highp {kind}sampler2DMS t;");
        let (globals, body) = match self {
            Self::FillFloat => ("uniform vec4 value; out vec4 c;".into(), "c = value;"),
            Self::FillInt => ("uniform ivec4 value; out ivec4 c;".into(), "c = value;"),
            Self::FillUint => ("uniform uvec4 value; out uvec4 c;".into(), "c = value;"),
            Self::CopyFloat => (format!("{array} out vec4 c;"), "c = textureLod(t, vec3(at, layer), 0.0);"),
            Self::CopyInt => (
                format!("{} out ivec4 c;", array.replace("sampler2DArray", "isampler2DArray")),
                "c = texelFetch(t, ivec3(vec2(textureSize(t, 0).xy) * at, layer), 0);",
            ),
            Self::CopyUint => (
                format!("{} out uvec4 c;", array.replace("sampler2DArray", "usampler2DArray")),
                "c = texelFetch(t, ivec3(vec2(textureSize(t, 0).xy) * at, layer), 0);",
            ),
            Self::CopyFloatSamples => (
                format!("{} out vec4 c;", samples("")),
                "ivec2 p = ivec2(vec2(textureSize(t)) * at); c = (texelFetch(t, p, 0) + texelFetch(t, p, 1) \
                 + texelFetch(t, p, 2) + texelFetch(t, p, 3)) * 0.25;",
            ),
            Self::CopyIntSamples => (
                format!("{} out ivec4 c;", samples("i")),
                "c = texelFetch(t, ivec2(vec2(textureSize(t)) * at), 0);",
            ),
            Self::CopyUintSamples => (
                format!("{} out uvec4 c;", samples("u")),
                "c = texelFetch(t, ivec2(vec2(textureSize(t)) * at), 0);",
            ),
            Self::CopyDepth | Self::MakeDepth => (
                array.into(),
                "gl_FragDepth = texelFetch(t, ivec3(vec2(textureSize(t, 0).xy) * at, layer), 0).r;",
            ),
            Self::CopyDepthSamples => {
                (samples(""), "gl_FragDepth = texelFetch(t, ivec2(vec2(textureSize(t)) * at), 0).r;")
            }
            Self::CopyStencil => (
                format!("{} uniform uint bit;", array.replace("sampler2DArray", "usampler2DArray")),
                "if ((texelFetch(t, ivec3(vec2(textureSize(t, 0).xy) * at, layer), 0).r & bit) == 0u) discard;",
            ),
            Self::CopyStencilSamples => (
                format!("{} uniform uint bit;", samples("u")),
                "if ((texelFetch(t, ivec2(vec2(textureSize(t)) * at), 0).r & bit) == 0u) discard;",
            ),
            Self::Halve => (format!("{array} out vec4 c;"), "c = textureLod(t, vec3(at, layer), 0.0);"),
            Self::Show => (
                format!("{array} uniform vec4 value; out vec4 c;"),
                "vec4 p = textureLod(t, vec3(at, layer), 0.0); p.a = max(p.a, value.y); c = p * value.x;",
            ),
            Self::Scale => (
                format!(
                    "{array} uniform vec4 value; out vec4 c;
                    float cubic(float x) {{
                        x = abs(x);
                        if (x < 1.0) return (1.5 * x - 2.5) * x * x + 1.0;
                        return x < 2.0 ? ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0 : 0.0;
                    }}"
                ),
                "vec2 size = vec2(textureSize(t, 0).xy), here = at * size;
                bool down = value.y > 0.5;
                float middle = down ? here.y : here.x, last = (down ? size.y : size.x) - 1.0;
                float width = max(value.x, 1.0), first = floor(middle - 2.0 * width - 0.5) + 1.0, all = 0.0;
                vec4 sum = vec4(0.0);
                for (int i = 0; i < int(ceil(4.0 * width)); i++) {
                    float pixel = first + float(i), weight = cubic((pixel + 0.5 - middle) / width);
                    int p = int(clamp(pixel, 0.0, last));
                    ivec2 place = down ? ivec2(int(here.x), p) : ivec2(p, int(here.y));
                    sum += weight * texelFetch(t, ivec3(place, int(layer)), 0);
                    all += weight;
                }
                c = sum / all;",
            ),
            Self::Pack => (
                format!(
                    "{array} layout(std430, binding = 0) writeonly buffer Out {{ uint texels[]; }}; out vec4 c;"
                ),
                "ivec2 size = textureSize(t, 0).xy, first = ivec2(gl_FragCoord.xy) * 4;
                for (int i = 0; i < 16; i++) {
                    ivec2 p = first + ivec2(i & 3, i >> 2);
                    if (p.x < size.x && p.y < size.y)
                        texels[p.y * size.x + p.x] = packUnorm4x8(texelFetch(t, ivec3(p, layer), 0));
                }
                c = vec4(0.0);",
            ),
            Self::HalveDeep => (
                "layout(binding = 0) uniform highp sampler3D t; uniform float layer; out vec4 c;".into(),
                "c = textureLod(t, vec3(at, layer), 0.0);",
            ),
        };
        format!(
            "#version 310 es\nprecision highp float; precision highp int;\nin vec2 at;\n{globals}\nvoid main() {{ {body} }}"
        )
    }

    /// What the program gets from its sampler.
    fn is_stencil(self) -> bool {
        matches!(self, Self::CopyStencil | Self::CopyStencilSamples)
    }
}

/// One layer of one level.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub texture: &'a Arc<dyn Texture>,
    pub level: u32,
    pub layer: u32,
    /// The alpha of the texture has no meaning and counts as 1.
    pub opaque: bool,
}

/// The programs, which are made when they are needed.
#[derive(Default)]
pub struct Tools {
    programs: [OnceLock<Option<Arc<dyn Program>>>; COUNT],
}

/// One draw with a tool.
struct Job<'a> {
    kernel: Kernel,
    source: Option<(Source<'a>, Filter)>,
    /// Two corners from -1 to 1, and those in the source from 0 to 1.
    place: [f32; 4],
    from: [f32; 4],
    depth: f32,
    value: [u32; 4],
    bit: u32,
    /// The layer of the source as a number for the shader.
    layer: f32,
    /// Buffers that the shader writes.
    storage: &'a [Range],
}

impl Default for Job<'_> {
    fn default() -> Self {
        Self {
            kernel: Kernel::FillFloat,
            source: None,
            place: [-1.0, -1.0, 1.0, 1.0],
            from: [0.0, 0.0, 1.0, 1.0],
            depth: 0.0,
            value: [0; 4],
            bit: 0,
            layer: 0.0,
            storage: &[],
        }
    }
}

pub(super) fn whole(target: &Target) -> Rect {
    Rect::new(0, 0, target.width as i32, target.height as i32)
}

/// A program that draws a rectangle with this fragment shader.
pub(super) fn make_program(device: &dyn Device, fragment: &str) -> Option<Arc<dyn Program>> {
    let one = |text: &str, stage| compile(text, stage, 320).map(Arc::new);
    let shaders = [one(VERTEX, Stage::Vertex), one(fragment, Stage::Fragment)];
    let shaders = shaders.into_iter().collect::<Result<Vec<_>, _>>().ok()?;
    let linked = link(shaders, &Wishes::default()).ok()?;
    device.program(Arc::new(linked)).ok()
}

/// Draws a rectangle with a program of [`make_program`].
#[allow(clippy::too_many_arguments)] // They have nothing in common.
pub(super) fn rectangle(
    device: &dyn Device,
    program: &Arc<dyn Program>,
    values: &[(&str, &[u32])],
    samplers: &[Sampled],
    storage: &[Range],
    target: &Target,
    raster: &Raster,
    scissor: Rect,
    reference: u8,
) {
    let linked = program.linked();
    let mut uniforms = vec![0u8; linked.uniform_size as usize];
    for (name, words) in values {
        let Some(u) = linked.uniforms.iter().find(|u| u.name == *name) else { continue };
        for (i, w) in words.iter().enumerate() {
            let at = u.offset as usize + 4 * i;
            if let Some(to) = uniforms.get_mut(at..at + 4) {
                to.copy_from_slice(&w.to_le_bytes());
            }
        }
    }
    let attributes: [Option<Attribute<'_>>; 0] = [];
    let draw = Draw {
        target,
        resources: Resources {
            program,
            uniforms: &uniforms,
            uniforms_number: 0,
            blocks: &[],
            storage,
            counters: &[],
            samplers,
            images: &[],
        },
        attributes: &attributes,
        topology: Topology::TriangleStrip,
        vertices: Vertices::Plain { first: 0, count: 4 },
        restart: false,
        instances: 1,
        raster,
        viewport: whole(target),
        depth_range: (0.0, 1.0),
        scissor,
        blend_color: [0.0; 4],
        stencil_reference: [reference; 2],
        line_width: 1.0,
        layer: None,
        capture: None,
        made: None,
        counter: None,
    };
    // A tool that fails leaves the pictures as they are. The device has noted why.
    let _ = device.draw(&draw);
}

impl Tools {
    fn program(&self, device: &dyn Device, kernel: Kernel) -> Option<Arc<dyn Program>> {
        self.programs[kernel as usize].get_or_init(|| make_program(device, &kernel.text())).clone()
    }

    fn run(
        &self,
        device: &dyn Device,
        target: &Target,
        raster: &Raster,
        scissor: Rect,
        reference: u8,
        job: &Job<'_>,
    ) {
        let scissor = scissor.intersect(&whole(target));
        if scissor.is_empty() {
            return;
        }
        let Some(program) = self.program(device, job.kernel) else { return };
        let values: [(&str, &[u32]); 6] = [
            ("place", &job.place.map(f32::to_bits)),
            ("from", &job.from.map(f32::to_bits)),
            ("depth", &[job.depth.to_bits()]),
            ("value", &job.value),
            ("layer", &[job.layer.to_bits()]),
            ("bit", &[job.bit]),
        ];
        let samplers: Vec<Sampled> = job
            .source
            .iter()
            .map(|(s, filter)| Sampled {
                texture: Some(s.texture.clone()),
                first_level: s.level,
                levels: 1,
                named_levels: 1,
                order: if s.opaque {
                    [Channel::R, Channel::G, Channel::B, Channel::One]
                } else {
                    Channel::PLAIN
                },
                stencil: job.kernel.is_stencil(),
                skip_srgb: false,
                state: SamplerState {
                    magnify: *filter,
                    minify: *filter,
                    levels: None,
                    wrap: [Wrap::Clamp; 3],
                    ..SamplerState::default()
                },
                texels: 0,
            })
            .collect();
        rectangle(device, &program, &values, &samplers, job.storage, target, raster, scissor, reference);
    }

    /// Clears a part of a target, or some components.
    pub fn clear(&self, device: &dyn Device, target: &Target, clear: &Clear) {
        let depth_stencil = clear.depth.is_some() || clear.stencil.is_some();
        let nothing = Raster { color_mask: [0; 8], depth_write: false, ..Raster::default() };
        if depth_stencil {
            let side = StencilSide {
                write_mask: clear.stencil.map_or(0, |s| s.1),
                pass: StencilOp::Replace,
                ..StencilSide::default()
            };
            let raster = Raster {
                depth: Some(Compare::Always),
                depth_write: clear.depth.is_some(),
                stencil: clear.stencil.map(|_| [side; 2]),
                ..nothing.clone()
            };
            let depth = clear.depth.unwrap_or(0.0) * 2.0 - 1.0;
            let job = Job { depth, ..Job::default() };
            self.run(device, target, &raster, clear.area, clear.stencil.map_or(0, |s| s.0), &job);
        }
        for (i, color) in clear.colors.iter().enumerate() {
            let Some((value, mask)) = color else { continue };
            let Some(attachment) = target.colors.get(i).cloned().flatten() else { continue };
            let kernel = match attachment.texture.description().format.class() {
                Class::Int => Kernel::FillInt,
                Class::Uint => Kernel::FillUint,
                _ => Kernel::FillFloat,
            };
            // Each color has a type of its own, so each one is drawn alone.
            let one = Target {
                colors: vec![Some(attachment)],
                depth: None,
                stencil: None,
                number: super::next_target_number(),
                ..target.clone()
            };
            let mut raster = nothing.clone();
            raster.color_mask[0] = *mask;
            self.run(device, &one, &raster, clear.area, 0, &Job { kernel, value: *value, ..Job::default() });
        }
    }

    pub fn blit(&self, device: &dyn Device, b: &Blit<'_>) {
        let (w, h) = (b.to.width as f32, b.to.height as f32);
        let [x0, y0, x1, y1] = b.place.map(|v| v as f32);
        let place = [x0 / w * 2.0 - 1.0, y0 / h * 2.0 - 1.0, x1 / w * 2.0 - 1.0, y1 / h * 2.0 - 1.0];
        let (sw, sh) = (b.from.width as f32, b.from.height as f32);
        let [x0, y0, x1, y1] = b.source.map(|v| v as f32);
        let from = [x0 / sw, y0 / sh, x1 / sw, y1 / sh];
        // Pixels whose source lies outside stay as they are.
        let scissor = b.scissor.intersect(&inside(b));
        let samples = b.from.samples > 1;
        let nothing = Raster { color_mask: [0; 8], depth_write: false, ..Raster::default() };
        let layer = |a: &Attachment| if a.texture.description().samples > 1 { 0.0 } else { a.layer as f32 };
        if b.colors != 0
            && let Some(source) = b.from.colors.get(b.color).and_then(Option::as_ref)
        {
            let kernel = match (source.texture.description().format.class(), samples) {
                (Class::Int, false) => Kernel::CopyInt,
                (Class::Int, true) => Kernel::CopyIntSamples,
                (Class::Uint, false) => Kernel::CopyUint,
                (Class::Uint, true) => Kernel::CopyUintSamples,
                (_, false) => Kernel::CopyFloat,
                (_, true) => Kernel::CopyFloatSamples,
            };
            let filter = if b.smooth { Filter::Linear } else { Filter::Nearest };
            for (i, to) in b.to.colors.iter().enumerate() {
                let Some(to) = to.clone().filter(|_| b.colors >> i & 1 != 0) else { continue };
                let one = Target {
                    colors: vec![Some(to)],
                    depth: None,
                    stencil: None,
                    number: super::next_target_number(),
                    ..b.to.clone()
                };
                let mut raster = nothing.clone();
                raster.color_mask[0] = 15;
                let opaque = source.base == Base::Rgb;
                let of =
                    Source { texture: &source.texture, level: source.level, layer: source.layer, opaque };
                let job = Job {
                    kernel,
                    source: Some((of, filter)),
                    place,
                    from,
                    layer: layer(source),
                    ..Job::default()
                };
                self.run(device, &one, &raster, scissor, 0, &job);
            }
        }
        let bare = Target { colors: Vec::new(), number: super::next_target_number(), ..b.to.clone() };
        if b.depth
            && let Some(source) = &b.from.depth
        {
            let of =
                Source { texture: &source.texture, level: source.level, layer: source.layer, opaque: false };
            let kernel = if samples { Kernel::CopyDepthSamples } else { Kernel::CopyDepth };
            let raster = Raster { depth: Some(Compare::Always), depth_write: true, ..nothing.clone() };
            let source = Some((of, Filter::Nearest));
            let job = Job { kernel, source, place, from, layer: of.layer as f32, ..Job::default() };
            self.run(device, &bare, &raster, scissor, 0, &job);
        }
        if b.stencil
            && let Some(source) = &b.from.stencil
        {
            // No shader can write the stencil, so each bit is a draw that leaves out some pixels.
            let clear = Clear { stencil: Some((0, 255)), area: scissor, ..Clear::default() };
            self.clear(device, &bare, &clear);
            let of =
                Source { texture: &source.texture, level: source.level, layer: source.layer, opaque: false };
            let kernel = if samples { Kernel::CopyStencilSamples } else { Kernel::CopyStencil };
            for bit in 0..8 {
                let side =
                    StencilSide { write_mask: 1 << bit, pass: StencilOp::Replace, ..StencilSide::default() };
                let raster = Raster { stencil: Some([side; 2]), ..nothing.clone() };
                let source = Some((of, Filter::Nearest));
                let layer = of.layer as f32;
                let job = Job { kernel, source, place, from, layer, bit: 1 << bit, ..Job::default() };
                self.run(device, &bare, &raster, scissor, 255, &job);
            }
        }
    }

    /// Puts a picture over what a target has. Its colors are multiplied by its transparency. `from` has two corners in the
    /// picture from 0 to 1, and `place` two in the target from -1 to 1.
    pub fn show(&self, device: &dyn Device, target: &Target, p: &Shown<'_>, place: [f32; 4], scissor: Rect) {
        let filter = if p.smooth { Filter::Linear } else { Filter::Nearest };
        let job = Job {
            kernel: Kernel::Show,
            source: Some((Source { texture: p.picture, level: 0, layer: 0, opaque: false }, filter)),
            place,
            from: p.from,
            value: [p.alpha, f32::from(u8::from(p.opaque)), 0.0, 0.0].map(f32::to_bits),
            ..Job::default()
        };
        self.run(device, target, &over(), scissor, 0, &job);
    }

    /// Draws a picture in another size along one direction. `texels` are those of the picture for each pixel of the target along it.
    /// The colors can lie a little below 0 and above 1.
    pub fn scale(
        &self,
        device: &dyn Device,
        target: &Target,
        p: &Shown<'_>,
        place: [f32; 4],
        (down, texels): (bool, f32),
        scissor: Rect,
    ) {
        let source = Source { texture: p.picture, level: 0, layer: 0, opaque: p.opaque };
        let job = Job {
            kernel: Kernel::Scale,
            source: Some((source, Filter::Nearest)),
            place,
            from: p.from,
            value: [texels, f32::from(u8::from(down)), 0.0, 0.0].map(f32::to_bits),
            ..Job::default()
        };
        self.run(device, target, &Raster { depth_write: false, ..Raster::default() }, scissor, 0, &job);
    }

    /// Writes the texels of a picture into a buffer, row after row without gaps. A quarter of the width and the height is enough
    /// for the target, whose own pixels stay as they are.
    pub fn pack(&self, device: &dyn Device, target: &Target, picture: &Arc<dyn Texture>, to: &Range) {
        let source = Source { texture: picture, level: 0, layer: 0, opaque: false };
        let storage = std::slice::from_ref(to);
        let source = Some((source, Filter::Nearest));
        let job = Job { kernel: Kernel::Pack, source, storage, ..Job::default() };
        let raster = Raster { color_mask: [0; 8], ..Raster::default() };
        self.run(device, target, &raster, whole(target), 0, &job);
    }

    /// Makes a part of a target darker. 1 is black.
    pub fn darken(&self, device: &dyn Device, target: &Target, by: f32, scissor: Rect) {
        let value = [0.0, 0.0, 0.0, by].map(f32::to_bits);
        let job = Job { kernel: Kernel::FillFloat, value, ..Job::default() };
        self.run(device, target, &over(), scissor, 0, &job);
    }

    /// Draws depth from a picture with one number for each pixel.
    pub fn write_depth(
        &self,
        device: &dyn Device,
        from: Source<'_>,
        to: &Attachment,
        at: [u32; 2],
        size: [u32; 3],
    ) {
        let level = to.texture.description().size(to.level);
        let target = Target {
            depth: Some(to.clone()),
            stencil: to.texture.description().format.has_stencil().then(|| to.clone()),
            width: level[0],
            height: level[1],
            samples: 1,
            number: super::next_target_number(),
            ..Target::default()
        };
        let raster = Raster { depth: Some(Compare::Always), color_mask: [0; 8], ..Raster::default() };
        let (w, h) = (level[0] as f32, level[1] as f32);
        let corner = |x: u32, y: u32| [x as f32 / w * 2.0 - 1.0, y as f32 / h * 2.0 - 1.0];
        let ([x0, y0], [x1, y1]) = (corner(at[0], at[1]), corner(at[0] + size[0], at[1] + size[1]));
        let area = Rect::new(at[0] as i32, at[1] as i32, size[0] as i32, size[1] as i32);
        let job = Job {
            kernel: Kernel::MakeDepth,
            source: Some((from, Filter::Nearest)),
            place: [x0, y0, x1, y1],
            layer: from.layer as f32,
            ..Job::default()
        };
        self.run(device, &target, &raster, area, 0, &job);
    }

    /// Makes one layer of a smaller level.
    pub fn halve(
        &self,
        device: &dyn Device,
        from: Source<'_>,
        to: &Attachment,
        size: [u32; 3],
        before: [u32; 3],
    ) {
        let target = Target {
            colors: vec![Some(to.clone())],
            width: size[0],
            height: size[1],
            samples: 1,
            number: super::next_target_number(),
            ..Target::default()
        };
        let deep = from.texture.description().kind == Kind::D3;
        // Between two layers of a deep picture lies their middle.
        let layer =
            if deep { (from.layer as f32 + 0.5) / size[2].min(before[2]) as f32 } else { from.layer as f32 };
        let kernel = if deep { Kernel::HalveDeep } else { Kernel::Halve };
        let job = Job { kernel, source: Some((from, Filter::Linear)), layer, ..Job::default() };
        self.run(device, &target, &Raster::default(), whole(&target), 0, &job);
    }
}

/// A picture for [`Tools::show`].
pub struct Shown<'a> {
    pub picture: &'a Arc<dyn Texture>,
    pub from: [f32; 4],
    pub alpha: f32,
    pub opaque: bool,
    pub smooth: bool,
}

/// Settings for colors that are multiplied by their transparency.
fn over() -> Raster {
    let mut raster = Raster { depth_write: false, ..Raster::default() };
    raster.blend[0] = Some(Blend {
        source: [BlendFactor::One; 2],
        target: [BlendFactor::OneMinusSrcAlpha; 2],
        ..Blend::default()
    });
    raster
}

/// The pixels of the target whose source lies inside of the picture.
fn inside(b: &Blit<'_>) -> Rect {
    let axis = |i: usize, size: u32| {
        let (s0, s1) = (f64::from(b.source[i]), f64::from(b.source[i + 2]));
        let (d0, d1) = (f64::from(b.place[i]), f64::from(b.place[i + 2]));
        if s0 == s1 || d0 == d1 {
            return (0, 0);
        }
        let to = |s: f64| d0 + (s - s0) / (s1 - s0) * (d1 - d0);
        let (a, z) = (to(s0.min(s1).max(0.0)), to(s0.max(s1).min(f64::from(size))));
        let (low, high) = (a.min(z), a.max(z));
        // A pixel counts when its middle does.
        ((low - 0.5).ceil() as i32, (high - 0.5).ceil() as i32)
    };
    let (x0, x1) = axis(0, b.from.width);
    let (y0, y1) = axis(1, b.from.height);
    Rect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}
