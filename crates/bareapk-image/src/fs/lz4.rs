//! LZ4 blocks as EROFS stores them: the unpacked length is known, the packed length may be larger than the data.

/// Fills `out` from `input`. Stops as soon as `out` is full. Returns `None` for damaged data.
pub(super) fn unpack(input: &[u8], out: &mut [u8]) -> Option<()> {
    let (mut at, mut to) = (0, 0);
    let length = |start: u8, at: &mut usize| -> Option<usize> {
        let mut len = usize::from(start);
        if start == 15 {
            loop {
                let more = *input.get(*at)?;
                *at += 1;
                len += usize::from(more);
                if more != 255 {
                    break;
                }
            }
        }
        Some(len)
    };
    while to < out.len() {
        let token = *input.get(at)?;
        at += 1;
        let literals = length(token >> 4, &mut at)?.min(out.len() - to);
        out[to..to + literals].copy_from_slice(input.get(at..at + literals)?);
        at += literals;
        to += literals;
        if to == out.len() {
            break;
        }
        let distance = usize::from(u16::from_le_bytes(*input.get(at..)?.first_chunk()?));
        at += 2;
        let len = (length(token & 15, &mut at)? + 4).min(out.len() - to);
        let from = to.checked_sub(distance).filter(|_| distance > 0)?;
        if distance >= len {
            out.copy_within(from..from + len, to);
        } else {
            for n in 0..len {
                out[to + n] = out[from + n];
            }
        }
        to += len;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::unpack;

    #[test]
    fn literals_matches_and_partial_output() {
        // "abcd", then 12 bytes from 4 back, then "e".
        let packed = [0x48, b'a', b'b', b'c', b'd', 4, 0, 0x10, b'e'];
        let mut out = [0; 17];
        unpack(&packed, &mut out).unwrap();
        assert_eq!(&out, b"abcdabcdabcdabcde");
        let mut out = [0; 6];
        unpack(&packed, &mut out).unwrap();
        assert_eq!(&out, b"abcdab");
    }

    #[test]
    fn damaged_data_is_refused() {
        assert_eq!(unpack(&[], &mut [0; 1]), None);
        assert_eq!(unpack(&[0x10], &mut [0; 1]), None);
        assert_eq!(unpack(&[0x10, b'a', 2, 0], &mut [0; 9]), None);
        assert_eq!(unpack(&[0x10, b'a', 0, 0], &mut [0; 9]), None);
        assert_eq!(unpack(&[0xf0, 255, 255], &mut [0; 9]), None);
    }
}
