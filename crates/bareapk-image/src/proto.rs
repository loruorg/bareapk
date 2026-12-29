//! The part of protocol buffers that the platform's small `.pb` files need.

use crate::{Error, Result};

pub(crate) enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

fn varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = data.split_first()?;
        *data = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn field<'a>(data: &mut &'a [u8]) -> Option<(u64, Value<'a>)> {
    let key = varint(data)?;
    let mut take = |len: usize| {
        let (now, rest) = data.split_at_checked(len)?;
        *data = rest;
        Some(now)
    };
    let value = match key & 7 {
        0 => Value::Number(varint(data)?),
        1 => Value::Number(u64::from_le_bytes(take(8)?.try_into().ok()?)),
        5 => Value::Number(u32::from_le_bytes(take(4)?.try_into().ok()?).into()),
        2 => {
            let len = usize::try_from(varint(data)?).ok()?;
            let (now, rest) = data.split_at_checked(len)?;
            *data = rest;
            Value::Bytes(now)
        }
        _ => return None,
    };
    Some((key >> 3, value))
}

/// The fields of a message, in their order.
pub(crate) fn fields<'a>(what: &'static str, mut data: &'a [u8]) -> Result<Vec<(u64, Value<'a>)>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        out.push(field(&mut data).ok_or_else(|| Error::malformed(what, "not a protocol buffer"))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fields_and_refuses_cut_data() {
        let data = [0x0a, 3, b'a', b'b', b'c', 0x10, 0x96, 0x01];
        let read = fields("test", &data).unwrap();
        assert!(matches!(read[0], (1, Value::Bytes(b"abc"))));
        assert!(matches!(read[1], (2, Value::Number(150))));
        assert!(fields("test", &data[..4]).is_err());
        assert!(fields("test", &data[..7]).is_err());
    }
}
