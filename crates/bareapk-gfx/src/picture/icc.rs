//! Colour profiles in picture files: matrix and curves become a colour space. Profiles with tables count as sRGB.

use crate::color::{ColorSpace, Transfer};

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn fixed(b: &[u8], at: usize) -> Option<f32> {
    Some(u32_at(b, at)? as i32 as f32 / 65536.0)
}

/// Reads an ICC profile. `None` when it does not describe a simple space.
pub(super) fn parse(b: &[u8]) -> Option<ColorSpace> {
    let gray = b.get(16..20)? == b"GRAY";
    if !gray && b.get(16..20)? != b"RGB " || b.get(36..40)? != b"acsp" {
        return None;
    }
    let count = u32_at(b, 128)?.min(256) as usize;
    let tag = |name: &[u8; 4]| -> Option<&[u8]> {
        let at = (0..count).map(|i| 132 + i * 12).find(|at| b.get(*at..at + 4) == Some(&name[..]))?;
        let (from, len) = (u32_at(b, at + 4)? as usize, u32_at(b, at + 8)? as usize);
        b.get(from..from.checked_add(len)?)
    };
    let xyz = |name| -> Option<[f32; 3]> {
        let t = tag(name)?;
        Some([fixed(t, 8)?, fixed(t, 12)?, fixed(t, 16)?])
    };
    if gray {
        // Each channel is a part of the white point, so equal channels are gray.
        let (x, y, z) = (fixed(b, 68)?, fixed(b, 72)?, fixed(b, 76)?);
        let transfer = curve(tag(b"kTRC")?)?;
        return Some(ColorSpace { transfer, to_xyz: [x, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, z] }.settled());
    }
    let (r, g, bl) = (xyz(b"rXYZ")?, xyz(b"gXYZ")?, xyz(b"bXYZ")?);
    let transfer = curve(tag(b"rTRC")?)?;
    let to_xyz = [r[0], g[0], bl[0], r[1], g[1], bl[1], r[2], g[2], bl[2]];
    let space = ColorSpace { transfer, to_xyz };
    // The usual spaces get their exact numbers, so that nothing is converted without need.
    for known in [ColorSpace::SRGB, ColorSpace::DISPLAY_P3, ColorSpace::ADOBE_RGB] {
        if space.nearly(&known) {
            return Some(known);
        }
    }
    Some(space.settled())
}

fn curve(t: &[u8]) -> Option<Transfer> {
    match t.get(..4)? {
        b"para" => {
            let kind = u16::from_be_bytes(t.get(8..10)?.try_into().ok()?);
            let v = |i: usize| fixed(t, 12 + i * 4);
            let g = v(0)?;
            Some(match kind {
                0 => Transfer::gamma(g),
                1 => {
                    let (a, b) = (v(1)?, v(2)?);
                    Transfer { g, a, b, c: 0.0, d: -b / a, e: 0.0, f: 0.0 }
                }
                2 => {
                    let (a, b, c) = (v(1)?, v(2)?, v(3)?);
                    Transfer { g, a, b, c: 0.0, d: -b / a, e: c, f: c }
                }
                3 => Transfer { g, a: v(1)?, b: v(2)?, c: v(3)?, d: v(4)?, e: 0.0, f: 0.0 },
                4 => Transfer { g, a: v(1)?, b: v(2)?, c: v(3)?, d: v(4)?, e: v(5)?, f: v(6)? },
                _ => return None,
            })
        }
        b"curv" => {
            let n = u32_at(t, 8)? as usize;
            let value = |i: usize| Some(u16::from_be_bytes(t.get(12 + i * 2..14 + i * 2)?.try_into().ok()?));
            match n {
                0 => Some(Transfer::LINEAR),
                1 => Some(Transfer::gamma(value(0)? as f32 / 256.0)),
                _ => {
                    // A table: sRGB when it is near to it, else the power that fits in the middle.
                    let middle = value(n / 2)? as f32 / 65535.0;
                    let x = (n / 2) as f32 / (n - 1) as f32;
                    if (middle - Transfer::SRGB.to_linear(x)).abs() < 0.01 {
                        return Some(Transfer::SRGB);
                    }
                    (middle > 0.0).then(|| Transfer::gamma(middle.ln() / x.ln()))
                }
            }
        }
        _ => None,
    }
}

/// A profile that describes a space, for files that are written.
pub(super) fn write(space: &ColorSpace) -> Vec<u8> {
    let be = |v: f32| ((v * 65536.0).round() as i32).to_be_bytes();
    let xyz = |v: [f32; 3]| {
        let mut t = b"XYZ \0\0\0\0".to_vec();
        v.iter().for_each(|v| t.extend(be(*v)));
        t
    };
    let m = &space.to_xyz;
    let t = &space.transfer;
    let mut para = b"para\0\0\0\0\0\x04\0\0".to_vec();
    [t.g, t.a, t.b, t.c, t.d, t.e, t.f].iter().for_each(|v| para.extend(be(*v)));
    let text = |s: &str| {
        let mut t = b"mluc\0\0\0\0\0\0\0\x01\0\0\0\x0cenUS".to_vec();
        t.extend((s.len() as u32 * 2).to_be_bytes());
        t.extend(28u32.to_be_bytes());
        s.encode_utf16().for_each(|c| t.extend(c.to_be_bytes()));
        t.resize(t.len().next_multiple_of(4), 0);
        t
    };
    let tags: [(&[u8; 4], Vec<u8>); 9] = [
        (b"desc", text("RGB")),
        (b"cprt", text("CC0")),
        (b"wtpt", xyz([0.964_2, 1.0, 0.824_9])),
        (b"rXYZ", xyz([m[0], m[3], m[6]])),
        (b"gXYZ", xyz([m[1], m[4], m[7]])),
        (b"bXYZ", xyz([m[2], m[5], m[8]])),
        (b"rTRC", para.clone()),
        (b"gTRC", para.clone()),
        (b"bTRC", para),
    ];
    let mut out = vec![0u8; 128];
    out[8] = 4;
    out[12..24].copy_from_slice(b"mntrRGB XYZ ");
    out[36..40].copy_from_slice(b"acsp");
    out[68..80].copy_from_slice(&[be(0.964_2), be(1.0), be(0.824_9)].concat());
    out.extend((tags.len() as u32).to_be_bytes());
    let mut at = 132 + tags.len() * 12;
    for (name, data) in &tags {
        out.extend_from_slice(*name);
        out.extend((at as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        at += data.len();
    }
    tags.iter().for_each(|t| out.extend_from_slice(&t.1));
    let len = (out.len() as u32).to_be_bytes();
    out[..4].copy_from_slice(&len);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_profiles_are_read() {
        for s in [ColorSpace::SRGB, ColorSpace::DISPLAY_P3, ColorSpace::ADOBE_RGB] {
            assert_eq!(parse(&write(&s)), Some(s));
        }
        let b = parse(&write(&ColorSpace::BT2020)).unwrap();
        assert!(b.nearly(&ColorSpace::BT2020));
        assert!(parse(&[0; 200]).is_none());
        assert!(parse(b"").is_none());
    }
}
