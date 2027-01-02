//! The APK signing block, and the signature schemes v2, v3 and v3.1 in it.

use bytes::Bytes;

use super::algorithm::{Digest, Scheme, verify};
use super::content::Contents;
use super::{Certificates, der};
use crate::zip::Archive;
use crate::{Error, Result, le};

pub(crate) const MAGIC: &[u8; 16] = b"APK Sig Block 42";

/// Attributes of a signer.
const STRIPPING_PROTECTION: u32 = 0xbeef_f00d;
const LINEAGE: u32 = 0x3ba0_6f8c;

/// The signed blocks of an APK by their numbers.
pub(super) struct Block<'a> {
    archive: &'a Archive,
    at: usize,
    pairs: Vec<(u32, Bytes)>,
}

/// Reads parts that have their length before them.
struct Parts<'a>(&'a [u8]);

impl<'a> Parts<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (now, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(now)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).and_then(|b| le::u32(b, 0))
    }

    fn part(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    fn list(&mut self) -> Option<Vec<&'a [u8]>> {
        let mut list = Parts(self.part()?);
        let mut out = Vec::new();
        while !list.0.is_empty() {
            out.push(list.part()?);
        }
        Some(out)
    }
}

/// What a signature algorithm number means: scheme, digest of the signature, and the kind of the content digest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ContentKind {
    Sha256,
    Sha512,
    Verity,
}

fn algorithm(id: u32) -> Option<(Scheme, Digest, ContentKind)> {
    use ContentKind as C;
    Some(match id {
        0x0101 => (Scheme::RsaPss, Digest::Sha256, C::Sha256),
        0x0102 => (Scheme::RsaPss, Digest::Sha512, C::Sha512),
        0x0103 => (Scheme::RsaPkcs1, Digest::Sha256, C::Sha256),
        0x0104 => (Scheme::RsaPkcs1, Digest::Sha512, C::Sha512),
        0x0201 => (Scheme::Ecdsa, Digest::Sha256, C::Sha256),
        0x0202 => (Scheme::Ecdsa, Digest::Sha512, C::Sha512),
        0x0301 => (Scheme::Dsa, Digest::Sha256, C::Sha256),
        0x0421 => (Scheme::RsaPkcs1, Digest::Sha256, C::Verity),
        0x0423 => (Scheme::Ecdsa, Digest::Sha256, C::Verity),
        0x0425 => (Scheme::Dsa, Digest::Sha256, C::Verity),
        _ => return None,
    })
}

/// The platform takes the strongest digest that a signer has.
fn strength(kind: ContentKind) -> u8 {
    match kind {
        ContentKind::Sha256 => 0,
        ContentKind::Verity => 1,
        ContentKind::Sha512 => 2,
    }
}

impl<'a> Block<'a> {
    /// Finds the block right before the central directory.
    pub fn find(archive: &'a Archive) -> Result<Option<Self>> {
        let data = archive.data();
        let end = archive.directory_at() as usize;
        let Some(footer) = end.checked_sub(24).and_then(|at| data.get(at..end)) else { return Ok(None) };
        if &footer[8..] != MAGIC {
            return Ok(None);
        }
        let bad = || Error::malformed("APK signing block", "its sizes do not fit");
        let size = le::u64(footer, 0).and_then(|n| usize::try_from(n).ok()).ok_or_else(bad)?;
        let at = end.checked_sub(size).and_then(|n| n.checked_sub(8)).ok_or_else(bad)?;
        if size < 24 || le::u64(data, at) != Some(size as u64) {
            return Err(bad());
        }
        let (mut from, to) = (at + 8, end - 24);
        let mut pairs = Vec::new();
        while from < to {
            let len = le::u64(data, from).and_then(|n| usize::try_from(n).ok()).ok_or_else(bad)?;
            let id = le::u32(data, from + 8).ok_or_else(bad)?;
            let next = (from + 8).checked_add(len).filter(|next| len >= 4 && *next <= to).ok_or_else(bad)?;
            pairs.push((id, data.slice(from + 12..next)));
            from = next;
        }
        Ok(Some(Self { archive, at, pairs }))
    }

    pub fn has(&self, id: u32) -> bool {
        self.pairs.iter().any(|(n, _)| *n == id)
    }

    fn contents(&self) -> Contents<'_> {
        let data = self.archive.data();
        let start = self.archive.directory_at() as usize;
        let end_at = end_record(data);
        let mut end = data[end_at..].to_vec();
        // Position of the central directory.
        if let Some(field) = end.get_mut(16..20) {
            field.copy_from_slice(&(self.at as u32).to_le_bytes());
        }
        Contents { before: &data[..self.at], directory: &data[start..end_at], end }
    }

    /// Checks one scheme. `sdk` chooses the signer of v3. With `contents` false, only the signatures are checked, not the
    /// digest of the APK.
    pub fn verify(
        &self,
        id: u32,
        name: &'static str,
        sdk: Option<u32>,
        contents: bool,
    ) -> Result<Certificates> {
        let bad = |detail: &str| Error::signature(name, detail);
        let (_, block) = self.pairs.iter().find(|(n, _)| *n == id).ok_or_else(|| bad("there is none"))?;
        let signers =
            Parts(block).list().filter(|list| !list.is_empty()).ok_or_else(|| bad("it is cut off"))?;
        let mut out = Certificates::default();
        let mut wanted: Vec<(ContentKind, Vec<u8>)> = Vec::new();
        for signer in signers {
            let signer = Signer::read(signer, sdk.is_some()).ok_or_else(|| bad("a signer is cut off"))?;
            if let Some(sdk) = sdk
                && !(signer.sdks.0..=signer.sdks.1).contains(&sdk)
            {
                continue;
            }
            signer.verify(name, &mut out, &mut wanted)?;
        }
        if out.signers.is_empty() {
            return Err(bad("it has no signer for this platform"));
        }
        if sdk.is_some() && out.signers.len() > 1 {
            return Err(bad("several signers are for one platform"));
        }
        if contents {
            let parts = self.contents();
            let mut known: Vec<(ContentKind, Vec<u8>)> = Vec::new();
            for (kind, digest) in wanted {
                if !known.iter().any(|(k, _)| *k == kind) {
                    let found = match kind {
                        ContentKind::Sha256 => parts.chunked(Digest::Sha256),
                        ContentKind::Sha512 => parts.chunked(Digest::Sha512),
                        ContentKind::Verity => parts.verity(),
                    };
                    known.push((kind, found));
                }
                if !known.contains(&(kind, digest)) {
                    return Err(bad("the APK was changed after it was signed"));
                }
            }
        }
        Ok(out)
    }

    /// Whether a scheme says that a newer one must be there, which somebody removed.
    pub fn expects_v3(&self) -> bool {
        let Some((_, block)) = self.pairs.iter().find(|(n, _)| *n == super::V2) else { return false };
        let signers = Parts(block).list().unwrap_or_default();
        let signers = signers.into_iter().filter_map(|s| Signer::read(s, false));
        signers
            .flat_map(|s| s.attributes)
            .any(|(id, value)| id == STRIPPING_PROTECTION && le::u32(value, 0) == Some(3))
    }
}

struct Signer<'a> {
    signed: &'a [u8],
    digests: Vec<(u32, &'a [u8])>,
    certificates: Vec<&'a [u8]>,
    attributes: Vec<(u32, &'a [u8])>,
    signatures: Vec<(u32, &'a [u8])>,
    public_key: &'a [u8],
    sdks: (u32, u32),
}

fn numbered(list: Vec<&[u8]>) -> Option<Vec<(u32, &[u8])>> {
    list.into_iter().map(|item| Some((le::u32(item, 0)?, Parts(item.get(4..)?).part()?))).collect()
}

impl<'a> Signer<'a> {
    fn read(data: &'a [u8], v3: bool) -> Option<Self> {
        let mut parts = Parts(data);
        let signed = parts.part()?;
        let outer = if v3 { (parts.u32()?, parts.u32()?) } else { (0, u32::MAX) };
        let signatures = numbered(parts.list()?)?;
        let public_key = parts.part()?;
        let mut inner = Parts(signed);
        let digests = numbered(inner.list()?)?;
        let certificates = inner.list()?;
        let sdks = if v3 { (inner.u32()?, inner.u32()?) } else { outer };
        // Both places must name the same platforms, or the unsigned one could be changed.
        if sdks != outer {
            return None;
        }
        let attributes = inner.list().unwrap_or_default();
        let attributes = attributes.into_iter().filter_map(|a| Some((le::u32(a, 0)?, a.get(4..)?))).collect();
        Some(Self { signed, digests, certificates, attributes, signatures, public_key, sdks })
    }

    /// Checks the signature and adds the certificates and the content digest.
    fn verify(
        &self,
        name: &'static str,
        out: &mut Certificates,
        wanted: &mut Vec<(ContentKind, Vec<u8>)>,
    ) -> Result<()> {
        let bad = |detail: &str| Error::signature(name, detail);
        let known = self.signatures.iter().filter_map(|(id, s)| Some((*id, algorithm(*id)?, *s)));
        let best = known.max_by_key(|(_, (_, _, content), _)| strength(*content));
        let (id, (scheme, digest, content), signature) =
            best.ok_or_else(|| bad("no signature has a known algorithm"))?;
        if verify(scheme, digest, self.public_key, self.signed, signature) != Some(true) {
            return Err(bad("the signature is wrong"));
        }
        let listed = self.digests.iter().map(|(id, _)| id);
        if !listed.eq(self.signatures.iter().map(|(id, _)| id)) {
            return Err(bad("digests and signatures have different algorithms"));
        }
        let first = self.certificates.first().ok_or_else(|| bad("there is no certificate"))?;
        let certificate = der::certificate(first).ok_or_else(|| bad("the certificate is damaged"))?;
        if certificate.public_key != self.public_key {
            return Err(bad("the certificate has another key"));
        }
        let value = self.digests.iter().find(|(n, _)| *n == id).map(|(_, value)| value.to_vec());
        wanted.push((content, value.unwrap_or_default()));
        out.signers.push(self.certificates.iter().map(|c| Bytes::copy_from_slice(c)).collect());
        if let Some((_, lineage)) = self.attributes.iter().find(|(id, _)| *id == LINEAGE) {
            out.lineage = read_lineage(lineage).ok_or_else(|| bad("the list of older keys is damaged"))?;
            if out.lineage.last().map(|c| &c[..]) != Some(*first) {
                return Err(bad("the list of older keys ends with another key"));
            }
        }
        Ok(())
    }
}

/// The certificates that signed the app before, oldest first. Each one signs the next.
fn read_lineage(data: &[u8]) -> Option<Vec<Bytes>> {
    // Four bytes of version come first.
    let mut parts = Parts(data.get(4..)?);
    let mut out: Vec<Bytes> = Vec::new();
    let mut last: Option<(u32, Vec<u8>)> = None;
    while !parts.0.is_empty() {
        let mut level = Parts(parts.part()?);
        let signed = level.part()?;
        level.u32()?;
        let next_algorithm = level.u32()?;
        let signature = level.part()?;
        if let Some((id, key)) = &last {
            let (scheme, digest, _) = algorithm(*id)?;
            if verify(scheme, digest, key, signed, signature) != Some(true) {
                return None;
            }
        }
        let mut signed = Parts(signed);
        let certificate = signed.part()?;
        if last.as_ref().is_some_and(|(id, _)| signed.u32() != Some(*id)) {
            return None;
        }
        last = Some((next_algorithm, der::certificate(certificate)?.public_key.to_vec()));
        out.push(Bytes::copy_from_slice(certificate));
    }
    Some(out)
}

fn end_record(data: &[u8]) -> usize {
    let last = data.len().saturating_sub(22);
    (0..=last).rev().find(|at| le::u32(data, *at) == Some(0x0605_4b50)).unwrap_or(last)
}
