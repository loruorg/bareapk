//! The words before a type: `layout(location = 1) flat in highp`.

use super::{Parsed, Parser};
use crate::glsl::Stage;
use crate::glsl::tree::{Direction, Interpolation, Layout, Packing, Primitive, Sampling, Storage};
use crate::glsl::types::Precision;
use crate::limits;

/// All words before a type.
#[derive(Clone, Default)]
pub(super) struct Qualifiers {
    pub storage: Option<Storage>,
    pub layout: Layout,
    pub precision: Precision,
    pub interpolation: bool,
    pub row_major: Option<bool>,
    /// `inout`, or the direction of a parameter.
    pub direction: Option<Direction>,
    pub is_const: bool,
    /// The keys of `layout(...)` that stand alone, such as `triangles`, with their values.
    pub others: Vec<(String, Option<u32>)>,
    /// Any `layout(...)` was there.
    pub has_layout: bool,
    /// One of them says where the members of a block lie.
    pub has_packing: bool,
}

/// Formats of images with their GL numbers.
const FORMATS: [(&str, u32); 17] = [
    ("rgba32f", 0x8814),
    ("rgba16f", 0x881a),
    ("r32f", 0x822e),
    ("rgba8", 0x8058),
    ("rgba8_snorm", 0x8f97),
    ("rgba32i", 0x8d82),
    ("rgba16i", 0x8d88),
    ("rgba8i", 0x8d8e),
    ("r32i", 0x8235),
    ("rgba32ui", 0x8d70),
    ("rgba16ui", 0x8d76),
    ("rgba8ui", 0x8d7c),
    ("r32ui", 0x8236),
    // Of extensions that nearly all devices have.
    ("rg32f", 0x8230),
    ("rg16f", 0x822f),
    ("r16f", 0x822d),
    ("r8", 0x8229),
];

/// Equations of `layout(blend_support_...)`, one bit for each.
const BLENDS: [&str; 15] = [
    "multiply",
    "screen",
    "overlay",
    "darken",
    "lighten",
    "colordodge",
    "colorburn",
    "hardlight",
    "softlight",
    "difference",
    "exclusion",
    "hsl_hue",
    "hsl_saturation",
    "hsl_color",
    "hsl_luminosity",
];

/// The place of a word among those before a type.
fn rank(word: &str) -> Option<u8> {
    Some(match word {
        "invariant" => 0,
        "flat" | "smooth" | "layout" => 1,
        "centroid" => 2,
        "const" => 3,
        "attribute" | "varying" | "uniform" | "in" | "out" | "inout" => 4,
        "highp" | "mediump" | "lowp" => 5,
        _ => return None,
    })
}

impl Parser {
    /// Reads words until something else comes.
    pub(super) fn qualifiers(&mut self, parameter: bool) -> Parsed<Qualifiers> {
        let mut q = Qualifiers::default();
        let mut before = 0;
        loop {
            let word = self.word().to_owned();
            // Version 3.10 is the first one that takes them in any order.
            if self.version < 310
                && let Some(rank) = rank(&word)
                && std::mem::replace(&mut before, rank) > rank
            {
                return self.fail(format!("'{word}' stands behind a word that has to follow it"));
            }
            let v300 = self.version >= 300;
            let set = |own: &mut Option<Storage>, storage| {
                if own.is_some() {
                    Err("two words say where the variable lives")
                } else {
                    *own = Some(storage);
                    Ok(())
                }
            };
            let done = match &*word {
                "const" => {
                    q.is_const = true;
                    if parameter { Ok(()) } else { set(&mut q.storage, Storage::Const) }
                }
                "attribute" if !v300 && self.stage == Stage::Vertex => set(&mut q.storage, Storage::In),
                "varying" if !v300 => {
                    let own = if self.stage == Stage::Vertex { Storage::Out } else { Storage::In };
                    set(&mut q.storage, own)
                }
                "uniform" => set(&mut q.storage, Storage::Uniform),
                "buffer" if self.version >= 310 => set(&mut q.storage, Storage::Buffer),
                "shared" if self.stage == Stage::Compute => set(&mut q.storage, Storage::Shared),
                "in" | "out" | "inout" if parameter => {
                    let direction = match &*word {
                        "in" => Direction::In,
                        "out" => Direction::Out,
                        _ => Direction::InOut,
                    };
                    if q.direction.replace(direction).is_some() { Err("two directions") } else { Ok(()) }
                }
                "in" if v300 => set(&mut q.storage, Storage::In),
                "out" if v300 => set(&mut q.storage, Storage::Out),
                "highp" | "mediump" | "lowp" => {
                    if std::mem::replace(&mut q.precision, Precision::from_word(&word)) != Precision::None {
                        Err("two precisions")
                    } else {
                        Ok(())
                    }
                }
                "flat" | "smooth" if v300 => {
                    if &*word == "flat" {
                        q.layout.interpolation = Interpolation::Flat;
                    }
                    if std::mem::replace(&mut q.interpolation, true) {
                        Err("two interpolations")
                    } else {
                        Ok(())
                    }
                }
                "centroid" if v300 => {
                    q.layout.sampling = Sampling::Centroid;
                    Ok(())
                }
                "sample"
                    if self.version >= 320 || self.scope().has("GL_OES_shader_multisample_interpolation") =>
                {
                    q.layout.sampling = Sampling::Sample;
                    Ok(())
                }
                "patch" if self.version >= 310 => {
                    q.layout.patch = true;
                    Ok(())
                }
                "invariant" => {
                    q.layout.invariant = true;
                    Ok(())
                }
                "precise" if self.has_precise() => Ok(()),
                "coherent" | "volatile" if self.version >= 310 => {
                    q.layout.coherent = true;
                    Ok(())
                }
                "restrict" if self.version >= 310 => Ok(()),
                "readonly" if self.version >= 310 => {
                    q.layout.readonly = true;
                    Ok(())
                }
                "writeonly" if self.version >= 310 => {
                    q.layout.writeonly = true;
                    Ok(())
                }
                "layout" if v300 => {
                    self.at += 1;
                    self.layout(&mut q)?;
                    continue;
                }
                _ => break,
            };
            if let Err(text) = done {
                return self.fail(text);
            }
            self.at += 1;
        }
        if q.direction.is_some_and(|d| d != Direction::In) && q.is_const {
            return self.fail("a constant parameter cannot be written");
        }
        Ok(q)
    }

    fn layout(&mut self, q: &mut Qualifiers) -> Parsed<()> {
        self.expect("(")?;
        q.has_layout = true;
        loop {
            let key = self.word().to_owned();
            if key.is_empty() {
                return self.fail("a layout has names");
            }
            self.at += 1;
            let value = if self.take("=") {
                let v = self.constant_int()?;
                if v > i32::MAX as u32 {
                    return self.fail(format!("the {key} of a layout cannot be negative"));
                }
                Some(v)
            } else {
                None
            };
            self.layout_key(q, &key, value)?;
            if !self.take(",") {
                break;
            }
        }
        self.expect(")")
    }

    fn layout_key(&mut self, q: &mut Qualifiers, key: &str, value: Option<u32>) -> Parsed<()> {
        let l = &mut q.layout;
        match (key, value) {
            ("location", Some(v)) => l.location = Some(v),
            ("binding", Some(v)) if self.version >= 310 => l.binding = Some(v),
            ("offset", Some(v)) if self.version >= 310 => l.offset = Some(v),
            ("index", Some(v)) => l.index = Some(v),
            ("shared" | "packed" | "std140", None) => {
                q.has_packing = true;
                l.packing = match key {
                    "shared" => Packing::Shared,
                    "packed" => Packing::Packed,
                    _ => Packing::Std140,
                };
            }
            ("std430", None) if self.version >= 310 => {
                (q.has_packing, l.packing) = (true, Packing::Std430);
            }
            ("row_major", None) => q.row_major = Some(true),
            ("column_major", None) => q.row_major = Some(false),
            (name, None) if self.version >= 310 && FORMATS.iter().any(|f| f.0 == name) => {
                l.format = FORMATS.iter().find(|f| f.0 == name).map(|f| f.1);
            }
            _ => q.others.push((key.to_owned(), value)),
        }
        Ok(())
    }

    /// `layout(local_size_x = 8) in;`: a layout without a variable.
    pub(super) fn whole_layout(&mut self, q: &Qualifiers) -> Parsed<()> {
        if let (Some(row_major), Some(Storage::Uniform | Storage::Buffer)) = (q.row_major, q.storage) {
            self.set_default_order(q.storage, row_major);
        }
        if q.layout.binding.is_some() || q.layout.location.is_some() || q.layout.offset.is_some() {
            return self.fail("this layout needs a variable or a block");
        }
        let before = self.local_size.take();
        for (key, value) in q.others.clone() {
            let known = match q.storage {
                Some(Storage::In) => self.input_layout(&key, value)?,
                Some(Storage::Out) => self.output_layout(&key, value)?,
                _ => false,
            };
            if !known {
                return self.fail(format!("unknown layout: {key}"));
            }
        }
        if before.is_some() && self.local_size.is_some_and(|size| Some(size) != before) {
            return self.fail("two layouts have different sizes of a group");
        }
        self.local_size = self.local_size.or(before);
        if q.layout.packing == Packing::Std430 && q.storage != Some(Storage::Buffer) {
            return self.fail("only a storage buffer can be std430");
        }
        if matches!(q.storage, Some(Storage::Uniform | Storage::Buffer)) {
            self.set_default_packing(q);
        }
        Ok(())
    }

    fn input_layout(&mut self, key: &str, value: Option<u32>) -> Parsed<bool> {
        let axis = ["local_size_x", "local_size_y", "local_size_z"].iter().position(|k| *k == key);
        if let (Some(axis), Some(v), Stage::Compute) = (axis, value, self.stage) {
            let mut size = self.local_size.unwrap_or([1; 3]);
            if v == 0 || v as usize > limits::COMPUTE_GROUP_SIZE[axis] {
                return self.fail(format!("{key} is zero or too large"));
            }
            size[axis] = v;
            if size.iter().product::<u32>() as usize > limits::COMPUTE_INVOCATIONS {
                return self.fail("a group of the compute shader has too many runs");
            }
            self.local_size = Some(size);
            return Ok(true);
        }
        let primitive = match key {
            "points" => Primitive::Points,
            "lines" => Primitive::Lines,
            "lines_adjacency" => Primitive::LinesAdjacency,
            "triangles" => Primitive::Triangles,
            "triangles_adjacency" => Primitive::TrianglesAdjacency,
            "quads" => Primitive::Quads,
            "isolines" => Primitive::Isolines,
            "early_fragment_tests" if self.stage == Stage::Fragment => {
                self.early_tests = true;
                return Ok(true);
            }
            "invocations" if self.stage == Stage::Geometry => {
                let count = value.unwrap_or(0);
                if count == 0 || count as usize > limits::GEOMETRY_INVOCATIONS {
                    return self.fail("the number of invocations is zero or too large");
                }
                self.geometry.invocations = count;
                return Ok(true);
            }
            _ if self.stage != Stage::TessEvaluation => return Ok(false),
            "equal_spacing" | "fractional_even_spacing" | "fractional_odd_spacing" => {
                let number = ["equal_spacing", "fractional_even_spacing"].iter().position(|k| *k == key);
                let own = Some(number.map_or(2, |n| n as u32));
                if self.tessellation.spacing.is_some_and(|s| Some(s) != own) {
                    return self.fail("two layouts have different spacings");
                }
                self.tessellation.spacing = own;
                return Ok(true);
            }
            "cw" | "ccw" => {
                let own = Some(key == "cw");
                if self.tessellation.clockwise.is_some_and(|c| Some(c) != own) {
                    return self.fail("two layouts have different directions");
                }
                self.tessellation.clockwise = own;
                return Ok(true);
            }
            "point_mode" => {
                self.tessellation.point_mode = true;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        let own = match self.stage {
            Stage::Geometry if !matches!(primitive, Primitive::Quads | Primitive::Isolines) => {
                &mut self.geometry.input
            }
            Stage::TessEvaluation
                if matches!(primitive, Primitive::Triangles | Primitive::Quads | Primitive::Isolines) =>
            {
                &mut self.tessellation.primitive
            }
            _ => return Ok(false),
        };
        if own.is_some_and(|p| p != primitive) {
            return self.fail("two layouts have different primitives");
        }
        *own = Some(primitive);
        if self.stage == Stage::Geometry {
            self.size_inputs(primitive.corners());
        }
        Ok(true)
    }

    fn output_layout(&mut self, key: &str, value: Option<u32>) -> Parsed<bool> {
        match (self.stage, key, value) {
            (Stage::Geometry, "points" | "line_strip" | "triangle_strip", None) => {
                self.geometry.output = Some(match key {
                    "points" => Primitive::Points,
                    "line_strip" => Primitive::LineStrip,
                    _ => Primitive::TriangleStrip,
                });
            }
            (Stage::Geometry, "max_vertices", Some(v)) => {
                if v as usize > limits::GEOMETRY_VERTICES {
                    return self.fail("max_vertices is too large");
                }
                self.geometry.max_vertices = Some(v);
            }
            (Stage::TessControl, "vertices", Some(v)) => {
                if v == 0 || v as usize > limits::PATCH_VERTICES {
                    return self.fail("the size of a patch is zero or too large");
                }
                if self.tessellation.vertices.is_some_and(|known| known != v) {
                    return self.fail("two layouts have different numbers of vertices");
                }
                self.tessellation.vertices = Some(v);
            }
            (Stage::Fragment, name, None)
                if name.starts_with("blend_support_")
                    && self.version < 320
                    && !self.scope().has("GL_KHR_blend_equation_advanced") =>
            {
                return self.fail("advanced blending needs the extension GL_KHR_blend_equation_advanced");
            }
            (Stage::Fragment, "blend_support_all_equations", None) => self.blends = (1 << BLENDS.len()) - 1,
            (Stage::Fragment, name, None) if name.starts_with("blend_support_") => {
                let name = &name["blend_support_".len()..];
                match BLENDS.iter().position(|b| *b == name) {
                    Some(i) => self.blends |= 1 << i,
                    None => return Ok(false),
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

impl Primitive {
    /// How many vertices a geometry shader gets for one.
    pub fn corners(self) -> u32 {
        match self {
            Self::Points => 1,
            Self::Lines | Self::LineStrip | Self::Isolines => 2,
            Self::Triangles | Self::TriangleStrip => 3,
            Self::LinesAdjacency | Self::Quads => 4,
            Self::TrianglesAdjacency => 6,
        }
    }
}
