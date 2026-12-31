//! Where the parts of a block lie in memory.

use super::tree::Packing;
use super::types::{Shape, Struct, Type};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Rules {
    /// Elements of arrays and structures start at multiples of 16.
    Std140,
    Std430,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Extent {
    pub align: u32,
    pub size: u32,
}

impl From<Packing> for Rules {
    /// Blocks whose layout the program does not know are packed as `std140`, too.
    fn from(packing: Packing) -> Self {
        if packing == Packing::Std430 { Self::Std430 } else { Self::Std140 }
    }
}

impl Rules {
    fn round(self, align: u32) -> u32 {
        if self == Self::Std140 { align.next_multiple_of(16) } else { align }
    }

    /// Bytes from one column of a matrix to the next, or from one row if it is stored that way.
    pub fn matrix_stride(self, shape: Shape, row_major: bool) -> u32 {
        self.round(vector_align(if row_major { shape.columns } else { shape.rows }))
    }

    pub fn array_stride(self, element: &Type, row_major: bool) -> u32 {
        let e = self.extent(element, row_major);
        e.size.next_multiple_of(self.round(e.align))
    }

    /// Size and alignment. Samplers and the like need no memory.
    pub fn extent(self, ty: &Type, row_major: bool) -> Extent {
        match ty {
            Type::Value(s) if s.is_matrix() => {
                let stride = self.matrix_stride(*s, row_major);
                Extent { align: stride, size: stride * u32::from(if row_major { s.rows } else { s.columns }) }
            }
            Type::Value(s) => Extent { align: vector_align(s.rows), size: 4 * u32::from(s.rows) },
            Type::Array(of, len) => {
                let align = self.round(self.extent(of, row_major).align);
                Extent { align, size: self.array_stride(of, row_major) * len.unwrap_or(0) }
            }
            Type::Struct(s) => self.offsets(s, row_major).1,
            _ => Extent { align: 1, size: 0 },
        }
    }

    /// The place of each member, and the extent of the whole. `row_major` counts for structures inside of a block, whose
    /// members do not say it themselves.
    pub fn offsets(self, s: &Struct, row_major: bool) -> (Vec<u32>, Extent) {
        let (mut at, mut align, mut out) = (0u32, 1, Vec::with_capacity(s.members.len()));
        for m in &s.members {
            let e = self.extent(&m.ty, m.row_major || row_major);
            align = align.max(e.align);
            at = m.offset.unwrap_or(at).next_multiple_of(e.align);
            out.push(at);
            at = at.saturating_add(e.size);
        }
        let align = self.round(align);
        (out, Extent { align, size: at.next_multiple_of(align) })
    }
}

fn vector_align(rows: u8) -> u32 {
    match rows {
        1 => 4,
        2 => 8,
        _ => 16,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::glsl::types::{Member, Precision, Scalar};

    #[test]
    fn members_lie_where_the_standard_says() {
        let float = |rows| Type::vector(Scalar::Float, rows);
        let matrix = |c, r| Type::Value(Shape::new(Scalar::Float, c, r));
        let types = [
            float(1),
            float(2),
            float(3),
            float(1),
            Type::array(float(1), 3),
            matrix(2, 2),
            matrix(3, 3),
            float(1),
        ];
        let member = |ty| Member {
            name: "m".into(),
            ty,
            row_major: false,
            offset: None,
            location: None,
            precision: Precision::None,
        };
        let s = Struct { name: "S".into(), members: types.into_iter().map(member).collect(), id: 0 };
        let (offsets, whole) = Rules::Std140.offsets(&s, false);
        assert_eq!(offsets, [0, 8, 16, 28, 32, 80, 112, 160]);
        assert_eq!(whole, Extent { align: 16, size: 176 });
        let (offsets, whole) = Rules::Std430.offsets(&s, false);
        assert_eq!(offsets, [0, 8, 16, 28, 32, 48, 64, 112]);
        assert_eq!(whole, Extent { align: 16, size: 128 });
        let ty = Type::array(Type::Struct(Arc::new(s)), 2);
        assert_eq!(Rules::Std430.extent(&ty, false).size, 256);
        assert_eq!(Rules::Std140.matrix_stride(Shape::new(Scalar::Float, 2, 3), true), 16);
    }
}
