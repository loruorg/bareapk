//! Signatures of an APK: who made it, and whether it was changed.

mod algorithm;
mod block;
mod content;
mod der;
mod jar;

use bytes::Bytes;

use crate::Result;
use crate::zip::Archive;
use block::Block;

const V2: u32 = 0x7109_871a;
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

/// Checks the signature of an APK as a platform with this API level does, and that nothing was changed since.
pub fn verify(archive: &Archive, sdk: u32) -> Result<Signature> {
    check(archive, sdk, true)
}

/// Checks the signature, but not the contents of the APK. Fast also for a large one; use it only for an APK that
/// [`verify`] accepted before.
pub fn signers(archive: &Archive, sdk: u32) -> Result<Signature> {
    check(archive, sdk, false)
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
                return Err(crate::Error::signature("v2", "the APK had a v3 signature that is gone"));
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
