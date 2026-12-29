//! Values of resources and XML attributes.

/// The kinds of a [`Value`], with the numbers of `android.util.TypedValue`.
pub mod kind {
    pub const NULL: u8 = 0x00;
    pub const REFERENCE: u8 = 0x01;
    pub const ATTRIBUTE: u8 = 0x02;
    pub const STRING: u8 = 0x03;
    pub const FLOAT: u8 = 0x04;
    pub const DIMENSION: u8 = 0x05;
    pub const FRACTION: u8 = 0x06;
    pub const DYNAMIC_REFERENCE: u8 = 0x07;
    pub const DYNAMIC_ATTRIBUTE: u8 = 0x08;
    pub const INT_DEC: u8 = 0x10;
    pub const INT_HEX: u8 = 0x11;
    pub const INT_BOOLEAN: u8 = 0x12;
    pub const INT_COLOR_ARGB8: u8 = 0x1c;
    pub const INT_COLOR_RGB8: u8 = 0x1d;
    pub const INT_COLOR_ARGB4: u8 = 0x1e;
    pub const INT_COLOR_RGB4: u8 = 0x1f;
    pub const FIRST_INT: u8 = INT_DEC;
    pub const LAST_INT: u8 = INT_COLOR_RGB4;
}

/// `data` of a [`kind::NULL`] that says "empty" on purpose, written `@empty`.
pub const EMPTY: u32 = 1;

/// A raw value: what the 32 bits mean depends on the kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Value {
    pub kind: u8,
    pub data: u32,
}

impl Value {
    pub(crate) fn read(data: &[u8], at: usize) -> Option<Self> {
        let raw: [u8; 8] = crate::le::array(data, at)?;
        Some(Self { kind: raw[3], data: u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) })
    }

    pub fn reference(id: u32) -> Self {
        Self { kind: kind::REFERENCE, data: id }
    }

    pub fn is_null(&self) -> bool {
        self.kind == kind::NULL
    }

    pub fn is_int(&self) -> bool {
        (kind::FIRST_INT..=kind::LAST_INT).contains(&self.kind)
    }

    pub fn is_reference(&self) -> bool {
        matches!(self.kind, kind::REFERENCE | kind::DYNAMIC_REFERENCE)
    }

    /// The text of a value that is not a string, as `TypedValue.coerceToString` gives it.
    pub fn to_text(self) -> Option<String> {
        const UNITS: [&str; 6] = ["px", "dip", "sp", "pt", "in", "mm"];
        const PARTS: [&str; 2] = ["%", "%p"];
        let unit = (self.data & 15) as usize;
        Some(match self.kind {
            kind::NULL | kind::STRING => return None,
            kind::REFERENCE | kind::DYNAMIC_REFERENCE => format!("@{}", self.data as i32),
            kind::ATTRIBUTE | kind::DYNAMIC_ATTRIBUTE => format!("?{}", self.data as i32),
            kind::FLOAT => java_float(f32::from_bits(self.data)),
            kind::DIMENSION => format!("{}{}", java_float(complex(self.data)), UNITS.get(unit)?),
            kind::FRACTION => format!("{}{}", java_float(complex(self.data) * 100.0), PARTS.get(unit)?),
            kind::INT_HEX => format!("0x{:x}", self.data),
            kind::INT_BOOLEAN => (self.data != 0).to_string(),
            kind::INT_COLOR_ARGB8..=kind::INT_COLOR_RGB4 => format!("#{:x}", self.data),
            kind::FIRST_INT..=kind::LAST_INT => (self.data as i32).to_string(),
            _ => return None,
        })
    }
}

/// The number in a dimension or fraction, without its unit.
pub fn complex(data: u32) -> f32 {
    const SCALE: [f32; 4] = [1.0 / 256.0, 1.0 / 32768.0, 1.0 / 8_388_608.0, 1.0 / 2_147_483_648.0];
    ((data & 0xffff_ff00) as i32) as f32 * SCALE[(data >> 4 & 3) as usize]
}

/// Java writes a whole number with `.0`.
fn java_float(value: f32) -> String {
    if value.fract() == 0.0 && value.abs() < 1e7 { format!("{value:.1}") } else { value.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_and_fractions() {
        let text = |kind, data| Value { kind, data }.to_text().unwrap();
        assert_eq!(text(kind::DIMENSION, 0x0000_1001), "16.0dip");
        assert_eq!(text(kind::DIMENSION, 0xffff_ff01), "-1.0dip");
        assert_eq!(text(kind::DIMENSION, 0x0000_0002), "0.0sp");
        assert_eq!(text(kind::FRACTION, 0x4000_0030), "50.0%");
        assert_eq!(text(kind::INT_COLOR_ARGB8, 0xff00_00ff), "#ff0000ff");
        assert_eq!(text(kind::INT_BOOLEAN, 0xffff_ffff), "true");
        assert_eq!(text(kind::INT_DEC, 0xffff_ffff), "-1");
    }
}
