//! Signatures of an APK: who made it, and whether it was changed.

mod algorithm;
mod block;
mod content;
mod der;
mod jar;

use bytes::Bytes;
use sha2::{Digest, Sha256};

use crate::zip::Archive;
use crate::{Error, Result};
use block::Block;
pub(crate) use block::MAGIC;

pub(crate) const V2: u32 = 0x7109_871a;
const V3: u32 = 0xf053_68c0;
const V31: u32 = 0x1b93_ad61;

/// The first platform that knows a scheme.
const SDK_V2: u32 = 24;
const SDK_V3: u32 = 28;
const SDK_V31: u32 = 33;

/// The scheme that the platform used to check an APK. It takes the newest one that it knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SignatureScheme {
    /// Signed JAR.
    V1,
    V2,
    V3,
    /// v3 with other keys for new platforms.
    V31,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Certificates {
    signers: Vec<Vec<Bytes>>,
    lineage: Vec<Bytes>,
}

/// A signature that is valid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub scheme: SignatureScheme,
    /// For each signer, its certificate in DER, followed by those of its issuers.
    pub signers: Vec<Vec<Bytes>>,
    /// Certificates that signed the app before, oldest first, up to the present one. Empty without a change of keys.
    pub lineage: Vec<Bytes>,
}

impl Signature {
    /// The present certificate of each signer.
    pub fn present(&self) -> impl Iterator<Item = &Bytes> {
        self.signers.iter().filter_map(|chain| chain.first())
    }

    /// The certificates that signed the app before the present ones, oldest first.
    pub fn older(&self) -> impl Iterator<Item = &Bytes> {
        self.lineage.iter().filter(|der| !self.present().any(|present| present == *der))
    }

    /// Whether both are from the same signers.
    pub fn is_same(&self, other: &Self) -> bool {
        let all_in = |some: &Self, all: &Self| some.present().all(|der| all.present().any(|own| own == der));
        all_in(self, other) && all_in(other, self)
    }

    /// Whether an APK with this signature may take the place of one with the `old` signature. A key that was changed names the keys
    /// before it.
    pub fn may_replace(&self, old: &Self) -> bool {
        let mut before = old.present().peekable();
        self.is_same(old) || before.peek().is_some() && before.all(|der| self.lineage.contains(der))
    }
}

/// The SHA-256 of a certificate, as tools write it: hexadecimal and in lower case.
pub fn fingerprint(certificate: &[u8]) -> String {
    Sha256::digest(certificate).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Checks all APKs of an app, the base first, as [`verify`] does. The splits must come from the signers of the base.
pub fn verify_all<'a>(archives: impl IntoIterator<Item = &'a Archive>, sdk: u32) -> Result<Signature> {
    let mut archives = archives.into_iter();
    let base = archives.next().ok_or_else(|| Error::signature("APK", "there is no APK"))?;
    let base = verify(base, sdk)?;
    for split in archives {
        if !verify(split, sdk)?.is_same(&base) {
            return Err(Error::signature("split", "it is from other signers than the base APK"));
        }
    }
    Ok(base)
}

/// Checks the signature of an APK as a platform with this API level does, and that nothing was changed since.
pub fn verify(archive: &Archive, sdk: u32) -> Result<Signature> {
    check(archive, sdk, true)
}

/// Checks the signature, but not the contents of the APK. Fast also for a large one; use it only for an APK that
/// [`verify`] accepted before.
pub fn signers(archive: &Archive, sdk: u32) -> Result<Signature> {
    check(archive, sdk, false)
}

/// The digest of an APK that nobody has signed yet: what is before its directory, the directory, and its last record.
pub(crate) fn digest_of(before: &[u8], directory: &[u8], end: &[u8]) -> Vec<u8> {
    content::Contents { before, directory, end: end.to_vec() }.chunked(algorithm::Digest::Sha256)
}

fn check(archive: &Archive, sdk: u32, contents: bool) -> Result<Signature> {
    let done = |scheme, c: Certificates| Signature { scheme, signers: c.signers, lineage: c.lineage };
    let block = if sdk >= SDK_V2 { Block::find(archive)? } else { None };
    if let Some(block) = &block {
        if sdk >= SDK_V31 && block.has(V31) {
            // Without a signer for this platform, the APK counts as signed with v3.
            match block.verify(V31, "v3.1", Some(sdk), contents) {
                Ok(found) => return Ok(done(SignatureScheme::V31, found)),
                Err(error) if !error.to_string().contains("no signer for this platform") => {
                    return Err(error);
                }
                Err(_) => {}
            }
        }
        if sdk >= SDK_V3 && block.has(V3) {
            return block.verify(V3, "v3", Some(sdk), contents).map(|c| done(SignatureScheme::V3, c));
        }
        if block.has(V2) {
            if sdk >= SDK_V3 && block.expects_v3() {
                return Err(Error::signature("v2", "the APK had a v3 signature that is gone"));
            }
            return block.verify(V2, "v2", None, contents).map(|c| done(SignatureScheme::V2, c));
        }
    }
    // The code above took every newer scheme that the APK has.
    let mut missing = Vec::new();
    missing.extend((sdk >= SDK_V2).then_some("2"));
    missing.extend((sdk >= SDK_V3).then_some("3"));
    jar::verify_jar(archive, &missing, contents).map(|c| done(SignatureScheme::V1, c))
}

#[cfg(test)]
mod tests;
