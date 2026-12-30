//! Paddings of RSA (RFC 8017).

use super::hash::Md;

pub(super) type Wrong = &'static str;

/// The start of the structure that names the digest in a signature.
fn digest_info(md: Md) -> &'static [u8] {
    match md {
        Md::Md5 => {
            &[0x30, 0x20, 0x30, 0x0c, 0x06, 8, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 2, 5, 5, 0, 4, 0x10]
        }
        Md::Sha1 => &[0x30, 0x21, 0x30, 9, 6, 5, 0x2b, 0x0e, 3, 2, 0x1a, 5, 0, 4, 0x14],
        Md::Sha224 => &[0x30, 0x2d, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 4, 5, 0, 4, 0x1c],
        Md::Sha256 => &[0x30, 0x31, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1, 5, 0, 4, 0x20],
        Md::Sha384 => &[0x30, 0x41, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2, 5, 0, 4, 0x30],
        Md::Sha512 => &[0x30, 0x51, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3, 5, 0, 4, 0x40],
    }
}

/// The text that is signed with PKCS #1 version 1.5.
pub(super) fn with_digest_info(md: Md, digest: &[u8]) -> Vec<u8> {
    [digest_info(md), digest].concat()
}

/// For signatures: `00 01 ff .. ff 00 data`.
pub(super) fn sign_v15(data: &[u8], size: usize) -> Result<Vec<u8>, Wrong> {
    if data.len() + 11 > size {
        return Err("DATA_TOO_LARGE_FOR_KEY_SIZE");
    }
    let mut out = vec![0xff; size - data.len()];
    out[0] = 0;
    out[1] = 1;
    *out.last_mut().ok_or("KEY_SIZE_TOO_SMALL")? = 0;
    out.extend_from_slice(data);
    Ok(out)
}

pub(super) fn open_sign_v15(block: &[u8]) -> Result<Vec<u8>, Wrong> {
    let rest = block.strip_prefix(&[0, 1]).ok_or("BLOCK_TYPE_IS_NOT_01")?;
    let n = rest.iter().position(|b| *b != 0xff).ok_or("NULL_BEFORE_BLOCK_MISSING")?;
    if rest[n] != 0 {
        return Err("BAD_FIXED_HEADER_DECRYPT");
    }
    if n < 8 {
        return Err("BAD_PAD_BYTE_COUNT");
    }
    Ok(rest[n + 1..].to_vec())
}

/// For encryption: `00 02 random 00 data`.
pub(super) fn encrypt_v15(
    data: &[u8],
    size: usize,
    mut random: impl FnMut(&mut [u8]),
) -> Result<Vec<u8>, Wrong> {
    if data.len() + 11 > size {
        return Err("DATA_TOO_LARGE_FOR_KEY_SIZE");
    }
    let mut out = vec![0; size - data.len()];
    let end = out.len() - 1;
    out[1] = 2;
    for b in &mut out[2..end] {
        while *b == 0 {
            random(std::slice::from_mut(b));
        }
    }
    out.extend_from_slice(data);
    Ok(out)
}

/// All wrong paddings give one error after the same work, so that the time does not tell what was wrong.
pub(super) fn open_encrypt_v15(block: &[u8]) -> Result<Vec<u8>, Wrong> {
    const WRONG: Wrong = "PKCS_DECODING_ERROR";
    if block.len() < 11 {
        return Err(WRONG);
    }
    let mut wrong = block[0] | (block[1] ^ 2);
    let (mut found, mut at) = (0usize, 0usize);
    for (i, b) in block.iter().enumerate().skip(2) {
        let is_first = usize::from(*b == 0) & (1 - found);
        at |= is_first * i;
        found |= is_first;
    }
    wrong |= u8::from(found == 0) | u8::from(at < 10);
    if wrong != 0 { Err(WRONG) } else { Ok(block[at + 1..].to_vec()) }
}

fn mask(md: Md, seed: &[u8], out: &mut [u8]) {
    for (part, i) in out.chunks_mut(md.size()).zip(0u32..) {
        let row = md.hash(&[seed, &i.to_be_bytes()]);
        part.iter_mut().zip(row).for_each(|(o, m)| *o ^= m);
    }
}

pub(super) fn oaep(
    data: &[u8],
    size: usize,
    (md, mgf, label): (Md, Md, &[u8]),
    mut random: impl FnMut(&mut [u8]),
) -> Result<Vec<u8>, Wrong> {
    let h = md.size();
    if size < 2 * h + 2 {
        return Err("KEY_SIZE_TOO_SMALL");
    }
    if data.len() > size - 2 * h - 2 {
        return Err("DATA_TOO_LARGE_FOR_KEY_SIZE");
    }
    let mut block = vec![0; size];
    let (seed, db) = block[1..].split_at_mut(h);
    random(seed);
    db[..h].copy_from_slice(&md.hash(&[label]));
    let at = db.len() - data.len();
    db[at - 1] = 1;
    db[at..].copy_from_slice(data);
    mask(mgf, seed, db);
    mask(mgf, db, seed);
    Ok(block)
}

pub(super) fn open_oaep(block: &[u8], (md, mgf, label): (Md, Md, &[u8])) -> Result<Vec<u8>, Wrong> {
    const WRONG: Wrong = "OAEP_DECODING_ERROR";
    let h = md.size();
    if block.len() < 2 * h + 2 {
        return Err(WRONG);
    }
    let mut block = block.to_vec();
    let (seed, db) = block[1..].split_at_mut(h);
    mask(mgf, db, seed);
    mask(mgf, seed, db);
    let mut wrong = md.hash(&[label]).iter().zip(&*db).fold(0, |w, (a, b)| w | (a ^ b));
    let (mut found, mut at) = (0usize, 0usize);
    for (i, b) in db.iter().enumerate().skip(h) {
        let is_one = usize::from(*b == 1) & (1 - found);
        wrong |= (*b * (1 - (found | is_one) as u8)) & 0xff;
        at |= is_one * i;
        found |= is_one;
    }
    let first = block[0];
    if wrong | first | u8::from(found == 0) != 0 { Err(WRONG) } else { Ok(block[1 + h + at + 1..].to_vec()) }
}

/// The encoded message of a PSS signature for a modulus with `bits` bits.
pub(super) fn pss(digest: &[u8], bits: usize, md: Md, mgf: Md, salt: &[u8]) -> Result<Vec<u8>, Wrong> {
    let (h, size) = (md.size(), bits.div_ceil(8));
    let em = (bits - 1).div_ceil(8);
    if em < h + salt.len() + 2 {
        return Err("DATA_TOO_LARGE_FOR_KEY_SIZE");
    }
    let sum = md.hash(&[&[0; 8], digest, salt]);
    let mut db = vec![0; em - h - 1];
    let at = db.len() - salt.len();
    db[at - 1] = 1;
    db[at..].copy_from_slice(salt);
    mask(mgf, &sum, &mut db);
    db[0] &= 0xff >> (8 * em - (bits - 1));
    Ok([&vec![0; size - em][..], &db, &sum, &[0xbc]].concat())
}

/// `salt` is the expected length, or none if the signature decides.
pub(super) fn check_pss(
    block: &[u8],
    digest: &[u8],
    bits: usize,
    md: Md,
    mgf: Md,
    salt: Option<usize>,
) -> bool {
    let h = md.size();
    let em = (bits - 1).div_ceil(8);
    let Some(extra) = block.len().checked_sub(em) else { return false };
    let (zero, block) = block.split_at(extra);
    if em < h + 2 || block[em - 1] != 0xbc || zero.iter().any(|b| *b != 0) {
        return false;
    }
    let (db, sum) = block[..em - 1].split_at(em - 1 - h);
    let top = 0xffu8 >> (8 * em - (bits - 1));
    if db[0] & !top != 0 {
        return false;
    }
    let mut db = db.to_vec();
    mask(mgf, sum, &mut db);
    db[0] &= top;
    let Some(at) = db.iter().position(|b| *b != 0) else { return false };
    let found = &db[at + 1..];
    db[at] == 1 && salt.is_none_or(|n| n == found.len()) && md.hash(&[&[0; 8], digest, found]) == sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paddings_open_what_they_close() {
        let mut next = 0u8;
        let mut random = |b: &mut [u8]| {
            b.iter_mut().for_each(|b| {
                next = next.wrapping_mul(5).wrapping_add(1);
                *b = next;
            });
        };
        for n in [0, 1, 50, 117] {
            let data = vec![0; n];
            assert_eq!(open_encrypt_v15(&encrypt_v15(&data, 128, &mut random).unwrap()).unwrap(), data);
            assert_eq!(open_sign_v15(&sign_v15(&data, 128).unwrap()).unwrap(), data);
        }
        assert!(encrypt_v15(&[0; 118], 128, &mut random).is_err());
        let how = (Md::Sha256, Md::Sha1, &b"label"[..]);
        let closed = oaep(b"hello", 128, how, &mut random).unwrap();
        assert_eq!(open_oaep(&closed, how).unwrap(), b"hello");
        assert!(open_oaep(&closed, (Md::Sha256, Md::Sha1, b"other")).is_err());
        assert!(oaep(&[0; 63], 128, how, &mut random).is_err());
        let digest = Md::Sha256.hash(&[b"text"]);
        for bits in [1024, 1025, 1031] {
            let block = pss(&digest, bits, Md::Sha256, Md::Sha256, &[7; 32]).unwrap();
            assert!(check_pss(&block, &digest, bits, Md::Sha256, Md::Sha256, Some(32)));
            assert!(check_pss(&block, &digest, bits, Md::Sha256, Md::Sha256, None));
            assert!(!check_pss(&block, &digest, bits, Md::Sha256, Md::Sha256, Some(20)));
            assert!(!check_pss(&block, &[0; 32], bits, Md::Sha256, Md::Sha256, None));
        }
    }
}
