//! A shader after its types were checked.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::builtin::{Function as Builtin, Variable as Known};
use super::types::{Precision, Shape, Type};
use super::{Failure, Kept, Stage};

pub type VariableId = u32;
pub type FunctionId = u32;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shader {
    pub stage: Stage,
    pub version: u32,
    pub variables: Vec<Variable>,
    #[serde(skip)]
    pub code: Kept,
    pub main: FunctionId,
    /// Sizes of a group of a compute shader. Zeros without a layout for them.
    pub local_size: [u32; 3],
    /// `layout(early_fragment_tests) in`
    pub early_tests: bool,
    pub geometry: Geometry,
    pub tessellation: Tessellation,
    /// Bits of the advanced blend equations that `layout(blend_support_...)` names.
    pub blends: u32,
    pub warnings: Vec<Failure>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Primitive {
    Points,
    Lines,
    LinesAdjacency,
    Triangles,
    TrianglesAdjacency,
    LineStrip,
    TriangleStrip,
    Quads,
    Isolines,
}

/// Layouts of a geometry shader.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Geometry {
    pub input: Option<Primitive>,
    pub output: Option<Primitive>,
    pub max_vertices: Option<u32>,
    pub invocations: u32,
}

/// Layouts of tessellation shaders.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Tessellation {
    /// Size of the patches that a control shader makes.
    pub vertices: Option<u32>,
    pub primitive: Option<Primitive>,
    /// 0 is `equal_spacing`, 1 `fractional_even_spacing`, 2 `fractional_odd_spacing`.
    pub spacing: Option<u32>,
    pub clockwise: Option<bool>,
    pub point_mode: bool,
}

/// Where a variable lives.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Storage {
    /// In a function.
    Local,
    /// Outside of functions, one for each run of the shader.
    Global,
    Const,
    Uniform,
    /// A storage buffer.
    Buffer,
    /// One for all runs of a group of a compute shader.
    Shared,
    In,
    Out,
    /// Parameters of functions.
    Parameter(Direction),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Direction {
    /// The function cannot change it.
    ConstIn,
    In,
    Out,
    InOut,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, Serialize, Deserialize)]
pub enum Interpolation {
    #[default]
    Smooth,
    Flat,
}

/// `centroid` and `sample`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, Serialize, Deserialize)]
pub enum Sampling {
    #[default]
    Center,
    Centroid,
    Sample,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Packing {
    #[default]
    Shared,
    Packed,
    Std140,
    Std430,
}

/// What `layout(...)` and the words before a type say.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Layout {
    pub location: Option<u32>,
    pub binding: Option<u32>,
    pub offset: Option<u32>,
    pub packing: Packing,
    /// Of an image, as the number of its GL format.
    pub format: Option<u32>,
    pub precision: Precision,
    pub interpolation: Interpolation,
    pub sampling: Sampling,
    pub invariant: bool,
    pub readonly: bool,
    pub writeonly: bool,
    pub coherent: bool,
    /// The shader counts in the image with `imageAtomic...`.
    pub counted: bool,
    /// `patch`: one for all corners.
    pub patch: bool,
    /// `noncoherent`/`index` of outputs for blending with two colors.
    pub index: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Variable {
    pub name: Arc<str>,
    pub ty: Type,
    pub storage: Storage,
    pub layout: Layout,
    /// The variable is an interface block, whose name for the program is this. An empty name of the variable means that its
    /// members are used without one.
    pub block: Option<Arc<str>>,
    pub known: Option<Known>,
    /// The value of a constant, one number for each component.
    pub value: Option<Vec<u32>>,
    /// `main` or a function that it calls uses the variable.
    pub used: bool,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: Arc<str>,
    pub result: Type,
    pub parameters: Vec<VariableId>,
    /// None until the function is written.
    pub body: Option<Vec<Statement>>,
    pub used: bool,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum Statement {
    Expr(Expr),
    /// Starts a local variable. Without a value its content is undefined.
    Declare(VariableId, Option<Expr>),
    Block(Vec<Statement>),
    If(Expr, Vec<Statement>, Vec<Statement>),
    Loop(Box<Loop>),
    Switch(Expr, Vec<Case>),
    Return(Option<Expr>),
    Break,
    Continue,
    Discard,
}

#[derive(Clone, Debug)]
pub struct Loop {
    pub condition: Option<Expr>,
    /// The condition comes after the body.
    pub late: bool,
    pub body: Vec<Statement>,
    pub step: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct Case {
    /// None is `default`.
    pub label: Option<i32>,
    pub body: Vec<Statement>,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
    pub line: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unary {
    Minus,
    Not,
    Complement,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Binary {
    Add,
    Sub,
    /// Component by component, also for matrices.
    Mul,
    /// The product of linear algebra. One side is a matrix.
    MatrixMul,
    Div,
    Rem,
    Shl,
    Shr,
    And,
    Or,
    Xor,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    /// Compares whole values and gives one `bool`.
    Equal,
    NotEqual,
    LogicalAnd,
    LogicalOr,
    LogicalXor,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    /// One number for each component. Floats are their bits, and true is 1.
    Constant(Vec<u32>),
    Variable(VariableId),
    /// An element of an array, a column of a matrix or a component of a vector.
    Index(Box<Expr>, Box<Expr>),
    Member(Box<Expr>, u32),
    /// Components of a vector. The type tells how many.
    Swizzle(Box<Expr>, [u8; 4]),
    Unary(Unary, Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
    /// The operator is None for `=`. The value is that of the left side after it.
    Assign(Option<Binary>, Box<Expr>, Box<Expr>),
    /// `++` and `--`. `late` gives the value from before.
    Step {
        up: bool,
        late: bool,
        of: Box<Expr>,
    },
    Select(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `a, b`
    Sequence(Box<Expr>, Box<Expr>),
    Call(FunctionId, Vec<Expr>),
    Builtin(Builtin, Vec<Expr>),
    /// `vec4(...)`, a structure or an array from its parts.
    Construct(Vec<Expr>),
    /// The number of elements of an array at the end of a storage buffer.
    Length(Box<Expr>),
}

impl Expr {
    pub fn new(kind: ExprKind, ty: Type, line: u32) -> Self {
        Self { kind, ty, line }
    }

    pub fn constant(&self) -> Option<&[u32]> {
        if let ExprKind::Constant(values) = &self.kind { Some(values) } else { None }
    }

    pub fn shape(&self) -> Option<Shape> {
        self.ty.shape()
    }

    /// Whether the expression does nothing but give a value.
    pub fn is_pure(&self) -> bool {
        match &self.kind {
            ExprKind::Constant(_) | ExprKind::Variable(_) => true,
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) | ExprKind::Sequence(a, b) => {
                a.is_pure() && b.is_pure()
            }
            ExprKind::Member(a, _)
            | ExprKind::Swizzle(a, _)
            | ExprKind::Unary(_, a)
            | ExprKind::Length(a) => a.is_pure(),
            ExprKind::Select(a, b, c) => a.is_pure() && b.is_pure() && c.is_pure(),
            ExprKind::Builtin(f, args) => f.is_pure() && args.iter().all(Self::is_pure),
            ExprKind::Construct(args) => args.iter().all(Self::is_pure),
            ExprKind::Assign(..) | ExprKind::Step { .. } | ExprKind::Call(..) => false,
        }
    }

    /// The variable that the expression is a part of.
    pub fn root(&self) -> Option<VariableId> {
        match &self.kind {
            ExprKind::Variable(id) => Some(*id),
            ExprKind::Index(a, _) | ExprKind::Member(a, _) | ExprKind::Swizzle(a, _) => a.root(),
            _ => None,
        }
    }

    /// Calls `f` for this expression and all parts of it.
    pub fn visit(&self, f: &mut dyn FnMut(&Self)) {
        f(self);
        match &self.kind {
            ExprKind::Constant(_) | ExprKind::Variable(_) => {}
            ExprKind::Index(a, b)
            | ExprKind::Binary(_, a, b)
            | ExprKind::Sequence(a, b)
            | ExprKind::Assign(_, a, b) => {
                a.visit(f);
                b.visit(f);
            }
            ExprKind::Member(a, _)
            | ExprKind::Swizzle(a, _)
            | ExprKind::Unary(_, a)
            | ExprKind::Length(a)
            | ExprKind::Step { of: a, .. } => a.visit(f),
            ExprKind::Select(a, b, c) => {
                a.visit(f);
                b.visit(f);
                c.visit(f);
            }
            ExprKind::Builtin(_, args) | ExprKind::Construct(args) | ExprKind::Call(_, args) => {
                args.iter().for_each(|a| a.visit(f));
            }
        }
    }
}

impl Statement {
    /// Calls `f` for all expressions in the statement.
    pub fn visit(&self, f: &mut dyn FnMut(&Expr)) {
        let mut all = |list: &[Self]| list.iter().for_each(|s| s.visit(f));
        match self {
            Self::Expr(e) => e.visit(f),
            Self::Declare(_, value) | Self::Return(value) => {
                if let Some(e) = value {
                    e.visit(f);
                }
            }
            Self::Block(list) => all(list),
            Self::If(condition, yes, no) => {
                all(yes);
                all(no);
                condition.visit(f);
            }
            Self::Loop(l) => {
                all(&l.body);
                l.condition.iter().chain(&l.step).for_each(|e| e.visit(f));
            }
            Self::Switch(value, cases) => {
                cases.iter().for_each(|c| all(&c.body));
                value.visit(f);
            }
            Self::Break | Self::Continue | Self::Discard => {}
        }
    }
}
