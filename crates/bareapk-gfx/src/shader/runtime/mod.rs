//! `RuntimeShader`: programs in Android's shading language, for shaders, colour filters and blenders.

mod analyze;
mod ast;
mod builtin;
mod compile;
mod flow;
mod fuse;
mod lex;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod live;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod machine;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
#[path = "no_machine.rs"]
mod machine;
mod mesh;
mod samples;
mod taps;
pub(crate) mod vm;

use std::fmt;
use std::sync::Arc;

use super::{Coords, Prepared, Shader};
use crate::color::{Color, ColorFilter, ColorSpace, Xform};
use crate::geom::Matrix;
use crate::raster::blend::{BlendMode, blend};
use crate::raster::lanes::{Lanes, N, Quad};
use ast::Ty;
pub use compile::Kind;
use machine::Warm;
pub(crate) use mesh::PreparedPixels;
pub use mesh::{Attribute, AttributeKind, MeshProgram, ProgramMesh};
use parking_lot::Mutex;
use samples::Known;

/// Frees the buffers of the calling thread.
pub(crate) fn forget_buffers() {
    vm::forget_buffers();
    taps::forget_buffers();
}

/// A program that cannot be used, with the line of the fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub line: u32,
    pub text: String,
}

impl CompileError {
    fn new(line: u32, text: impl Into<String>) -> CompileError {
        CompileError { line, text: text.into() }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error: {}: {}", self.line, self.text)
    }
}

impl std::error::Error for CompileError {}

/// What a uniform holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UniformKind {
    Float,
    Int,
    /// `layout(color)` with three or four floats.
    Color,
}

/// A uniform of a program.
#[derive(Clone, Debug)]
pub struct Uniform {
    pub name: String,
    pub kind: UniformKind,
    /// Position and count of its numbers.
    pub offset: usize,
    pub count: usize,
}

/// Kinds of children of a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildKind {
    Shader,
    ColorFilter,
    Blender,
}

struct SharedProgram {
    text: Box<str>,
    kind: Kind,
    program: Arc<Program>,
}

/// The last programs, the newest first.
static SHARED: Mutex<Vec<SharedProgram>> = Mutex::new(Vec::new());

/// Frees what is known of programs. Those that the app still has stay.
pub(crate) fn clear_caches() {
    SHARED.lock().clear();
    samples::clear_caches();
}

/// Compiled code.
#[derive(Debug)]
pub struct Program {
    code: vm::Code,
    warm: Warm,
    /// Uniforms first (as zeros), then constants.
    bank: Vec<Lanes>,
    uniforms: Vec<Uniform>,
    children: Vec<(String, ChildKind)>,
    uniform_count: usize,
    kind: Kind,
}

impl Program {
    pub fn compile(text: &str, kind: Kind) -> Result<Program, CompileError> {
        let module = ast::parse(text)?;
        let (code, consts) = compile::compile(&module, kind)?;
        let mut uniforms = Vec::new();
        let mut children = Vec::new();
        let mut offset = 0;
        for u in &module.uniforms {
            let child = match u.ty {
                Ty::Shader => ChildKind::Shader,
                Ty::ColorFilter => ChildKind::ColorFilter,
                Ty::Blender => ChildKind::Blender,
                _ => {
                    let count = compile::size_of(&module, &u.ty).map_err(|e| CompileError::new(1, e))?;
                    let base = if let Ty::Array(t, _) = &u.ty { t } else { &u.ty };
                    let kind = match base {
                        _ if u.color => UniformKind::Color,
                        Ty::Int(_) | Ty::Bool(_) => UniformKind::Int,
                        _ => UniformKind::Float,
                    };
                    uniforms.push(Uniform { name: u.name.clone(), kind, offset, count });
                    offset += count;
                    continue;
                }
            };
            children.push((u.name.clone(), child));
        }
        let mut bank = vec![Lanes::default(); offset];
        bank.extend(consts.iter().map(|c| Lanes([*c; N])));
        let warm = Warm::default();
        Ok(Program { code, warm, bank, uniforms, children, uniform_count: offset, kind })
    }

    /// The fastest code that is ready. The program runs for one more block of pixels.
    pub(crate) fn steps(&self) -> &vm::Code {
        self.warm.code(&self.code, self.bank.len())
    }

    /// The program for a text. Apps make the same one again and again, and what is known of it, such as its machine code, then
    /// stays.
    pub fn shared(text: &str, kind: Kind) -> Result<Arc<Program>, CompileError> {
        /// Texts that are kept.
        const MOST: usize = 16;
        let mut all = SHARED.lock();
        if let Some(at) = all.iter().position(|p| p.kind == kind && *p.text == *text) {
            all[..=at].rotate_right(1);
            return Ok(all[0].program.clone());
        }
        drop(all);
        let program = Arc::new(Program::compile(text, kind)?);
        let mut all = SHARED.lock();
        all.truncate(MOST - 1);
        all.insert(0, SharedProgram { text: text.into(), kind, program: program.clone() });
        Ok(program)
    }

    /// Whether the program reads a child only at the place that it gives a colour for.
    pub fn reads_in_place(&self, child: &str) -> bool {
        let index = self.children.iter().position(|c| c.0 == child);
        index.is_some_and(|i| self.code.reads_in_place(i as u16))
    }

    pub fn uniforms(&self) -> &[Uniform] {
        &self.uniforms
    }

    pub fn uniform(&self, name: &str) -> Option<&Uniform> {
        self.uniforms.iter().find(|u| u.name == name)
    }

    pub fn children(&self) -> &[(String, ChildKind)] {
        &self.children
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }
}

/// Something that a program calls with `eval`.
#[derive(Clone, Debug)]
pub enum Child {
    Shader(Shader),
    ColorFilter(ColorFilter),
    Blend(BlendMode),
    Runtime(Arc<RuntimeEffect>),
}

/// Why a uniform or a child was not set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetError {
    /// The program has none with this name.
    Unknown,
    WrongType,
    WrongCount {
        wanted: usize,
    },
}

/// A program with its uniforms and children.
#[derive(Clone, Debug)]
pub struct RuntimeEffect {
    program: Arc<Program>,
    values: Vec<f32>,
    children: Vec<Option<Child>>,
}

impl RuntimeEffect {
    pub fn new(program: Arc<Program>) -> RuntimeEffect {
        RuntimeEffect {
            values: vec![0.0; program.uniform_count],
            children: vec![None; program.children.len()],
            program,
        }
    }

    pub fn program(&self) -> &Arc<Program> {
        &self.program
    }

    /// Sets the numbers of a uniform. Colours are given in sRGB without premultiplied alpha.
    pub fn set(&mut self, name: &str, kind: UniformKind, values: &[f32]) -> Result<(), SetError> {
        let u = self.program.uniform(name).ok_or(SetError::Unknown)?;
        // Floats may be written to a colour, a colour only to a uniform with that layout.
        if u.kind != kind && !(u.kind == UniformKind::Color && kind == UniformKind::Float) {
            return Err(SetError::WrongType);
        }
        let values = if kind == UniformKind::Color { &values[..u.count.min(values.len())] } else { values };
        if values.len() != u.count {
            return Err(SetError::WrongCount { wanted: u.count });
        }
        self.values[u.offset..u.offset + u.count].copy_from_slice(values);
        Ok(())
    }

    pub fn set_child(&mut self, name: &str, child: Child) -> Result<(), SetError> {
        let i = self.program.children.iter().position(|c| c.0 == name).ok_or(SetError::Unknown)?;
        let fits = match (&child, self.program.children[i].1) {
            (Child::Shader(_), ChildKind::Shader)
            | (Child::ColorFilter(_), ChildKind::ColorFilter)
            | (Child::Blend(_), ChildKind::Blender) => true,
            (Child::Runtime(e), k) => matches!(
                (e.program.kind, k),
                (Kind::Shader, ChildKind::Shader)
                    | (Kind::ColorFilter, ChildKind::ColorFilter)
                    | (Kind::Blender, ChildKind::Blender)
            ),
            _ => false,
        };
        if !fits {
            return Err(SetError::WrongType);
        }
        self.children[i] = Some(child);
        Ok(())
    }

    /// The shaders among the children, also those of other programs.
    pub(crate) fn shaders(&self) -> Box<dyn Iterator<Item = &Shader> + '_> {
        Box::new(self.children.iter().flatten().flat_map(|c| match c {
            Child::Shader(s) => Box::new(std::iter::once(s)) as Box<dyn Iterator<Item = &Shader>>,
            Child::Runtime(e) => e.shaders(),
            Child::ColorFilter(_) | Child::Blend(_) => Box::new(std::iter::empty()),
        }))
    }

    /// See [`Shader::detached`].
    pub(crate) fn detached(&self, target: &crate::bitmap::Bitmap) -> Option<RuntimeEffect> {
        let mut changed = false;
        let children = self
            .children
            .iter()
            .map(|c| {
                let new = match c {
                    Some(Child::Shader(s)) => s.detached(target).map(Child::Shader),
                    Some(Child::Runtime(e)) => e.detached(target).map(|e| Child::Runtime(Arc::new(e))),
                    _ => None,
                };
                changed |= new.is_some();
                new.or_else(|| c.clone())
            })
            .collect();
        changed.then(|| RuntimeEffect {
            program: self.program.clone(),
            values: self.values.clone(),
            children,
        })
    }

    /// The constants with the uniforms filled in for a target colour space.
    fn bank(&self, space: &ColorSpace) -> Vec<Lanes> {
        let mut bank = self.program.bank.clone();
        let mut values = self.values.clone();
        let xform = Xform::new(&ColorSpace::SRGB, space);
        if !xform.is_none() {
            for u in self.program.uniforms.iter().filter(|u| u.kind == UniformKind::Color) {
                let size = if u.count.is_multiple_of(4) { 4 } else { 3 };
                for c in values[u.offset..u.offset + u.count].chunks_exact_mut(size) {
                    let out = xform.color(Color::new(c[0], c[1], c[2], 1.0));
                    c[..3].copy_from_slice(&[out.r, out.g, out.b]);
                }
            }
        }
        for (b, v) in bank.iter_mut().zip(values) {
            *b = Lanes([v; N]);
        }
        bank
    }

    /// `to_local` leads from the target to the space of the program.
    pub(crate) fn prepare(
        &self,
        to_local: &Matrix,
        space: &ColorSpace,
        color: Color,
    ) -> Option<PreparedEffect> {
        let children = self
            .children
            .iter()
            .map(|c| {
                Some(match c {
                    None => PreparedChild::Missing,
                    // A shader that cannot be drawn, for example with a zero matrix, is transparent.
                    Some(Child::Shader(s)) => {
                        s.prepare(&Matrix::IDENTITY, space, color).map_or(PreparedChild::Empty, |mut s| {
                            s.read_anywhere();
                            PreparedChild::Shader(s)
                        })
                    }
                    Some(Child::ColorFilter(f)) => PreparedChild::Filter(f.clone()),
                    Some(Child::Blend(m)) => PreparedChild::Blend(*m),
                    Some(Child::Runtime(e)) => {
                        PreparedChild::Effect(e.prepare(&Matrix::IDENTITY, space, color)?)
                    }
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let bank = self.bank(space);
        // Only a program that looks at the pixels of a picture where they are can be a list of samples.
        let in_place = self.program.kind == Kind::Shader && to_local.is_translate();
        let known = if in_place { samples::known(&self.program, &bank, &children) } else { None };
        Some(PreparedEffect {
            program: self.program.clone(),
            bank,
            matrix: *to_local,
            children,
            space: *space,
            known,
        })
    }

    /// Runs a program for a colour filter in place.
    pub(crate) fn filter(&self, q: &mut Quad, n: usize, space: &ColorSpace) {
        if let Some(e) = self.prepare(&Matrix::IDENTITY, space, Color::BLACK) {
            e.filter(q, n);
        }
    }
}

#[derive(Debug)]
enum PreparedChild {
    /// Never set. It returns its input, as in Android: a shader then is transparent.
    Missing,
    Empty,
    Shader(Prepared),
    Filter(ColorFilter),
    Blend(BlendMode),
    Effect(PreparedEffect),
}

/// A program ready to run for one target.
#[derive(Debug)]
pub(crate) struct PreparedEffect {
    program: Arc<Program>,
    bank: Vec<Lanes>,
    matrix: Matrix,
    children: Vec<PreparedChild>,
    space: ColorSpace,
    /// What is known of a program that may be a list of samples.
    known: Option<Arc<Known>>,
}

impl PreparedEffect {
    pub fn eval(&self, at: &Coords, n: usize, out: &mut Quad) {
        let p = at.mapped(&self.matrix);
        if !self.add_samples(&p, n, out) {
            self.run(&[&p.x, &p.y], n, out);
        }
    }

    pub fn filter(&self, q: &mut Quad, n: usize) {
        let c = *q;
        self.run(&[&c.r, &c.g, &c.b, &c.a], n, q);
    }

    pub fn blend(&self, src: &mut Quad, dst: &Quad, n: usize) {
        let s = *src;
        self.run(&[&s.r, &s.g, &s.b, &s.a, &dst.r, &dst.g, &dst.b, &dst.a], n, src);
    }

    fn run(&self, input: &[&Lanes], n: usize, out: &mut Quad) {
        let mut child = |index: usize, args: &[Lanes], n: usize, out: &mut Quad| {
            let color = |i: usize| Quad { r: args[i], g: args[i + 1], b: args[i + 2], a: args[i + 3] };
            let kind = self.program.children[index].1;
            match &self.children[index] {
                PreparedChild::Empty => *out = Quad::default(),
                PreparedChild::Missing => match kind {
                    ChildKind::Shader => *out = Quad::default(),
                    ChildKind::ColorFilter => *out = color(0),
                    ChildKind::Blender => {
                        *out = color(0);
                        blend(BlendMode::SrcOver, out, &color(4), n);
                    }
                },
                PreparedChild::Shader(s) => s.eval(&Coords { x: args[0], y: args[1] }, n, out),
                PreparedChild::Filter(f) => {
                    *out = color(0);
                    f.apply(out, n, &self.space);
                }
                PreparedChild::Blend(m) => {
                    *out = color(0);
                    blend(*m, out, &color(4), n);
                }
                PreparedChild::Effect(e) => match kind {
                    ChildKind::Shader => e.eval(&Coords { x: args[0], y: args[1] }, n, out),
                    ChildKind::ColorFilter => {
                        *out = color(0);
                        e.filter(out, n);
                    }
                    ChildKind::Blender => {
                        *out = color(0);
                        e.blend(out, &color(4), n);
                    }
                },
            }
        };
        let mut out = [&mut out.r, &mut out.g, &mut out.b, &mut out.a];
        vm::run(self.program.steps(), &self.bank, n, input, &mut out, &mut child);
    }
}

#[cfg(test)]
mod tests;
