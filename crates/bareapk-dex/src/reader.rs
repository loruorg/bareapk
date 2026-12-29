use crate::error::{Error, Result};

/// Reads little-endian values and LEB128 numbers from a position in the file.
#[derive(Clone, Copy, Debug)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    what: &'static str,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], pos: usize, what: &'static str) -> Self {
        Reader { data, pos, what }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn truncated(&self) -> Error {
        Error::Truncated { what: self.what, offset: self.pos }
    }

    pub fn invalid(&self) -> Error {
        Error::Invalid { what: self.what, offset: self.pos }
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(|| self.truncated())?;
        let part = self.data.get(self.pos..end).ok_or_else(|| self.truncated())?;
        self.pos = end;
        Ok(part)
    }

    pub fn u8(&mut self) -> Result<u8> {
        let b = *self.data.get(self.pos).ok_or_else(|| self.truncated())?;
        self.pos += 1;
        Ok(b)
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.bytes(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.bytes(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn uleb(&mut self) -> Result<u32> {
        let mut value = 0u32;
        for shift in [0, 7, 14, 21, 28] {
            let b = self.u8()?;
            value |= u32::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(self.invalid())
    }

    /// ULEB128 plus one, so that -1 fits in one byte.
    pub fn uleb_p1(&mut self) -> Result<Option<u32>> {
        Ok(self.uleb()?.checked_sub(1))
    }

    pub fn sleb(&mut self) -> Result<i32> {
        let mut value = 0i64;
        let mut shift = 0;
        loop {
            let b = self.u8()?;
            value |= i64::from(b & 0x7f) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                if b & 0x40 != 0 {
                    value -= 1 << shift;
                }
                return Ok(value as i32);
            }
            if shift == 35 {
                return Err(self.invalid());
            }
        }
    }

    /// `size` little-endian bytes, with the sign of the last one.
    pub fn sized_signed(&mut self, size: usize) -> Result<i64> {
        let bytes = self.bytes(size)?;
        let mut value = if bytes.last().is_some_and(|b| b & 0x80 != 0) { -1i64 } else { 0 };
        for b in bytes.iter().rev() {
            value = value << 8 | i64::from(*b);
        }
        Ok(value)
    }

    /// `size` little-endian bytes. `right` fills with zeros at the low end, as float values do.
    pub fn sized_unsigned(&mut self, size: usize, right: Option<u32>) -> Result<u64> {
        let value = self.bytes(size)?.iter().rev().fold(0u64, |v, b| v << 8 | u64::from(*b));
        Ok(match right {
            Some(width) => value << (width - 8 * size as u32),
            None => value,
        })
    }
}
