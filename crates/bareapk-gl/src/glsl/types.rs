//! Types of GLSL values.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Scalar {
    Float,
    Int,
    Uint,
    Bool,
}

/// A number, a vector or a matrix. Only floats have more than one column.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct Shape {
    pub scalar: Scalar,
    pub columns: u8,
    pub rows: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Dim {
    D2,
    D3,
    Cube,
    Buffer,
}

/// `sampler2D` and its relatives.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct Sampler {
    /// What it reads: float, int or uint.
    pub scalar: Scalar,
    pub dim: Dim,
    pub array: bool,
    pub shadow: bool,
    pub multisample: bool,
    /// `samplerExternalOES`: a picture from outside, such as a video.
    pub external: bool,
}

/// `image2D` and its relatives.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct Image {
    pub scalar: Scalar,
    pub dim: Dim,
    pub array: bool,
}

#[derive(PartialEq, Debug, Serialize, Deserialize)]
pub struct Struct {
    pub name: Arc<str>,
    pub members: Vec<Member>,
    /// Two structures with the same members and names in different places are different types.
    pub id: u32,
}

/// `lowp`, `mediump` or `highp`, or none for types that have no precision. The code always calculates in full precision,
/// but two shaders must agree on it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, Serialize, Deserialize)]
pub enum Precision {
    #[default]
    None,
    Low,
    Medium,
    High,
}

impl Precision {
    pub fn from_word(word: &str) -> Self {
        match word {
            "lowp" => Self::Low,
            "mediump" => Self::Medium,
            "highp" => Self::High,
            _ => Self::None,
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Member {
    pub name: Arc<str>,
    pub ty: Type,
    /// From `layout(row_major)`, for members of blocks.
    pub row_major: bool,
    /// From `layout(offset = N)`.
    pub offset: Option<u32>,
    /// From `layout(location = N)`, for members of blocks between two shaders.
    pub location: Option<u32>,
    pub precision: Precision,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Type {
    Void,
    Value(Shape),
    Sampler(Sampler),
    Image(Image),
    AtomicCounter,
    Struct(Arc<Struct>),
    /// None is an array whose size the storage buffer decides, or that a later line decides.
    Array(Arc<Type>, Option<u32>),
}

impl Shape {
    pub const fn new(scalar: Scalar, columns: u8, rows: u8) -> Self {
        Self { scalar, columns, rows }
    }

    pub const fn vector(scalar: Scalar, rows: u8) -> Self {
        Self::new(scalar, 1, rows)
    }

    pub fn components(self) -> usize {
        self.columns as usize * self.rows as usize
    }

    pub fn is_scalar(self) -> bool {
        self.components() == 1
    }

    pub fn is_vector(self) -> bool {
        self.columns == 1 && self.rows > 1
    }

    pub fn is_matrix(self) -> bool {
        self.columns > 1
    }

    pub fn with_scalar(self, scalar: Scalar) -> Self {
        Self { scalar, ..self }
    }

    /// The type of one column of a matrix, or of one component of a vector.
    pub fn element(self) -> Self {
        if self.is_matrix() { Self { columns: 1, ..self } } else { Self { rows: 1, ..self } }
    }
}

impl Type {
    pub const FLOAT: Self = Self::Value(Shape::vector(Scalar::Float, 1));
    pub const INT: Self = Self::Value(Shape::vector(Scalar::Int, 1));
    pub const UINT: Self = Self::Value(Shape::vector(Scalar::Uint, 1));
    pub const BOOL: Self = Self::Value(Shape::vector(Scalar::Bool, 1));

    pub const fn vector(scalar: Scalar, rows: u8) -> Self {
        Self::Value(Shape::vector(scalar, rows))
    }

    pub fn array(of: Self, len: u32) -> Self {
        Self::Array(Arc::new(of), Some(len))
    }

    pub fn shape(&self) -> Option<Shape> {
        if let Self::Value(shape) = self { Some(*shape) } else { None }
    }

    /// How many numbers a value has, when it is written as a list.
    pub fn components(&self) -> usize {
        match self {
            Self::Value(shape) => shape.components(),
            Self::Struct(s) => s.members.iter().map(|m| m.ty.components()).sum(),
            Self::Array(of, len) => of.components() * len.unwrap_or(0) as usize,
            _ => 0,
        }
    }

    /// The scalar of each number in the list of [`components`](Self::components).
    pub fn scalars(&self, out: &mut Vec<Scalar>) {
        match self {
            Self::Value(shape) => out.extend(std::iter::repeat_n(shape.scalar, shape.components())),
            Self::Struct(s) => s.members.iter().for_each(|m| m.ty.scalars(out)),
            Self::Array(of, len) => (0..len.unwrap_or(0)).for_each(|_| of.scalars(out)),
            _ => {}
        }
    }

    /// Whether the members of two equal types have the same precisions.
    pub fn same_precision(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Array(a, _), Self::Array(b, _)) => a.same_precision(b),
            (Self::Struct(a), Self::Struct(b)) => {
                let mut pairs = a.members.iter().zip(&b.members);
                pairs.all(|(a, b)| a.precision == b.precision && a.ty.same_precision(&b.ty))
            }
            _ => true,
        }
    }

    /// Whether the type is one of these, or has a part that is.
    pub fn contains(&self, test: &dyn Fn(&Self) -> bool) -> bool {
        test(self)
            || match self {
                Self::Struct(s) => s.members.iter().any(|m| m.ty.contains(test)),
                Self::Array(of, _) => of.contains(test),
                _ => false,
            }
    }

    /// How many locations a uniform of this type takes.
    pub fn locations(&self) -> u32 {
        match self {
            Self::Array(of, len) => of.locations().saturating_mul(len.unwrap_or(1)),
            Self::Struct(s) => s.members.iter().fold(0, |n, m| n.saturating_add(m.ty.locations())),
            _ => 1,
        }
    }

    /// Samplers, images and counters: names for something outside of the shader.
    pub fn is_opaque(&self) -> bool {
        self.contains(&|t| matches!(t, Self::Sampler(_) | Self::Image(_) | Self::AtomicCounter))
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Self::Array(..))
    }

    /// Fills the sizes that an array of arrays lacks from another type.
    pub fn with_sizes_of(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Array(of, count), Self::Array(own, given)) => {
                Self::Array(Arc::new(of.with_sizes_of(own)), count.or(*given))
            }
            _ => self.clone(),
        }
    }

    pub fn is_unsized(&self) -> bool {
        self.contains(&|t| matches!(t, Self::Array(_, None)))
    }

    /// The type inside all arrays, and the product of their sizes.
    pub fn innermost(&self) -> (&Self, u32) {
        match self {
            Self::Array(of, len) => {
                let (inner, count) = of.innermost();
                (inner, count * len.unwrap_or(1))
            }
            _ => (self, 1),
        }
    }

    /// The type behind a word of the language.
    pub fn from_word(word: &str, version: u32) -> Option<Self> {
        let value = |scalar, columns, rows| Some(Self::Value(Shape::new(scalar, columns, rows)));
        let digit = |text: &str| match text {
            "2" => Some(2),
            "3" => Some(3),
            "4" => Some(4),
            _ => None,
        };
        match word {
            "void" => return Some(Self::Void),
            "float" => return Some(Self::FLOAT),
            "int" => return Some(Self::INT),
            "bool" => return Some(Self::BOOL),
            "uint" if version >= 300 => return Some(Self::UINT),
            "atomic_uint" if version >= 310 => return Some(Self::AtomicCounter),
            _ => {}
        }
        if let Some(size) = word.strip_prefix("mat") {
            if let Some(size) = digit(size) {
                return value(Scalar::Float, size, size);
            }
            let (columns, rows) = size.split_once('x').filter(|_| version >= 300)?;
            return value(Scalar::Float, digit(columns)?, digit(rows)?);
        }
        for (prefix, scalar) in
            [("vec", Scalar::Float), ("ivec", Scalar::Int), ("bvec", Scalar::Bool), ("uvec", Scalar::Uint)]
        {
            if let Some(size) = word.strip_prefix(prefix)
                && (scalar != Scalar::Uint || version >= 300)
            {
                return value(scalar, 1, digit(size)?);
            }
        }
        Self::opaque_from_word(word, version)
    }

    fn opaque_from_word(word: &str, version: u32) -> Option<Self> {
        let (scalar, plain) = match word.as_bytes() {
            [b'i', b's' | b'i', ..] => (Scalar::Int, &word[1..]),
            [b'u', b's' | b'i', ..] => (Scalar::Uint, &word[1..]),
            _ => (Scalar::Float, word),
        };
        let is_float = scalar == Scalar::Float;
        if let Some(kind) = plain.strip_prefix("sampler") {
            let one = |dim, array, shadow, multisample, external, since| {
                let known = version >= since && (is_float || (version >= 300 && !shadow && !external));
                known.then_some(Self::Sampler(Sampler { scalar, dim, array, shadow, multisample, external }))
            };
            return match kind {
                "2D" => one(Dim::D2, false, false, false, false, 100),
                "3D" => one(Dim::D3, false, false, false, false, 100),
                "Cube" => one(Dim::Cube, false, false, false, false, 100),
                "2DArray" => one(Dim::D2, true, false, false, false, 300),
                "2DShadow" => one(Dim::D2, false, true, false, false, 100),
                "CubeShadow" => one(Dim::Cube, false, true, false, false, 300),
                "2DArrayShadow" => one(Dim::D2, true, true, false, false, 300),
                "2DMS" => one(Dim::D2, false, false, true, false, 310),
                "2DMSArray" => one(Dim::D2, true, false, true, false, 310),
                "Buffer" => one(Dim::Buffer, false, false, false, false, 310),
                "CubeArray" => one(Dim::Cube, true, false, false, false, 310),
                "CubeArrayShadow" => one(Dim::Cube, true, true, false, false, 310),
                "ExternalOES" => one(Dim::D2, false, false, false, true, 100),
                _ => None,
            };
        }
        let one = |dim, array| (version >= 310).then_some(Self::Image(Image { scalar, dim, array }));
        match plain.strip_prefix("image")? {
            "2D" => one(Dim::D2, false),
            "3D" => one(Dim::D3, false),
            "Cube" => one(Dim::Cube, false),
            "2DArray" => one(Dim::D2, true),
            "Buffer" => one(Dim::Buffer, false),
            "CubeArray" => one(Dim::Cube, true),
            _ => None,
        }
    }
}

impl fmt::Display for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, prefix) = match self.scalar {
            Scalar::Float => ("float", ""),
            Scalar::Int => ("int", "i"),
            Scalar::Uint => ("uint", "u"),
            Scalar::Bool => ("bool", "b"),
        };
        match (self.columns, self.rows) {
            (1, 1) => f.write_str(name),
            (1, rows) => write!(f, "{prefix}vec{rows}"),
            (columns, rows) if columns == rows => write!(f, "mat{rows}"),
            (columns, rows) => write!(f, "mat{columns}x{rows}"),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let letter = |scalar| match scalar {
            Scalar::Int => "i",
            Scalar::Uint => "u",
            _ => "",
        };
        let dim = |dim| match dim {
            Dim::D2 => "2D",
            Dim::D3 => "3D",
            Dim::Cube => "Cube",
            Dim::Buffer => "Buffer",
        };
        match self {
            Self::Void => f.write_str("void"),
            Self::Value(shape) => shape.fmt(f),
            Self::Sampler(s) if s.external => f.write_str("samplerExternalOES"),
            Self::Sampler(s) => {
                let samples = if s.multisample { "MS" } else { "" };
                let array = if s.array { "Array" } else { "" };
                let shadow = if s.shadow { "Shadow" } else { "" };
                write!(f, "{}sampler{}{samples}{array}{shadow}", letter(s.scalar), dim(s.dim))
            }
            Self::Image(i) => {
                write!(f, "{}image{}{}", letter(i.scalar), dim(i.dim), if i.array { "Array" } else { "" })
            }
            Self::AtomicCounter => f.write_str("atomic_uint"),
            Self::Struct(s) => f.write_str(&s.name),
            Self::Array(of, len) => {
                // The outer size comes first.
                let (mut inner, mut sizes) =
                    (of, format!("[{}]", len.map_or(String::new(), |l| l.to_string())));
                while let Self::Array(next, len) = &**inner {
                    sizes += &format!("[{}]", len.map_or(String::new(), |l| l.to_string()));
                    inner = next;
                }
                write!(f, "{inner}{sizes}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_names_agree() {
        let words = [
            "float",
            "ivec3",
            "uvec2",
            "bvec4",
            "mat3",
            "mat2x4",
            "sampler2D",
            "usampler2DArray",
            "isampler3D",
            "samplerCubeShadow",
            "sampler2DArrayShadow",
            "sampler2DMS",
            "samplerExternalOES",
            "uimage2D",
            "imageCube",
            "atomic_uint",
            "samplerCubeArrayShadow",
            "iimageBuffer",
        ];
        for word in words {
            assert_eq!(Type::from_word(word, 320).unwrap().to_string(), word);
        }
        for word in ["mat5", "vec1", "usamplerCubeShadow", "image1D", "banana", "uvec22"] {
            assert_eq!(Type::from_word(word, 320), None, "{word}");
        }
        assert_eq!(Type::from_word("uint", 100), None);
        assert_eq!(Type::from_word("sampler2DArray", 100), None);
    }

    #[test]
    fn arrays_of_arrays_have_the_outer_size_first() {
        let inner = Type::array(Type::FLOAT, 2);
        let outer = Type::array(inner, 3);
        assert_eq!(outer.to_string(), "float[3][2]");
        assert_eq!((outer.components(), outer.innermost()), (6, (&Type::FLOAT, 6)));
    }
}
