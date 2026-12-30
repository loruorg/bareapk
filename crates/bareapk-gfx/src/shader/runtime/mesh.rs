//! Programs for `android.graphics.Mesh`. One runs for each corner and says where it is, the other one runs for each
//! pixel and says where the paint is read, and maybe a colour.

use std::sync::Arc;

use parking_lot::Mutex;

use super::{CompileError, Kind, Program, RuntimeEffect, SetError, UniformKind, vm};
use crate::bitmap::AlphaType;
use crate::color::{ColorSpace, Xform};
use crate::geom::{Point, pt};
use crate::raster::lanes::{Lanes, N, Quad};
use crate::shader::Coords;

/// A field of the corners in memory.
#[derive(Clone, Debug)]
pub struct Attribute {
    pub name: String,
    pub kind: AttributeKind,
    /// Bytes from the start of a corner.
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeKind {
    /// One to four floats.
    Floats(usize),
    /// Four bytes from zero to one.
    Bytes,
}

impl AttributeKind {
    fn width(self) -> usize {
        if let AttributeKind::Floats(n) = self { n } else { 4 }
    }

    fn type_name(self) -> String {
        match self {
            AttributeKind::Floats(1) => "float".into(),
            AttributeKind::Floats(n) => format!("float{n}"),
            AttributeKind::Bytes => "half4".into(),
        }
    }

    fn bytes(self) -> usize {
        if let AttributeKind::Floats(n) = self { n * 4 } else { 4 }
    }
}

/// `MeshSpecification`: both programs and the form of the corners.
#[derive(Debug)]
pub struct MeshProgram {
    attributes: Vec<Attribute>,
    stride: usize,
    corner: Arc<Program>,
    pixel: Arc<Program>,
    /// Numbers that go from the first program to the second one. The first two are the position.
    passed: usize,
    has_color: bool,
    /// What the colours of the second program mean.
    space: ColorSpace,
    alpha: AlphaType,
}

const MOST_STRIDE: usize = 1024;
const MOST_ATTRIBUTES: usize = 8;
const MOST_PASSED: usize = 6;

impl MeshProgram {
    /// `passed` has the names of the values between both programs, with their count of numbers.
    pub fn new(
        attributes: Vec<Attribute>,
        stride: usize,
        passed: &[(String, usize)],
        corner: &str,
        pixel: &str,
        space: ColorSpace,
        alpha: AlphaType,
    ) -> Result<MeshProgram, String> {
        if attributes.is_empty() || attributes.len() > MOST_ATTRIBUTES {
            return Err(format!("At least 1 and at most {MOST_ATTRIBUTES} attributes are required."));
        }
        if stride == 0 || stride > MOST_STRIDE || !stride.is_multiple_of(4) {
            return Err(format!("Stride must be a multiple of 4 and at most {MOST_STRIDE}."));
        }
        if passed.len() > MOST_PASSED {
            return Err(format!("A maximum of {MOST_PASSED} varyings is allowed."));
        }
        for a in &attributes {
            if !a.offset.is_multiple_of(4) || a.offset + a.kind.bytes() > stride {
                return Err(format!("Attribute '{}' does not fit into the stride.", a.name));
            }
        }
        let mut fields = String::from("struct Attributes{");
        for a in &attributes {
            fields += &format!("{} {};", a.kind.type_name(), a.name);
        }
        fields += "};struct Varyings{float2 position;";
        let mut count = 2;
        for (name, width) in passed {
            if name == "position" {
                if *width != 2 {
                    return Err("Varying \"position\" must have type float2.".into());
                }
                continue;
            }
            fields += &format!("{} {name};", AttributeKind::Floats(*width).type_name());
            count += width;
        }
        fields += "};";
        let text = |e: CompileError| e.to_string();
        let corner = Program::compile(&(fields.clone() + corner), Kind::Corner).map_err(text)?;
        let pixel = fields + pixel;
        let has_color =
            match super::ast::parse(&pixel).map_err(text)?.functions.iter().find(|f| f.name == "main") {
                Some(f) => f.params.len() == 2,
                None => false,
            };
        let call = if has_color { "main(v,c)" } else { "main(v)" };
        let pixel = format!(
            "{pixel}\nstruct Shown_{{float2 at;half4 color;}};\
             Shown_ shown_(Varyings v){{Shown_ s;half4 c=half4(1.0);s.at={call};s.color=c;return s;}}"
        );
        let pixel = Program::compile(&pixel, Kind::Pixel).map_err(text)?;
        if !corner.children.is_empty() || !pixel.children.is_empty() {
            return Err("effects are not permitted in mesh programs".into());
        }
        Ok(MeshProgram {
            attributes,
            stride,
            corner: Arc::new(corner),
            pixel: Arc::new(pixel),
            passed: count,
            has_color,
            space,
            alpha,
        })
    }

    pub fn stride(&self) -> usize {
        self.stride
    }
}

/// `Mesh`. The uniforms can change after it was drawn, and the next frame shows that.
#[derive(Debug)]
pub struct ProgramMesh {
    program: Arc<MeshProgram>,
    corners: Vec<u8>,
    /// Three for each triangle.
    indices: Vec<u32>,
    uniforms: Mutex<[RuntimeEffect; 2]>,
}

/// The corners after the first program.
pub(crate) struct Placed {
    pub points: Vec<Point>,
    /// The values for the second program, one after the other for each corner.
    pub values: Vec<f32>,
}

/// The second program, ready to run.
#[derive(Debug)]
pub(crate) struct PreparedPixels {
    program: Arc<MeshProgram>,
    bank: Vec<Lanes>,
    xform: Xform,
}

impl ProgramMesh {
    /// A strip has a triangle for each corner after the second one. Without indices the corners come in order.
    pub fn new(
        program: Arc<MeshProgram>,
        corners: Vec<u8>,
        indices: Option<&[u16]>,
        strip: bool,
    ) -> ProgramMesh {
        let count = (corners.len() / program.stride) as u32;
        let order: Vec<u32> = match indices {
            Some(list) => list.iter().map(|i| u32::from(*i)).collect(),
            None => (0..count).collect(),
        };
        let mut indices: Vec<u32> = if strip {
            order.windows(3).flatten().copied().collect()
        } else {
            order[..order.len() / 3 * 3].to_vec()
        };
        if indices.iter().any(|i| *i >= count) {
            let good = indices.as_chunks::<3>().0.iter().filter(|t| t.iter().all(|i| *i < count));
            indices = good.flatten().copied().collect();
        }
        let uniforms = [&program.corner, &program.pixel].map(|p| RuntimeEffect::new(p.clone()));
        ProgramMesh { program, corners, indices, uniforms: Mutex::new(uniforms) }
    }

    /// Sets a uniform in each program that has it.
    pub fn set(&self, name: &str, kind: UniformKind, values: &[f32]) -> Result<(), SetError> {
        let mut found = Err(SetError::Unknown);
        for e in self.uniforms.lock().iter_mut() {
            match e.set(name, kind, values) {
                Err(SetError::Unknown) => {}
                other => {
                    other.clone()?;
                    found = other;
                }
            }
        }
        found
    }

    /// The kind of a uniform.
    pub fn uniform(&self, name: &str) -> Option<UniformKind> {
        let p = &self.program;
        p.corner.uniform(name).or_else(|| p.pixel.uniform(name)).map(|u| u.kind)
    }

    pub(crate) fn indices(&self) -> &[u32] {
        &self.indices
    }

    pub(crate) fn has_color(&self) -> bool {
        self.program.has_color
    }

    /// Runs the first program for all corners.
    pub(crate) fn placed(&self) -> Placed {
        let p = &self.program;
        let bank = self.uniforms.lock()[0].bank(&p.space);
        let widths: usize = p.attributes.iter().map(|a| a.kind.width()).sum();
        let mut out = Placed { points: Vec::new(), values: Vec::new() };
        let mut input = vec![Lanes::default(); widths];
        let mut output = vec![Lanes::default(); p.passed];
        for block in self.corners.chunks(p.stride * N) {
            let n = block.len() / p.stride;
            for (i, corner) in block.chunks_exact(p.stride).enumerate() {
                let mut lane = input.iter_mut();
                for a in &p.attributes {
                    let bytes = &corner[a.offset..a.offset + a.kind.bytes()];
                    match a.kind {
                        AttributeKind::Bytes => {
                            bytes.iter().zip(&mut lane).for_each(|(b, l)| l.0[i] = f32::from(*b) / 255.0);
                        }
                        AttributeKind::Floats(_) => {
                            let floats = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b));
                            floats.zip(&mut lane).for_each(|(v, l)| l.0[i] = v);
                        }
                    }
                }
            }
            vm::run(
                p.corner.steps(),
                &bank,
                n,
                &input.iter().collect::<Vec<_>>(),
                &mut output.iter_mut().collect::<Vec<_>>(),
                &mut |_, _, _, _| {},
            );
            for i in 0..n {
                out.points.push(pt(output[0].0[i], output[1].0[i]));
                out.values.extend(output.iter().map(|l| l.0[i]));
            }
        }
        out
    }

    pub(crate) fn prepare(&self, space: &ColorSpace) -> PreparedPixels {
        let bank = self.uniforms.lock()[1].bank(&self.program.space);
        let xform = Xform::new(&self.program.space, space);
        PreparedPixels { program: self.program.clone(), bank, xform }
    }
}

impl PreparedPixels {
    /// How many numbers each corner has.
    pub fn width(&self) -> usize {
        self.program.passed
    }

    /// Where the paint is read, and the colour, premultiplied for the target.
    pub fn eval(&self, values: &[Lanes], n: usize) -> (Coords, Quad) {
        let (mut at, mut color) = (Coords::default(), Quad::default());
        vm::run(
            self.program.pixel.steps(),
            &self.bank,
            n,
            &values.iter().collect::<Vec<_>>(),
            &mut [&mut at.x, &mut at.y, &mut color.r, &mut color.g, &mut color.b, &mut color.a],
            &mut |_, _, _, _| {},
        );
        if self.program.has_color {
            match self.program.alpha {
                AlphaType::Premultiplied => self.xform.premultiplied(&mut color, n),
                kind => {
                    if kind == AlphaType::Opaque {
                        color.a = Lanes([1.0; N]);
                    }
                    self.xform.apply(&mut color, n);
                    color.premultiply(n);
                }
            }
        }
        (at, color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::{Bitmap, ImageInfo};
    use crate::canvas::{Paint, Surface};
    use crate::raster::BlendMode;

    fn program(pixel: &str) -> Result<MeshProgram, String> {
        let attribute = |name: &str, kind, offset| Attribute { name: name.into(), kind, offset };
        MeshProgram::new(
            vec![
                attribute("place", AttributeKind::Floats(2), 0),
                attribute("tint", AttributeKind::Bytes, 8),
            ],
            12,
            &[("tint".into(), 4)],
            "uniform float2 move; Varyings main(const Attributes a) { Varyings v; v.position = a.place + move;
             v.tint = a.tint; return v; }",
            pixel,
            ColorSpace::SRGB,
            AlphaType::Premultiplied,
        )
    }

    fn corners(list: [(f32, f32, [u8; 4]); 4]) -> Vec<u8> {
        let bytes = |(x, y, c): (f32, f32, [u8; 4])| [x.to_le_bytes(), y.to_le_bytes(), c].concat();
        list.into_iter().flat_map(bytes).collect()
    }

    #[test]
    fn a_mesh_moves_and_mixes_colours() {
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        let list = corners([(0.0, 0.0, red), (8.0, 0.0, blue), (0.0, 8.0, red), (8.0, 8.0, blue)]);
        let p =
            program("float2 main(const Varyings v, out half4 color) { color = v.tint; return v.position; }");
        let mesh = ProgramMesh::new(Arc::new(p.unwrap()), list, None, true);
        assert_eq!(mesh.set("move", UniformKind::Float, &[2.0, 0.0]), Ok(()));
        assert_eq!(mesh.set("other", UniformKind::Float, &[2.0]), Err(SetError::Unknown));
        assert_eq!(mesh.set("move", UniformKind::Float, &[2.0]), Err(SetError::WrongCount { wanted: 2 }));
        let b = Bitmap::new(ImageInfo::rgba(12, 8)).unwrap();
        Surface::new(&b).draw(|c| c.draw_program_mesh(&mesh, BlendMode::Dst, &Paint::default()));
        let at = |x| b.pixel(x, 4).unwrap();
        assert_eq!((at(1).a, at(10).a), (0.0, 0.0));
        assert!(at(2).r > 0.9 && at(9).b > 0.9 && (at(6).r - 0.44).abs() < 0.05, "{:?}", at(6));
    }

    #[test]
    fn programs_are_checked() {
        assert!(program("float2 main(const Varyings v) { return v.position; }").is_ok());
        assert!(program("float2 main(const Varyings v) { return v.nothing; }").is_err());
        assert!(program("uniform shader s; float2 main(const Varyings v) { return v.position; }").is_err());
    }
}
