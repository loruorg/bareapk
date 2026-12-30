//! Vertices as lists of numbers.

use super::{Element, Number, Topology};
use crate::pixels::half;

/// Turns a list of vertices into lines or triangles that stand alone. `last_first` puts the last corner of each into the
/// first place, because OpenGL takes numbers that are not blended from the last one, and the card from the first one.
pub fn alone(t: Topology, list: &[u32], restart: Option<u32>, last_first: bool) -> Vec<u32> {
    let mut out = Vec::with_capacity(list.len() * 3);
    let mut one = |part: &[u32]| {
        let n = part.len();
        let mut line = |a: u32, b: u32| out.extend(if last_first { [b, a] } else { [a, b] });
        match t {
            Topology::Points => return out.extend(part),
            Topology::Lines => return part.as_chunks::<2>().0.iter().for_each(|l| line(l[0], l[1])),
            Topology::LineStrip => return part.windows(2).for_each(|l| line(l[0], l[1])),
            Topology::LineLoop => {
                part.windows(2).for_each(|l| line(l[0], l[1]));
                if n > 1 {
                    line(part[n - 1], part[0]);
                }
                return;
            }
            _ => {}
        }
        let mut triangle =
            |a: u32, b: u32, c: u32| out.extend(if last_first { [c, a, b] } else { [a, b, c] });
        match t {
            Topology::Triangles => part.as_chunks::<3>().0.iter().for_each(|t| triangle(t[0], t[1], t[2])),
            Topology::TriangleStrip => part.windows(3).enumerate().for_each(|(i, t)| {
                // Every second triangle goes the other way around.
                if i % 2 == 0 { triangle(t[0], t[1], t[2]) } else { triangle(t[1], t[0], t[2]) }
            }),
            Topology::TriangleFan if n > 2 => {
                part[1..].windows(2).for_each(|t| triangle(part[0], t[0], t[1]));
            }
            _ => {}
        }
    };
    match restart {
        Some(stop) => list.split(|i| *i == stop).for_each(&mut one),
        None => one(list),
    }
    out
}

/// Reads one number of an attribute as a float.
fn number(e: Element, b: &[u8]) -> f32 {
    let short = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let (value, most) = match e.number {
        Number::I8 => (f64::from(b[0] as i8), 127.0),
        Number::U8 => (f64::from(b[0]), 255.0),
        Number::I16 => (f64::from(short(b) as i16), 32767.0),
        Number::U16 => (f64::from(short(b)), 65535.0),
        Number::I32 => (f64::from(word(b) as i32), 2_147_483_647.0),
        Number::U32 => (f64::from(word(b)), 4_294_967_295.0),
        Number::F16 => return half::to_f32(short(b)),
        Number::Fixed => return (f64::from(word(b) as i32) / 65536.0) as f32,
        _ => return f32::from_bits(word(b)),
    };
    if e.normalized { (value / most).max(-1.0) as f32 } else { value as f32 }
}

/// Reads an attribute of a vertex as four numbers with 32 bits.
pub fn read(e: Element, b: &[u8]) -> [u32; 4] {
    let one = if e.integer { 1 } else { 1.0f32.to_bits() };
    let mut out = [0, 0, 0, one];
    if matches!(e.number, Number::I2101010 | Number::U2101010) {
        let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        for (i, (to, bits)) in out.iter_mut().zip([10u32, 10, 10, 2]).enumerate() {
            let part = v >> (10 * i) & ((1 << bits) - 1);
            let (value, most) = if e.number == Number::I2101010 {
                let shift = 32 - bits;
                (((part << shift) as i32 >> shift) as f32, ((1u32 << (bits - 1)) - 1) as f32)
            } else {
                (part as f32, ((1u32 << bits) - 1) as f32)
            };
            *to = if e.normalized { (value / most).max(-1.0) } else { value }.to_bits();
        }
        return out;
    }
    let size = e.number.bytes(1) as usize;
    for (to, b) in out.iter_mut().zip(b.chunks_exact(size)).take(e.count.into()) {
        *to = if e.integer {
            match e.number {
                Number::I8 => i32::from(b[0] as i8) as u32,
                Number::U8 => b[0].into(),
                Number::I16 => i32::from(u16::from_le_bytes([b[0], b[1]]) as i16) as u32,
                Number::U16 => u16::from_le_bytes([b[0], b[1]]).into(),
                _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            }
        } else {
            number(e, b).to_bits()
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_are_taken_apart() {
        let list = [0, 1, 2, 3];
        assert_eq!(alone(Topology::TriangleFan, &list, None, false), [0, 1, 2, 0, 2, 3]);
        assert_eq!(alone(Topology::TriangleStrip, &list, None, false), [0, 1, 2, 2, 1, 3]);
        assert_eq!(alone(Topology::TriangleStrip, &list, None, true), [2, 0, 1, 3, 2, 1]);
        assert_eq!(alone(Topology::LineLoop, &list, None, false), [0, 1, 1, 2, 2, 3, 3, 0]);
        assert_eq!(alone(Topology::LineStrip, &[0, 1, 9, 2, 3], Some(9), true), [1, 0, 3, 2]);
        assert_eq!(alone(Topology::Triangles, &[0, 1, 9, 2, 3, 4], Some(9), false), [2, 3, 4]);
    }

    #[test]
    fn attributes_become_numbers() {
        let e = |number, count, normalized, integer| Element { number, count, normalized, integer };
        let floats = |e, b: &[u8]| read(e, b).map(f32::from_bits);
        assert_eq!(floats(e(Number::U8, 3, true, false), &[255, 0, 51]), [1.0, 0.0, 0.2, 1.0]);
        assert_eq!(floats(e(Number::I16, 1, false, false), &(-3i16).to_le_bytes()), [-3.0, 0.0, 0.0, 1.0]);
        assert_eq!(
            floats(e(Number::Fixed, 1, false, false), &0x18000i32.to_le_bytes()),
            [1.5, 0.0, 0.0, 1.0]
        );
        assert_eq!(read(e(Number::I8, 2, false, true), &[255, 7]), [u32::MAX, 7, 0, 1]);
        let v = 511u32 | 0x200 << 10 | 1 << 30;
        assert_eq!(floats(e(Number::I2101010, 4, true, false), &v.to_le_bytes()), [1.0, -1.0, 0.0, 1.0]);
    }
}
