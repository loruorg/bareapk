//! A certificate authority that lives as long as a run. A private copy of the platform folder trusts it, so an app can talk to
//! servers with fixed `https` addresses that the runner plays.

use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use md5::{Digest, Md5};
use p256::ecdsa::{DerSignature, SigningKey, signature::Signer};
use p256::pkcs8::{EncodePrivateKey, EncodePublicKey};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OBJECT: u8 = 0x06;
const TEXT: u8 = 0x0c;
const TIME: u8 = 0x18;

/// `ecdsa-with-SHA256`, `commonName`, `basicConstraints`, `keyUsage` and `subjectAltName`.
const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const OTHER_NAMES: &[u8] = &[0x55, 0x1d, 0x11];

const NAME: &str = "BareAPK test authority";
const CERTIFICATES: &str = "etc/security/cacerts";
/// Those that pages in a `WebView` trust beside the list of the browser.
const FOR_PAGES: &str = "etc/security/cacerts-added";

pub struct Authority {
    key: SigningKey,
    /// The certificate of the authority itself.
    own: Vec<u8>,
}

fn element(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    let mut out = vec![kind];
    match u16::try_from(content.len()).unwrap_or(u16::MAX) {
        short @ ..0x80 => out.push(short as u8),
        // DER takes the shortest form.
        middle @ ..0x100 => out.extend([0x81, middle as u8]),
        long => {
            out.push(0x82);
            out.extend(long.to_be_bytes());
        }
    }
    out.extend(content);
    out
}

fn name(text: &str) -> Vec<u8> {
    let part = element(SEQUENCE, &[&element(OBJECT, &[COMMON_NAME]), &element(TEXT, &[text.as_bytes()])]);
    element(SEQUENCE, &[&element(SET, &[&part])])
}

fn extension(kind: &[u8], content: &[u8]) -> Vec<u8> {
    element(SEQUENCE, &[&element(OBJECT, &[kind]), &element(OCTET_STRING, &[content])])
}

fn new_key() -> Result<SigningKey, String> {
    let mut bytes = [0; 32];
    // Nearly every number of this size is a key.
    for _ in 0..8 {
        getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
        if let Ok(key) = SigningKey::from_slice(&bytes) {
            return Ok(key);
        }
    }
    Err("no key could be made".into())
}

/// A certificate for `subject` that the holder of `signer` has signed.
fn certificate(
    subject: &str,
    key: &SigningKey,
    signer: &SigningKey,
    extensions: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    let algorithm = element(SEQUENCE, &[&element(OBJECT, &[ECDSA_SHA256])]);
    let public = key.verifying_key().to_public_key_der().map_err(|e| format!("the public key: {e}"))?;
    let extensions = extensions.concat();
    let mut serial = [0; 8];
    getrandom::fill(&mut serial).map_err(|e| format!("no random numbers: {e}"))?;
    // A number above zero with a first byte that is needed.
    serial[0] = serial[0] & 0x3f | 0x40;
    let body = element(
        SEQUENCE,
        &[
            &element(0xa0, &[&element(INTEGER, &[&[2]])]),
            &element(INTEGER, &[&serial]),
            &algorithm,
            &name(NAME),
            &element(
                SEQUENCE,
                &[&element(TIME, &[b"20240101000000Z"]), &element(TIME, &[b"20491231000000Z"])],
            ),
            &name(subject),
            public.as_bytes(),
            &element(0xa3, &[&element(SEQUENCE, &[&extensions])]),
        ],
    );
    let signature: DerSignature = signer.sign(&body);
    Ok(element(SEQUENCE, &[&body, &algorithm, &element(BIT_STRING, &[&[0], signature.as_bytes()])]))
}

impl Authority {
    pub fn new() -> Result<Self, String> {
        let key = new_key()?;
        let is_authority = element(SEQUENCE, &[&element(0x01, &[&[0xff]])]);
        // Signing of certificates.
        let usage = element(BIT_STRING, &[&[2, 0x04]]);
        let extensions = [extension(CONSTRAINTS, &is_authority), extension(USAGE, &usage)];
        let own = certificate(NAME, &key, &key, &extensions)?;
        Ok(Self { key, own })
    }

    /// What a server with this name needs.
    pub fn server(&self, host: &str) -> Result<Arc<ServerConfig>, String> {
        let key = new_key()?;
        let names = element(SEQUENCE, &[&element(0x82, &[host.as_bytes()])]);
        let certificate = certificate(host, &key, &self.key, &[extension(OTHER_NAMES, &names)])?;
        let key = key.to_pkcs8_der().map_err(|e| format!("the key of {host}: {e}"))?;
        let key = PrivatePkcs8KeyDer::from(key.as_bytes().to_vec());
        ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
            .with_safe_default_protocol_versions()
            .and_then(|config| {
                config.with_no_client_auth().with_single_cert(
                    vec![CertificateDer::from(certificate), CertificateDer::from(self.own.clone())],
                    key.into(),
                )
            })
            .map(Arc::new)
            .map_err(|e| format!("a server for {host}: {e}"))
    }

    /// Makes a platform folder that also trusts this authority. The files are links to those of the other folder.
    pub fn platform(&self, from: &Path, to: &Path) -> Result<(), String> {
        let fail = |path: &Path| {
            let path = path.display().to_string();
            move |e: std::io::Error| format!("{path}: {e}")
        };
        if to.exists() {
            std::fs::remove_dir_all(to).map_err(fail(to))?;
        }
        link_all(from, to).map_err(fail(to))?;
        // Android finds a certificate by this number of the name of its owner.
        let sum = Md5::digest(name(NAME));
        let number = u32::from_le_bytes([sum[0], sum[1], sum[2], sum[3]]);
        let text = pem(&self.own);
        for folder in [CERTIFICATES, FOR_PAGES].map(|name| to.join(name)) {
            let file = folder.join(format!("{number:08x}.0"));
            std::fs::create_dir_all(&folder)
                .and_then(|()| std::fs::write(&file, &text))
                .map_err(fail(&file))?;
        }
        Ok(())
    }
}

/// The form of the files on a phone. Java also reads others, but machine code does not.
fn pem(certificate: &[u8]) -> String {
    let text = BASE64_STANDARD.encode(certificate);
    let mut out = "-----BEGIN CERTIFICATE-----\n".to_owned();
    for line in text.as_bytes().chunks(64) {
        out.extend(line.iter().map(|b| char::from(*b)));
        out.push('\n');
    }
    out + "-----END CERTIFICATE-----\n"
}

/// Copies a folder with links to its files, or with copies on a disk without links. Other programs that use the platform replace
/// their start images in it meanwhile, so a file that is gone is left out.
fn link_all(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        match link(&source, &target) {
            Err(_) if !source.exists() => {}
            done => done?,
        }
    }
    Ok(())
}

fn link(source: &Path, target: &Path) -> std::io::Result<()> {
    // A link to a folder stands for the folder.
    if std::fs::metadata(source)?.is_dir() {
        link_all(source, target)
    } else if std::fs::hard_link(source, target).is_ok() {
        Ok(())
    } else {
        std::fs::copy(source, target).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_have_no_byte_too_much() {
        let head = |size: usize| element(OCTET_STRING, &[&vec![0; size]])[1..].to_vec();
        assert_eq!([head(127)[0], head(128)[0], head(255)[0]], [127, 0x81, 0x81]);
        assert_eq!(head(256)[..3], [0x82, 1, 0]);
    }

    #[test]
    fn writes_certificates_as_text() {
        let text = pem(&[7; 50]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[1..3].iter().map(|l| l.len()).collect::<Vec<_>>(), [64, 4]);
        assert_eq!((lines[0], lines[3]), ("-----BEGIN CERTIFICATE-----", "-----END CERTIFICATE-----"));
    }

    #[test]
    fn makes_certificates() {
        let authority = Authority::new().unwrap();
        assert!(authority.own.starts_with(&[SEQUENCE, 0x82]));
        assert!(authority.server("example.org").is_ok());
        let folder = std::env::temp_dir().join(format!("bareapk-authority-{}", std::process::id()));
        let (from, to) = (folder.join("from"), folder.join("to"));
        std::fs::create_dir_all(from.join(CERTIFICATES)).unwrap();
        std::fs::write(from.join("image.json"), "{}").unwrap();
        authority.platform(&from, &to).unwrap();
        assert_eq!(std::fs::read(to.join("image.json")).unwrap(), b"{}");
        assert_eq!(std::fs::read_dir(to.join(CERTIFICATES)).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(to.join(FOR_PAGES)).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(from.join(CERTIFICATES)).unwrap().count(), 0);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
