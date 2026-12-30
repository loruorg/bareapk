//! The signature that macOS wants of each file whose pages run as code. It has a digest of each page and no identity, so it
//! says nothing about who made the file. Every program may make one for its own files.
//!
//! The numbers are big-endian. A "super blob" has one entry, the "code directory".

use sha2::{Digest, Sha256};

/// Digests are of pieces of this size, on each processor.
const PIECE: usize = 4096;
const SUPER_BLOB: u32 = 0xfade_0cc0;
const CODE_DIRECTORY: u32 = 0xfade_0c02;
const VERSION: u32 = 0x2_0400;
const AD_HOC: u32 = 2;
/// Bytes of the code directory in front of the name.
const HEAD: usize = 88;
const NAME: &[u8] = b"bareapk\0";

/// Bytes of a signature for contents of this length.
pub fn space_for(length: usize) -> usize {
    20 + HEAD + NAME.len() + length.div_ceil(PIECE) * 32
}

/// The signature for a file with these contents. It is written behind them.
pub fn sign(contents: &[u8]) -> Vec<u8> {
    let pieces = contents.len().div_ceil(PIECE);
    let digests_at = HEAD + NAME.len();
    let length = digests_at + pieces * 32;
    let mut out = Vec::with_capacity(20 + length);
    let words = |out: &mut Vec<u8>, words: &[u32]| words.iter().for_each(|w| out.extend(w.to_be_bytes()));
    // The super blob: its length, one entry, of kind 0, at offset 20.
    words(&mut out, &[SUPER_BLOB, 20 + length as u32, 1, 0, 20]);
    words(&mut out, &[CODE_DIRECTORY, length as u32, VERSION, AD_HOC, digests_at as u32, HEAD as u32]);
    // No special pieces, the number of the others, and the length that they cover.
    words(&mut out, &[0, pieces as u32, contents.len() as u32]);
    // SHA-256 with 32 bytes, no platform, pieces of 2 to the power of 12 bytes.
    out.extend([32, 2, 0, PIECE.trailing_zeros() as u8]);
    // Neither a scatter list nor a team, no length over 4 GB, and no segment that may run other files.
    out.resize(20 + HEAD, 0);
    out.extend(NAME);
    contents.chunks(PIECE).for_each(|piece| out.extend(Sha256::digest(piece)));
    out
}
