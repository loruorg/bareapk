//! Functions and variables that the language has by itself.

mod texture;
mod variables;

pub use texture::{TextureCall, TextureOp, resolve as resolve_texture};
pub use variables::{Variable, constant, variable};

use std::sync::LazyLock;

use super::Stage;
use super::names::Names;
use super::types::{Dim, Image, Scalar, Shape, Type};

/// Functions that work on numbers, for each component where nothing else is said.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Math {
    Radians,
    Degrees,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Pow,
    Exp,
    Log,
    Exp2,
    Log2,
    Sqrt,
    InverseSqrt,
    Abs,
    Sign,
    Floor,
    Ceil,
    Trunc,
    /// To the nearest even number when both are equally near.
    Round,
    Fract,
    Mod,
    Min,
    Max,
    Clamp,
    Mix,
    /// `mix` with a `bool` for each component.
    Choose,
    Step,
    SmoothStep,
    IsNan,
    IsInf,
    Fma,
    /// Results in an argument: the whole part.
    Modf,
    /// The exponent.
    Frexp,
    Ldexp,
    /// The same bits with another type, which the result has.
    Bits,
    // Of whole vectors.
    Length,
    Distance,
    Dot,
    Cross,
    Normalize,
    FaceForward,
    Reflect,
    Refract,
    // Of matrices.
    MatrixCompMult,
    OuterProduct,
    Transpose,
    Determinant,
    Inverse,
    // Comparisons of vectors.
    LessThan,
    LessThanEqual,
    GreaterThan,
    GreaterThanEqual,
    Equal,
    NotEqual,
    Any,
    All,
    Not,
    // Numbers in the bits of others.
    PackSnorm2x16,
    PackUnorm2x16,
    PackHalf2x16,
    PackUnorm4x8,
    PackSnorm4x8,
    UnpackSnorm2x16,
    UnpackUnorm2x16,
    UnpackHalf2x16,
    UnpackUnorm4x8,
    UnpackSnorm4x8,
    // Bits of integers.
    BitfieldExtract,
    BitfieldInsert,
    BitfieldReverse,
    BitCount,
    FindLsb,
    FindMsb,
    /// Results in the last argument, or in the last two.
    AddCarry,
    SubBorrow,
    MulExtended,
    // Differences to the pixels beside.
    Dfdx,
    Dfdy,
    Fwidth,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AtomicOp {
    Add,
    Min,
    Max,
    And,
    Or,
    Xor,
    Exchange,
    CompareSwap,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CounterOp {
    Read,
    Increment,
    Decrement,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BarrierKind {
    /// All runs of the group come here before one goes on.
    Control,
    Storage,
    Shared,
    Image,
    Group,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Function {
    Math(Math),
    Texture(TextureCall),
    ImageSize,
    ImageLoad,
    ImageStore,
    ImageAtomic(AtomicOp),
    Atomic(AtomicOp),
    Counter(CounterOp),
    Barrier(BarrierKind),
    InterpolateAtCentroid,
    InterpolateAtSample,
    InterpolateAtOffset,
    EmitVertex,
    EndPrimitive,
}

impl Function {
    /// Whether a call does nothing but give a value.
    pub fn is_pure(self) -> bool {
        match self {
            Self::Math(m) => {
                !matches!(m, Math::Modf | Math::Frexp | Math::AddCarry | Math::SubBorrow | Math::MulExtended)
            }
            Self::Texture(_) | Self::ImageSize | Self::ImageLoad => true,
            Self::InterpolateAtCentroid | Self::InterpolateAtSample | Self::InterpolateAtOffset => true,
            _ => false,
        }
    }
}

/// What a function was found to be.
pub struct Found {
    pub function: Function,
    pub result: Type,
    /// Arguments that the function writes: one bit for each.
    pub writes: u32,
}

/// One line of the table: name, first version, result, arguments, meaning. The letters are
/// `F` `I` `U` `B` a number or vector of that type, all of the same size, `f` `i` `u` `b` one number,
/// `V` `W` `X` `Y` a vector, `2` `3` `4` a `vec` of that size. `>` stands before an argument that is written.
type Line = (&'static str, u32, char, &'static str, Math);

const TABLE: &[Line] = &[
    ("radians", 100, 'F', "F", Math::Radians),
    ("degrees", 100, 'F', "F", Math::Degrees),
    ("sin", 100, 'F', "F", Math::Sin),
    ("cos", 100, 'F', "F", Math::Cos),
    ("tan", 100, 'F', "F", Math::Tan),
    ("asin", 100, 'F', "F", Math::Asin),
    ("acos", 100, 'F', "F", Math::Acos),
    ("atan", 100, 'F', "FF", Math::Atan2),
    ("atan", 100, 'F', "F", Math::Atan),
    ("sinh", 300, 'F', "F", Math::Sinh),
    ("cosh", 300, 'F', "F", Math::Cosh),
    ("tanh", 300, 'F', "F", Math::Tanh),
    ("asinh", 300, 'F', "F", Math::Asinh),
    ("acosh", 300, 'F', "F", Math::Acosh),
    ("atanh", 300, 'F', "F", Math::Atanh),
    ("pow", 100, 'F', "FF", Math::Pow),
    ("exp", 100, 'F', "F", Math::Exp),
    ("log", 100, 'F', "F", Math::Log),
    ("exp2", 100, 'F', "F", Math::Exp2),
    ("log2", 100, 'F', "F", Math::Log2),
    ("sqrt", 100, 'F', "F", Math::Sqrt),
    ("inversesqrt", 100, 'F', "F", Math::InverseSqrt),
    ("abs", 100, 'F', "F", Math::Abs),
    ("abs", 300, 'I', "I", Math::Abs),
    ("sign", 100, 'F', "F", Math::Sign),
    ("sign", 300, 'I', "I", Math::Sign),
    ("floor", 100, 'F', "F", Math::Floor),
    ("ceil", 100, 'F', "F", Math::Ceil),
    ("trunc", 300, 'F', "F", Math::Trunc),
    ("round", 300, 'F', "F", Math::Round),
    ("roundEven", 300, 'F', "F", Math::Round),
    ("fract", 100, 'F', "F", Math::Fract),
    ("mod", 100, 'F', "FF", Math::Mod),
    ("mod", 100, 'F', "Ff", Math::Mod),
    ("modf", 300, 'F', "F>F", Math::Modf),
    ("min", 100, 'F', "FF", Math::Min),
    ("min", 100, 'F', "Ff", Math::Min),
    ("min", 300, 'I', "II", Math::Min),
    ("min", 300, 'I', "Ii", Math::Min),
    ("min", 300, 'U', "UU", Math::Min),
    ("min", 300, 'U', "Uu", Math::Min),
    ("max", 100, 'F', "FF", Math::Max),
    ("max", 100, 'F', "Ff", Math::Max),
    ("max", 300, 'I', "II", Math::Max),
    ("max", 300, 'I', "Ii", Math::Max),
    ("max", 300, 'U', "UU", Math::Max),
    ("max", 300, 'U', "Uu", Math::Max),
    ("clamp", 100, 'F', "FFF", Math::Clamp),
    ("clamp", 100, 'F', "Fff", Math::Clamp),
    ("clamp", 300, 'I', "III", Math::Clamp),
    ("clamp", 300, 'I', "Iii", Math::Clamp),
    ("clamp", 300, 'U', "UUU", Math::Clamp),
    ("clamp", 300, 'U', "Uuu", Math::Clamp),
    ("mix", 100, 'F', "FFF", Math::Mix),
    ("mix", 100, 'F', "FFf", Math::Mix),
    ("mix", 300, 'F', "FFB", Math::Choose),
    ("mix", 310, 'I', "IIB", Math::Choose),
    ("mix", 310, 'U', "UUB", Math::Choose),
    ("mix", 310, 'B', "BBB", Math::Choose),
    ("step", 100, 'F', "FF", Math::Step),
    ("step", 100, 'F', "fF", Math::Step),
    ("smoothstep", 100, 'F', "FFF", Math::SmoothStep),
    ("smoothstep", 100, 'F', "ffF", Math::SmoothStep),
    ("isnan", 300, 'B', "F", Math::IsNan),
    ("isinf", 300, 'B', "F", Math::IsInf),
    ("floatBitsToInt", 300, 'I', "F", Math::Bits),
    ("floatBitsToUint", 300, 'U', "F", Math::Bits),
    ("intBitsToFloat", 300, 'F', "I", Math::Bits),
    ("uintBitsToFloat", 300, 'F', "U", Math::Bits),
    ("fma", 320, 'F', "FFF", Math::Fma),
    ("frexp", 310, 'F', "F>I", Math::Frexp),
    ("ldexp", 310, 'F', "FI", Math::Ldexp),
    ("packSnorm2x16", 300, 'u', "2", Math::PackSnorm2x16),
    ("packUnorm2x16", 300, 'u', "2", Math::PackUnorm2x16),
    ("packHalf2x16", 300, 'u', "2", Math::PackHalf2x16),
    ("packUnorm4x8", 310, 'u', "4", Math::PackUnorm4x8),
    ("packSnorm4x8", 310, 'u', "4", Math::PackSnorm4x8),
    ("unpackSnorm2x16", 300, '2', "u", Math::UnpackSnorm2x16),
    ("unpackUnorm2x16", 300, '2', "u", Math::UnpackUnorm2x16),
    ("unpackHalf2x16", 300, '2', "u", Math::UnpackHalf2x16),
    ("unpackUnorm4x8", 310, '4', "u", Math::UnpackUnorm4x8),
    ("unpackSnorm4x8", 310, '4', "u", Math::UnpackSnorm4x8),
    ("length", 100, 'f', "F", Math::Length),
    ("distance", 100, 'f', "FF", Math::Distance),
    ("dot", 100, 'f', "FF", Math::Dot),
    ("cross", 100, '3', "33", Math::Cross),
    ("normalize", 100, 'F', "F", Math::Normalize),
    ("faceforward", 100, 'F', "FFF", Math::FaceForward),
    ("reflect", 100, 'F', "FF", Math::Reflect),
    ("refract", 100, 'F', "FFf", Math::Refract),
    ("lessThan", 100, 'Y', "VV", Math::LessThan),
    ("lessThan", 100, 'Y', "WW", Math::LessThan),
    ("lessThan", 300, 'Y', "XX", Math::LessThan),
    ("lessThanEqual", 100, 'Y', "VV", Math::LessThanEqual),
    ("lessThanEqual", 100, 'Y', "WW", Math::LessThanEqual),
    ("lessThanEqual", 300, 'Y', "XX", Math::LessThanEqual),
    ("greaterThan", 100, 'Y', "VV", Math::GreaterThan),
    ("greaterThan", 100, 'Y', "WW", Math::GreaterThan),
    ("greaterThan", 300, 'Y', "XX", Math::GreaterThan),
    ("greaterThanEqual", 100, 'Y', "VV", Math::GreaterThanEqual),
    ("greaterThanEqual", 100, 'Y', "WW", Math::GreaterThanEqual),
    ("greaterThanEqual", 300, 'Y', "XX", Math::GreaterThanEqual),
    ("equal", 100, 'Y', "VV", Math::Equal),
    ("equal", 100, 'Y', "WW", Math::Equal),
    ("equal", 300, 'Y', "XX", Math::Equal),
    ("equal", 100, 'Y', "YY", Math::Equal),
    ("notEqual", 100, 'Y', "VV", Math::NotEqual),
    ("notEqual", 100, 'Y', "WW", Math::NotEqual),
    ("notEqual", 300, 'Y', "XX", Math::NotEqual),
    ("notEqual", 100, 'Y', "YY", Math::NotEqual),
    ("any", 100, 'b', "Y", Math::Any),
    ("all", 100, 'b', "Y", Math::All),
    ("not", 100, 'Y', "Y", Math::Not),
    ("bitfieldExtract", 310, 'I', "Iii", Math::BitfieldExtract),
    ("bitfieldExtract", 310, 'U', "Uii", Math::BitfieldExtract),
    ("bitfieldInsert", 310, 'I', "IIii", Math::BitfieldInsert),
    ("bitfieldInsert", 310, 'U', "UUii", Math::BitfieldInsert),
    ("bitfieldReverse", 310, 'I', "I", Math::BitfieldReverse),
    ("bitfieldReverse", 310, 'U', "U", Math::BitfieldReverse),
    ("bitCount", 310, 'I', "I", Math::BitCount),
    ("bitCount", 310, 'I', "U", Math::BitCount),
    ("findLSB", 310, 'I', "I", Math::FindLsb),
    ("findLSB", 310, 'I', "U", Math::FindLsb),
    ("findMSB", 310, 'I', "I", Math::FindMsb),
    ("findMSB", 310, 'I', "U", Math::FindMsb),
    ("uaddCarry", 310, 'U', "UU>U", Math::AddCarry),
    ("usubBorrow", 310, 'U', "UU>U", Math::SubBorrow),
    ("umulExtended", 310, 'v', "UU>U>U", Math::MulExtended),
    ("imulExtended", 310, 'v', "II>I>I", Math::MulExtended),
    ("dFdx", 300, 'F', "F", Math::Dfdx),
    ("dFdy", 300, 'F', "F", Math::Dfdy),
    ("fwidth", 300, 'F', "F", Math::Fwidth),
];

/// What a function may use, besides its version.
pub struct Scope<'a> {
    pub stage: Stage,
    pub version: u32,
    pub extensions: &'a [&'static str],
}

impl Scope<'_> {
    pub fn has(&self, extension: &str) -> bool {
        self.extensions.contains(&extension)
    }

    /// The extension under one of the names that two groups gave it.
    pub fn has_either(&self, name: &str) -> bool {
        self.extensions.iter().any(|e| {
            e.strip_prefix("GL_OES_").or_else(|| e.strip_prefix("GL_EXT_")).is_some_and(|e| e == name)
        })
    }

    fn allows(&self, since: u32, math: Math) -> bool {
        match math {
            Math::Dfdx | Math::Dfdy | Math::Fwidth => {
                self.stage == Stage::Fragment
                    && (self.version >= 300 || self.has("GL_OES_standard_derivatives"))
            }
            Math::Fma => self.version >= 320 || (self.version >= 310 && self.has_either("gpu_shader5")),
            _ => self.version >= since,
        }
    }
}

/// The first line and the number of lines for each name.
static PLACES: LazyLock<Names<&str, (usize, usize)>> = LazyLock::new(|| {
    let mut all = Names::<&str, (usize, usize)>::default();
    for (i, line) in TABLE.iter().enumerate() {
        all.entry(line.0).or_insert((i, 0)).1 += 1;
    }
    all
});

/// The lines of the table for a name that a shader can use.
fn lines<'a>(name: &str, scope: &'a Scope<'_>) -> impl Iterator<Item = &'static Line> + use<'a> {
    let (first, count) = PLACES.get(name).copied().unwrap_or_default();
    TABLE[first..first + count].iter().filter(|l| scope.allows(l.1, l.4))
}

/// Compares an argument with a letter of the table. `size` is that of the capital letters so far.
fn fits(letter: char, ty: &Type, size: &mut Option<u8>) -> bool {
    let Some(shape) = ty.shape().filter(|s| !s.is_matrix()) else { return false };
    if let Some(rows) = letter.to_digit(10) {
        return shape == Shape::vector(Scalar::Float, rows as u8);
    }
    let scalar = match letter.to_ascii_uppercase() {
        'F' | 'V' => Scalar::Float,
        'I' | 'W' => Scalar::Int,
        'U' | 'X' => Scalar::Uint,
        _ => Scalar::Bool,
    };
    if shape.scalar != scalar {
        return false;
    }
    if letter.is_ascii_lowercase() {
        return shape.rows == 1;
    }
    let long_enough = !matches!(letter, 'V'..='Y') || shape.rows > 1;
    long_enough && *size.get_or_insert(shape.rows) == shape.rows
}

fn result_of(letter: char, size: u8) -> Type {
    let scalar = match letter.to_ascii_uppercase() {
        'F' => Scalar::Float,
        'I' => Scalar::Int,
        'U' => Scalar::Uint,
        'B' | 'Y' => Scalar::Bool,
        'V' => return Type::Void,
        digit => return Type::vector(Scalar::Float, digit.to_digit(10).unwrap_or(1) as u8),
    };
    Type::vector(scalar, if letter.is_ascii_lowercase() { 1 } else { size })
}

/// Whether the language has a function of this name, with any arguments.
pub fn is_function(name: &str, scope: &Scope<'_>) -> bool {
    lines(name, scope).next().is_some()
        || matches!(name, "matrixCompMult")
        || (scope.version >= 300 && matches!(name, "outerProduct" | "transpose" | "determinant" | "inverse"))
        || texture::is_function(name, scope)
        || special(name, scope).is_some()
}

/// Finds the function for a call. None when there is none with these arguments.
pub fn resolve(name: &str, args: &[Type], scope: &Scope<'_>) -> Option<Found> {
    for (_, _, result, wanted, math) in lines(name, scope) {
        let (mut size, mut writes, mut count, mut next_written) = (None, 0, 0, false);
        let mut good = true;
        for letter in wanted.chars() {
            if letter == '>' {
                next_written = true;
                continue;
            }
            good &= args.get(count).is_some_and(|a| fits(letter, a, &mut size));
            writes |= u32::from(std::mem::take(&mut next_written)) << count;
            count += 1;
        }
        if good && count == args.len() {
            let result = result_of(*result, size.unwrap_or(1));
            return Some(Found { function: Function::Math(*math), result, writes });
        }
    }
    matrix_function(name, args, scope)
        .or_else(|| texture::resolve(name, args, scope))
        .or_else(|| special(name, scope).and_then(|s| resolve_special(s, args, scope)))
}

fn matrix_function(name: &str, args: &[Type], scope: &Scope<'_>) -> Option<Found> {
    let shapes: Vec<_> = args.iter().map(Type::shape).collect::<Option<_>>()?;
    let (math, result) = match (name, &shapes[..]) {
        ("matrixCompMult", [a, b]) if a == b && a.is_matrix() => (Math::MatrixCompMult, *a),
        _ if scope.version < 300 => return None,
        ("outerProduct", [a, b])
            if a.is_vector() && b.is_vector() && a.scalar == Scalar::Float && b.scalar == Scalar::Float =>
        {
            (Math::OuterProduct, Shape::new(Scalar::Float, b.rows, a.rows))
        }
        ("transpose", [a]) if a.is_matrix() => {
            (Math::Transpose, Shape::new(Scalar::Float, a.rows, a.columns))
        }
        ("determinant", [a]) if a.is_matrix() && a.rows == a.columns => {
            (Math::Determinant, Shape::vector(Scalar::Float, 1))
        }
        ("inverse", [a]) if a.is_matrix() && a.rows == a.columns => (Math::Inverse, *a),
        _ => return None,
    };
    Some(Found { function: Function::Math(math), result: Type::Value(result), writes: 0 })
}

/// Functions with effects, and those on images.
fn special(name: &str, scope: &Scope<'_>) -> Option<Function> {
    let compute = scope.stage == Stage::Compute;
    if scope.version < 310 {
        return None;
    }
    let atomic = |name: &str| {
        Some(match name {
            "Add" => AtomicOp::Add,
            "Min" => AtomicOp::Min,
            "Max" => AtomicOp::Max,
            "And" => AtomicOp::And,
            "Or" => AtomicOp::Or,
            "Xor" => AtomicOp::Xor,
            "Exchange" => AtomicOp::Exchange,
            "CompSwap" => AtomicOp::CompareSwap,
            _ => return None,
        })
    };
    let counter = match name {
        "atomicCounter" => Some(CounterOp::Read),
        "atomicCounterIncrement" => Some(CounterOp::Increment),
        "atomicCounterDecrement" => Some(CounterOp::Decrement),
        _ => None,
    };
    if let Some(op) = counter {
        return Some(Function::Counter(op));
    }
    if let Some(op) = name.strip_prefix("imageAtomic").and_then(atomic) {
        let known = scope.version >= 320 || scope.has("GL_OES_shader_image_atomic");
        return known.then_some(Function::ImageAtomic(op));
    }
    if let Some(op) = name.strip_prefix("atomic").and_then(atomic) {
        return Some(Function::Atomic(op));
    }
    let geometry = scope.stage == Stage::Geometry;
    let interpolates = scope.stage == Stage::Fragment
        && (scope.version >= 320 || scope.has("GL_OES_shader_multisample_interpolation"));
    Some(match name {
        "imageSize" => Function::ImageSize,
        "imageLoad" => Function::ImageLoad,
        "imageStore" => Function::ImageStore,
        "barrier" if compute || scope.stage == Stage::TessControl => Function::Barrier(BarrierKind::Control),
        "memoryBarrier" => Function::Barrier(BarrierKind::Group),
        "memoryBarrierAtomicCounter" | "memoryBarrierBuffer" => Function::Barrier(BarrierKind::Storage),
        "memoryBarrierImage" => Function::Barrier(BarrierKind::Image),
        "memoryBarrierShared" if compute => Function::Barrier(BarrierKind::Shared),
        "groupMemoryBarrier" if compute => Function::Barrier(BarrierKind::Group),
        "EmitVertex" if geometry => Function::EmitVertex,
        "EndPrimitive" if geometry => Function::EndPrimitive,
        "interpolateAtCentroid" if interpolates => Function::InterpolateAtCentroid,
        "interpolateAtSample" if interpolates => Function::InterpolateAtSample,
        "interpolateAtOffset" if interpolates => Function::InterpolateAtOffset,
        _ => return None,
    })
}

/// The type of the coordinates of an image.
fn image_place(image: Image) -> Type {
    let rows = match image.dim {
        Dim::Buffer => 1,
        Dim::D2 => 2 + u8::from(image.array),
        Dim::D3 | Dim::Cube => 3,
    };
    Type::vector(Scalar::Int, rows)
}

fn resolve_special(function: Function, args: &[Type], scope: &Scope<'_>) -> Option<Found> {
    let found = |result| Some(Found { function, result, writes: 0 });
    let integer = |t: &Type| *t == Type::INT || *t == Type::UINT;
    let float = |t: &Type| t.shape().is_some_and(|s| s.scalar == Scalar::Float && s.columns == 1);
    match (function, args) {
        (Function::ImageSize, [Type::Image(i)]) => {
            let rows = match i.dim {
                Dim::Buffer => 1,
                Dim::D2 | Dim::Cube => 2 + u8::from(i.array),
                Dim::D3 => 3,
            };
            found(Type::vector(Scalar::Int, rows))
        }
        (Function::ImageLoad, [Type::Image(i), at]) if *at == image_place(*i) => {
            found(Type::vector(i.scalar, 4))
        }
        (Function::ImageStore, [Type::Image(i), at, value])
            if *at == image_place(*i) && *value == Type::vector(i.scalar, 4) =>
        {
            found(Type::Void)
        }
        (Function::ImageAtomic(op), [Type::Image(i), at, values @ ..]) if *at == image_place(*i) => {
            let value = Type::vector(i.scalar, 1);
            let count = if op == AtomicOp::CompareSwap { 2 } else { 1 };
            let known = i.scalar != Scalar::Float || op == AtomicOp::Exchange;
            (known && values.len() == count && values.iter().all(|v| *v == value))
                .then(|| found(value))
                .flatten()
        }
        (Function::Atomic(op), [memory, values @ ..]) if integer(memory) => {
            let count = if op == AtomicOp::CompareSwap { 2 } else { 1 };
            (values.len() == count && values.iter().all(|v| v == memory)).then_some(Found {
                function,
                result: memory.clone(),
                writes: 1,
            })
        }
        (Function::Counter(_), [Type::AtomicCounter]) => found(Type::UINT),
        (Function::Barrier(_) | Function::EmitVertex | Function::EndPrimitive, []) => found(Type::Void),
        (Function::InterpolateAtCentroid, [a]) if float(a) => found(a.clone()),
        (Function::InterpolateAtSample, [a, i]) if float(a) && *i == Type::INT => found(a.clone()),
        (Function::InterpolateAtOffset, [a, o]) if float(a) && *o == Type::vector(Scalar::Float, 2) => {
            found(a.clone())
        }
        _ => {
            let _ = scope;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VEC3: Type = Type::vector(Scalar::Float, 3);

    fn find(name: &str, args: &[Type], version: u32) -> Option<(Function, String, u32)> {
        let scope = Scope { stage: Stage::Fragment, version, extensions: &[] };
        resolve(name, args, &scope).map(|f| (f.function, f.result.to_string(), f.writes))
    }

    #[test]
    fn overloads_are_told_apart() {
        let math = |m, result: &str, writes| Some((Function::Math(m), result.to_owned(), writes));
        assert_eq!(find("atan", &[VEC3, VEC3], 100), math(Math::Atan2, "vec3", 0));
        assert_eq!(find("max", &[VEC3, Type::FLOAT], 100), math(Math::Max, "vec3", 0));
        assert_eq!(find("max", &[Type::FLOAT, VEC3], 100), None);
        assert_eq!(find("dot", &[VEC3, VEC3], 100), math(Math::Dot, "float", 0));
        assert_eq!(find("modf", &[VEC3, VEC3], 300), math(Math::Modf, "vec3", 2));
        assert_eq!(find("abs", &[Type::INT], 100), None);
        assert_eq!(find("lessThan", &[VEC3, VEC3], 100), math(Math::LessThan, "bvec3", 0));
        assert_eq!(find("lessThan", &[Type::FLOAT, Type::FLOAT], 100), None);
        assert_eq!(find("umulExtended", &vec![Type::UINT; 4], 310), math(Math::MulExtended, "void", 12));
        assert_eq!(find("dFdx", &[VEC3], 100), None);
        assert_eq!(find("outerProduct", &[VEC3, Type::vector(Scalar::Float, 2)], 300).unwrap().1, "mat2x3");
    }
}
