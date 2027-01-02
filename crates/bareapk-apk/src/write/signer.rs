//! A key that a name makes, and APKs that are signed with it.

use bytes::Bytes;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature as Ecdsa, SigningKey};
use sha2::{Digest as _, Sha256};

use crate::sign::{MAGIC, Signature, SignatureScheme, V2, digest_of};

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OBJECT: u8 = 0x06;
const UTF8: u8 = 0x0c;
const UTC_TIME: u8 = 0x17;
/// The version of a certificate, which is a tag of its own.
const VERSION: u8 = 0xa0;
const V3: u8 = 2;

/// `ecdsa-with-SHA256` and `commonName`.
const ECDSA_SHA256: [u8; 8] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const COMMON_NAME: [u8; 3] = [0x55, 0x04, 0x03];
/// What is before the point of a public key of this curve.
const P256: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
    0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];
/// From 2009 on, as the files of a system, for as long as the short form of a date can say.
const DATES: [&str; 2] = ["090101000000Z", "491231235959Z"];
/// ECDSA with SHA-256, in the signing block.
const ALGORITHM: u32 = 0x0201;

/// A key with its certificate. The same name always makes the same key, so it protects nothing: whoever knows the name can sign as well.
pub struct Signer {
    key: SigningKey,
    certificate: Bytes,
}

fn element(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![kind];
    match len {
        0..0x80 => out.push(len as u8),
        0x80..0x100 => out.extend([0x81, len as u8]),
        _ => out.extend([0x82, (len >> 8) as u8, len as u8]),
    }
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

/// A part with its length before it, as the signing block has them.
fn part(data: &[u8]) -> Vec<u8> {
    [&(data.len() as u32).to_le_bytes(), data].concat()
}

impl Signer {
    /// The key of a name.
    pub fn of(name: &str) -> Self {
        let mut seed = Sha256::digest(name.as_bytes());
        let key = loop {
            // Nearly each number of this length is a key.
            match SigningKey::from_slice(&seed) {
                Ok(key) => break key,
                Err(_) => seed = Sha256::digest(seed),
            }
        };
        let certificate = certificate(&key, name);
        Self { key, certificate }
    }

    /// What the check of an APK finds that this key has signed.
    pub fn signature(&self) -> Signature {
        let signers = vec![vec![self.certificate.clone()]];
        Signature { scheme: SignatureScheme::V2, signers, lineage: Vec::new() }
    }

    /// Signs the file of [`zip`](super::zip) with the scheme v2.
    pub fn sign(&self, mut apk: Vec<u8>) -> Vec<u8> {
        /// The length of the last record of such a file, and the place of the directory in it.
        const LAST: usize = 22;
        const PLACE: std::ops::Range<usize> = 16..20;
        let end_at = apk.len() - LAST;
        let place: [u8; 4] = std::array::from_fn(|n| apk[end_at + PLACE.start + n]);
        let directory_at = u32::from_le_bytes(place) as usize;
        let digest = digest_of(&apk[..directory_at], &apk[directory_at..end_at], &apk[end_at..]);

        let algorithm = ALGORITHM.to_le_bytes();
        let digests = part(&part(&[&algorithm[..], &part(&digest)].concat()));
        let signed = [digests, part(&part(&self.certificate)), part(&[])].concat();
        let signature: Ecdsa = self.key.sign(&signed);
        let signature = part(&part(&[&algorithm[..], &part(signature.to_der().as_bytes())].concat()));
        let signer = [part(&signed), signature, part(&public(&self.key))].concat();
        let value = part(&part(&signer));

        let len = value.len() as u64 + 4;
        let size = (8 + len + 24).to_le_bytes();
        let block = [&size[..], &len.to_le_bytes(), &V2.to_le_bytes(), &value, &size, MAGIC].concat();
        let moved = (directory_at + block.len()) as u32;
        apk[end_at..][PLACE].copy_from_slice(&moved.to_le_bytes());
        apk.splice(directory_at..directory_at, block);
        apk
    }
}

/// The public half as `SubjectPublicKeyInfo`.
fn public(key: &SigningKey) -> Vec<u8> {
    [&P256[..], key.verifying_key().to_sec1_point(false).as_bytes()].concat()
}

fn certificate(key: &SigningKey, name: &str) -> Bytes {
    let algorithm = element(SEQUENCE, &[&element(OBJECT, &[&ECDSA_SHA256])]);
    let public = public(key);
    let mut serial: [u8; 8] = std::array::from_fn(|n| Sha256::digest(&public)[n]);
    // A positive number without a zero in front.
    serial[0] = serial[0] & 0x3f | 0x40;
    let common = element(SEQUENCE, &[&element(OBJECT, &[&COMMON_NAME]), &element(UTF8, &[name.as_bytes()])]);
    let person = element(SEQUENCE, &[&element(SET, &[&common])]);
    let dates = DATES.map(|date| element(UTC_TIME, &[date.as_bytes()]));
    let body = element(
        SEQUENCE,
        &[
            &element(VERSION, &[&element(INTEGER, &[&[V3]])]),
            &element(INTEGER, &[&serial]),
            &algorithm,
            &person,
            &element(SEQUENCE, &[&dates[0], &dates[1]]),
            &person,
            &public,
        ],
    );
    let signature: Ecdsa = key.sign(&body);
    element(SEQUENCE, &[&body, &algorithm, &element(BIT_STRING, &[&[0], signature.to_der().as_bytes()])])
        .into()
}
