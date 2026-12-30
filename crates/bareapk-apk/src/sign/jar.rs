//! Scheme v1: signed JAR files.

use std::collections::HashMap;

use base64::Engine;
use bytes::Bytes;

use super::algorithm::{Digest, Scheme, verify};
use super::{Certificates, der};
use crate::zip::Archive;
use crate::{Error, Result};

const NAME: &str = "v1";
const MANIFEST: &str = "META-INF/MANIFEST.MF";

/// Attributes of a section, with names in lower case, and the bytes of the section.
struct Section<'a> {
    name: Option<String>,
    attributes: HashMap<String, String>,
    raw: &'a [u8],
}

/// Reads a manifest or signature file. A line that starts with a space goes on with the line before it.
fn sections(data: &[u8]) -> Vec<Section<'_>> {
    let mut out = Vec::new();
    let (mut start, mut at) = (0, 0);
    let mut lines: Vec<Vec<u8>> = Vec::new();
    while at < data.len() {
        let rest = &data[at..];
        let len = rest.iter().position(|b| matches!(b, b'\r' | b'\n')).unwrap_or(rest.len());
        let end = match rest.get(len..len + 2) {
            Some(b"\r\n") => len + 2,
            _ => (len + 1).min(rest.len()),
        };
        let line = &rest[..len];
        at += end;
        match (line.first(), lines.last_mut()) {
            (Some(b' '), Some(last)) => last.extend_from_slice(&line[1..]),
            (Some(_), _) => lines.push(line.to_vec()),
            (None, _) => {}
        }
        if (line.is_empty() || at == data.len()) && !lines.is_empty() {
            let pairs = lines.drain(..).filter_map(|line| {
                let line = String::from_utf8_lossy(&line).into_owned();
                line.split_once(": ").map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
            });
            let mut attributes: HashMap<_, _> = pairs.collect();
            out.push(Section { name: attributes.remove("name"), attributes, raw: &data[start..at] });
        }
        if line.is_empty() {
            start = at;
        }
    }
    out
}

/// Compares the strongest digest that attributes name. `None` when they have no known one.
fn check(attributes: &HashMap<String, String>, ending: &str, data: &[u8]) -> Option<bool> {
    let strongest = ["sha-512", "sha-384", "sha-256", "sha-224", "sha1", "sha-1"].iter().find_map(|name| {
        let value = attributes.get(&format!("{name}{ending}"))?;
        Some((Digest::from_jar_name(name)?, value))
    });
    let (digest, value) = strongest?;
    let value = base64::engine::general_purpose::STANDARD.decode(value.trim()).ok()?;
    Some(digest.of(&[data]) == value)
}

/// Checks all signatures. `missing` has the newer schemes that the platform knows and the APK does not have.
pub(super) fn verify_jar(archive: &Archive, missing: &[&str], contents: bool) -> Result<Certificates> {
    let bad = |detail: String| Error::signature(NAME, detail);
    let manifest = archive.find(MANIFEST).ok_or_else(|| bad("the APK is not signed".into()))?;
    let manifest = archive.read_checked(&manifest)?;
    let main = sections(&manifest);
    let mut signers: Vec<(Vec<Bytes>, Vec<String>)> = Vec::new();
    for entry in archive.entries() {
        let name = archive.name(&entry).into_owned();
        let upper = name.to_ascii_uppercase();
        let Some(base) = [".RSA", ".DSA", ".EC"].iter().find_map(|e| upper.strip_suffix(e)) else { continue };
        if !base.starts_with("META-INF/") || base.matches('/').count() != 1 {
            continue;
        }
        let file = format!("{}.SF", &name[..base.len()]);
        let Some(file) = archive.find(&file) else { continue };
        let signed = archive.read_checked(&file)?;
        let block = archive.read_checked(&entry)?;
        let certificates = verify_block(&block, &signed).ok_or_else(|| bad(format!("{name} is wrong")))?;
        let names = covered(&signed, &manifest, &main, missing).map_err(bad)?;
        signers.push((certificates, names));
    }
    if signers.is_empty() {
        return Err(bad("the APK is not signed".into()));
    }
    let by_name: HashMap<&str, &Section> =
        main.iter().filter_map(|s| Some((s.name.as_deref()?, s))).collect();
    for entry in archive.entries() {
        let name = archive.name(&entry);
        if name.ends_with('/') || is_signature_file(&name) {
            continue;
        }
        let section = by_name.get(&*name).ok_or_else(|| bad(format!("{name} is not signed")))?;
        // Every signer must have signed every file, or the platform refuses the APK.
        if signers.iter().any(|(_, names)| names.binary_search_by(|n| (**n).cmp(&name)).is_err()) {
            return Err(bad(format!("not every signer signed {name}")));
        }
        if contents && check(&section.attributes, "-digest", &archive.read(&entry)?) != Some(true) {
            return Err(bad(format!("{name} was changed after it was signed")));
        }
    }
    Ok(Certificates { signers: signers.into_iter().map(|(c, _)| c).collect(), lineage: Vec::new() })
}

fn is_signature_file(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let Some(file) = upper.strip_prefix("META-INF/").filter(|f| !f.contains('/')) else { return false };
    file == "MANIFEST.MF"
        || file.starts_with("SIG-")
        || [".SF", ".RSA", ".DSA", ".EC"].iter().any(|ending| file.ends_with(ending))
}

/// Names of the files that a signature file covers. Sorted.
fn covered(
    signed: &[u8],
    manifest: &[u8],
    main: &[Section],
    missing: &[&str],
) -> std::result::Result<Vec<String>, String> {
    let signature = sections(signed);
    let head = signature.first().filter(|s| s.name.is_none()).ok_or("the signature file has no header")?;
    // The signer writes which newer schemes it used, so nobody can remove them.
    if let Some(schemes) = head.attributes.get("x-android-apk-signed")
        && schemes.split(',').any(|scheme| missing.contains(&scheme.trim()))
    {
        return Err("the APK had a newer signature that is gone".into());
    }
    let mut names: Vec<String> = if check(&head.attributes, "-digest-manifest", manifest) == Some(true) {
        main.iter().filter_map(|s| s.name.clone()).collect()
    } else {
        let by_name: HashMap<&str, &Section> =
            main.iter().filter_map(|s| Some((s.name.as_deref()?, s))).collect();
        let mut names = Vec::new();
        for section in &signature[1..] {
            let Some(name) = &section.name else { continue };
            let entry =
                by_name.get(name.as_str()).ok_or_else(|| format!("the manifest does not have {name}"))?;
            if check(&section.attributes, "-digest", entry.raw) != Some(true) {
                return Err(format!("the manifest entry of {name} was changed"));
            }
            names.push(name.clone());
        }
        names
    };
    names.sort_unstable();
    Ok(names)
}

/// Checks a PKCS #7 block over `signed`. Gives the certificate of the signer, followed by its issuers.
fn verify_block(block: &[u8], signed: &[u8]) -> Option<Vec<Bytes>> {
    let mut outer = der::Reader(block).expect(der::SEQUENCE)?.read();
    outer.expect(der::OID)?;
    let mut data = outer.expect(der::CONTEXT_0)?.read().expect(der::SEQUENCE)?.read();
    data.expect(der::INTEGER)?;
    data.expect(der::SET)?;
    data.expect(der::SEQUENCE)?;
    let mut list = data.expect(der::CONTEXT_0)?.read();
    let mut certificates = Vec::new();
    while let Some(item) = list.next() {
        certificates.push((item.whole, der::certificate(item.whole)?));
    }
    // Lists of revoked certificates may follow.
    data.expect(0xa1);
    let mut infos = data.expect(der::SET)?.read();
    while let Some(info) = infos.next() {
        let mut info = info.read();
        info.expect(der::INTEGER)?;
        let mut issuer = info.expect(der::SEQUENCE)?.read();
        let (name, serial) = (issuer.expect(der::SEQUENCE)?.whole, issuer.expect(der::INTEGER)?.whole);
        let digest = Digest::from_oid(info.expect(der::SEQUENCE)?.read().expect(der::OID)?.body)?;
        let attributes = info.expect(der::CONTEXT_0);
        let scheme = info.expect(der::SEQUENCE)?.read().expect(der::OID)?.body;
        let signature = info.expect(der::OCTETS)?.body;
        let Some((_, signer)) = certificates.iter().find(|(_, c)| c.issuer == name && c.serial == serial)
        else {
            continue;
        };
        // With attributes, they are signed, and one of them is the digest of the file.
        let message = match attributes {
            None => signed.to_vec(),
            Some(attributes) => {
                if message_digest(attributes)? != digest.of(&[signed]) {
                    return None;
                }
                let mut set = attributes.whole.to_vec();
                set[0] = der::SET;
                set
            }
        };
        let (scheme, digest) = signature_algorithm(scheme, digest)?;
        if verify(scheme, digest, signer.public_key, &message, signature) == Some(true) {
            return Some(chain(&certificates, signer));
        }
    }
    None
}

fn message_digest(attributes: der::Item) -> Option<Vec<u8>> {
    const MESSAGE_DIGEST: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
    let mut list = attributes.read();
    while let Some(attribute) = list.next() {
        let mut attribute = attribute.read();
        if attribute.expect(der::OID)?.body == MESSAGE_DIGEST {
            return Some(attribute.expect(der::SET)?.read().expect(der::OCTETS)?.body.to_vec());
        }
    }
    None
}

/// The object number of the signature may also name a digest, which then counts.
fn signature_algorithm(oid: &[u8], digest: Digest) -> Option<(Scheme, Digest)> {
    const RSA: [u8; 8] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01];
    const EC: [u8; 6] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04];
    const DSA_1: [u8; 6] = [0x2a, 0x86, 0x48, 0xce, 0x38, 0x04];
    const DSA_2: [u8; 8] = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03];
    if let Some(last) = oid.strip_prefix(&RSA) {
        let digest = match last {
            [1] => digest,
            [5] => Digest::Sha1,
            [11] => Digest::Sha256,
            [12] => Digest::Sha384,
            [13] => Digest::Sha512,
            [14] => Digest::Sha224,
            _ => return None,
        };
        return Some((Scheme::RsaPkcs1, digest));
    }
    if let Some(last) = oid.strip_prefix(&EC) {
        let digest = match last {
            [1] => Digest::Sha1,
            [3, 1] => Digest::Sha224,
            [3, 2] => Digest::Sha256,
            [3, 3] => Digest::Sha384,
            [3, 4] => Digest::Sha512,
            _ => return None,
        };
        return Some((Scheme::Ecdsa, digest));
    }
    // `id-ecPublicKey` in place of a signature algorithm: old tools wrote it.
    if oid == [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01] {
        return Some((Scheme::Ecdsa, digest));
    }
    if oid.starts_with(&DSA_1) || oid.starts_with(&DSA_2) {
        return Some((Scheme::Dsa, digest));
    }
    None
}

fn chain(certificates: &[(&[u8], der::Certificate)], signer: &der::Certificate) -> Vec<Bytes> {
    let whole = |c: &der::Certificate| {
        certificates.iter().find(|(_, o)| o.public_key == c.public_key).map(|(w, _)| *w)
    };
    let mut out: Vec<Bytes> = whole(signer).map(Bytes::copy_from_slice).into_iter().collect();
    for (other, c) in certificates {
        if c.public_key != signer.public_key {
            out.push(Bytes::copy_from_slice(other));
        }
    }
    out
}
