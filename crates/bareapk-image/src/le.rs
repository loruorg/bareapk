//! Little-endian numbers in blocks that were already checked for their length. A position outside gives zero, which every
//! caller treats as a value to check, so damaged data cannot cause a panic.

#[inline]
fn array<const N: usize>(data: &[u8], at: usize) -> [u8; N] {
    data.get(at..).and_then(|d| d.first_chunk::<N>()).copied().unwrap_or([0; N])
}

#[inline]
pub(crate) fn u16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(array(data, at))
}

#[inline]
pub(crate) fn u32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(array(data, at))
}

#[inline]
pub(crate) fn u64(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(array(data, at))
}
