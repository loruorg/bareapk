//! Digests and public keys.

use rsa::pkcs1v15::Signature as Pkcs1;
use rsa::pss::Signature as Pss;
use rsa::signature::hazmat::PrehashVerifier;
use sha1::Sha1;
use sha2::{Sha224, Sha256, Sha384, Sha512};
use spki::DecodePublicKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Digest {
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl Digest {
    pub fn of(self, parts: &[&[u8]]) -> Vec<u8> {
        fn run<D: sha2::Digest>(parts: &[&[u8]]) -> Vec<u8> {
            let mut hash = D::new();
            parts.iter().for_each(|part| hash.update(part));
            hash.finalize().to_vec()
        }
        match self {
            Self::Sha1 => run::<Sha1>(parts),
            Self::Sha224 => run::<Sha224>(parts),
            Self::Sha256 => run::<Sha256>(parts),
            Self::Sha384 => run::<Sha384>(parts),
            Self::Sha512 => run::<Sha512>(parts),
        }
    }

    pub fn from_oid(oid: &[u8]) -> Option<Self> {
        Some(match oid {
            [0x2b, 0x0e, 0x03, 0x02, 0x1a] => Self::Sha1,
            [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, last] => match last {
                1 => Self::Sha256,
                2 => Self::Sha384,
                3 => Self::Sha512,
                4 => Self::Sha224,
                _ => return None,
            },
            _ => return None,
        })
    }

    /// The name in attributes of a JAR manifest.
    pub fn from_jar_name(name: &str) -> Option<Self> {
        Some(match name.to_ascii_uppercase().as_str() {
            "SHA1" | "SHA-1" => Self::Sha1,
            "SHA-224" | "SHA224" => Self::Sha224,
            "SHA-256" | "SHA256" => Self::Sha256,
            "SHA-384" | "SHA384" => Self::Sha384,
            "SHA-512" | "SHA512" => Self::Sha512,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scheme {
    RsaPss,
    RsaPkcs1,
    Ecdsa,
    Dsa,
}

/// Checks a signature of `message`. The key is a `SubjectPublicKeyInfo`. `None` when the key or its curve is not known.
pub(super) fn verify(
    scheme: Scheme,
    digest: Digest,
    key: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Option<bool> {
    let hash = digest.of(&[message]);
    Some(match scheme {
        Scheme::RsaPkcs1 | Scheme::RsaPss => {
            // Android accepts keys of any size; some old apps have 512 and some new ones 16384 bits.
            let key = rsa::PublicKey::from_public_key_der(key).ok()?;
            match (scheme, digest) {
                (Scheme::RsaPss, Digest::Sha256) => pss::<Sha256>(key, &hash, signature),
                (Scheme::RsaPss, Digest::Sha512) => pss::<Sha512>(key, &hash, signature),
                (Scheme::RsaPkcs1, Digest::Sha1) => pkcs1::<Sha1>(key, &hash, signature),
                (Scheme::RsaPkcs1, Digest::Sha224) => pkcs1::<Sha224>(key, &hash, signature),
                (Scheme::RsaPkcs1, Digest::Sha256) => pkcs1::<Sha256>(key, &hash, signature),
                (Scheme::RsaPkcs1, Digest::Sha384) => pkcs1::<Sha384>(key, &hash, signature),
                (Scheme::RsaPkcs1, Digest::Sha512) => pkcs1::<Sha512>(key, &hash, signature),
                _ => return None,
            }
        }
        Scheme::Ecdsa => {
            if let Ok(key) = p256::ecdsa::VerifyingKey::from_public_key_der(key) {
                p256::ecdsa::DerSignature::from_bytes(signature)
                    .is_ok_and(|s| key.verify_prehash(&hash, &s).is_ok())
            } else if let Ok(key) = p384::ecdsa::VerifyingKey::from_public_key_der(key) {
                p384::ecdsa::DerSignature::from_bytes(signature)
                    .is_ok_and(|s| key.verify_prehash(&hash, &s).is_ok())
            } else {
                let key = p521::ecdsa::VerifyingKey::from_public_key_der(key).ok()?;
                p521::ecdsa::DerSignature::from_bytes(signature)
                    .is_ok_and(|s| key.verify_prehash(&hash, &s).is_ok())
            }
        }
        Scheme::Dsa => {
            let key = dsa::VerifyingKey::from_public_key_der(key).ok()?;
            dsa::Signature::try_from(signature).is_ok_and(|s| key.verify_prehash(&hash, &s).is_ok())
        }
    })
}

fn pkcs1<D>(key: rsa::PublicKey, hash: &[u8], signature: &[u8]) -> bool
where
    D: sha2::Digest + rsa::pkcs8::AssociatedOid,
{
    let key = rsa::pkcs1v15::VerifyingKey::<D>::new(key);
    Pkcs1::try_from(signature).is_ok_and(|s| key.verify_prehash(hash, &s).is_ok())
}

fn pss<D>(key: rsa::PublicKey, hash: &[u8], signature: &[u8]) -> bool
where
    D: sha2::Digest + sha2::digest::FixedOutputReset,
{
    let key = rsa::pss::VerifyingKey::<D>::new(key);
    Pss::try_from(signature).is_ok_and(|s| key.verify_prehash(hash, &s).is_ok())
}
