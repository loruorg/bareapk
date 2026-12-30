//! RSA and EC keys: import, export and generation.

use std::fmt::Write;
use std::sync::Arc;

use rand_core::CryptoRng;
use rsa::BoxedUint;
use rsa::traits::{PrivateKeyParts, PublicKeyParts};

use super::ec::{Curve, throw_ec};
use super::{Random, all, array, arrays, der, native, optional, peer, throw_runtime};
use crate::object::Ref;
use crate::{Env, Global, Peer, Registry, Thrown};

/// The secret part of a key.
pub(super) enum Private<T> {
    Own(T),
    /// A `java.security.PrivateKey` of another provider, which signs by itself.
    Java(Global),
}

pub(super) struct RsaKey {
    /// Big-endian, without zeros in front.
    pub n: Vec<u8>,
    /// Empty if it is not known, which is so for keys of another provider.
    pub e: Vec<u8>,
    pub public: Option<rsa::PublicKey>,
    pub private: Option<Private<Box<rsa::PrivateKey>>>,
}

pub(super) struct EcKey {
    pub curve: Curve,
    /// The point in its long form.
    pub public: Option<Vec<u8>>,
    pub private: Option<Private<Vec<u8>>>,
}

pub(super) enum PKey {
    Rsa(RsaKey),
    Ec(EcKey),
}

/// How Java code holds a key.
pub(super) type PKeyPeer = Peer<Arc<PKey>>;

const RSA_OID: &str = "1.2.840.113549.1.1.1";
const EC_OID: &str = "1.2.840.10045.2.1";
pub(super) const PARSING: &str = "com/android/org/conscrypt/OpenSSLX509CertificateFactory$ParsingException";

fn trim(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len())..]
}

fn big(bytes: &[u8]) -> BoxedUint {
    BoxedUint::from_be_slice_vartime(trim(bytes))
}

fn bytes(n: &BoxedUint) -> Vec<u8> {
    n.to_be_bytes_trimmed_vartime().to_vec()
}

fn reason(e: rsa::Error) -> &'static str {
    match e {
        rsa::Error::ModulusTooLarge => "MODULUS_TOO_LARGE",
        rsa::Error::ModulusTooSmall => "KEY_SIZE_TOO_SMALL",
        rsa::Error::PublicExponentTooSmall
        | rsa::Error::PublicExponentTooLarge
        | rsa::Error::InvalidExponent => "BAD_E_VALUE",
        _ => "BAD_RSA_PARAMETERS",
    }
}

impl RsaKey {
    pub fn from_public(n: &[u8], e: &[u8]) -> Result<RsaKey, &'static str> {
        let (n, e) = (trim(n).to_vec(), trim(e).to_vec());
        let key = rsa::PublicKey::new_with_size_limits(big(&n), big(&e), 256..=16384).map_err(reason)?;
        Ok(RsaKey { n, e, public: Some(key), private: None })
    }

    fn with(key: rsa::PrivateKey) -> RsaKey {
        let (n, e) = (bytes(key.n()), bytes(key.e()));
        RsaKey { n, e, public: Some(key.to_public_key()), private: Some(Private::Own(Box::new(key))) }
    }

    fn from_private(n: &[u8], e: Option<&[u8]>, d: &[u8], primes: &[&[u8]]) -> Result<RsaKey, &'static str> {
        let make = |e: BoxedUint| {
            let primes = primes.iter().map(|p| big(p)).collect();
            rsa::PrivateKey::from_components_with_large_exponent(big(n), e, big(d), primes)
        };
        if let Some(e) = e {
            return make(big(e)).map(RsaKey::with).map_err(reason);
        }
        // Java allows a private key without the public exponent. All real keys have one of a few.
        let usual = [65537u64, 3, 17, 5, 257, 37];
        usual
            .into_iter()
            .find_map(|e| make(BoxedUint::from(e)).ok())
            .map(RsaKey::with)
            .ok_or("NO_PUBLIC_EXPONENT")
    }

    pub fn generate(bits: usize, e: &[u8], rng: &mut impl CryptoRng) -> Result<RsaKey, &'static str> {
        rsa::PrivateKey::new_with_exp_unchecked(rng, bits, big(e)).map(RsaKey::with).map_err(reason)
    }

    /// The length of the modulus in bytes.
    pub fn size(&self) -> usize {
        self.n.len()
    }

    pub fn bits(&self) -> usize {
        self.n.len() * 8 - self.n.first().map_or(0, |b| b.leading_zeros() as usize)
    }

    fn block(&self, input: &[u8]) -> Result<BoxedUint, &'static str> {
        let too_large = "DATA_TOO_LARGE_FOR_MODULUS";
        let at = input.len().saturating_sub(self.size());
        if input[..at].iter().any(|b| *b != 0) {
            return Err(too_large);
        }
        let n = big(&self.n);
        let value = BoxedUint::from_be_slice(&input[at..], n.bits_precision()).map_err(|_| too_large)?;
        if value >= n { Err(too_large) } else { Ok(value) }
    }

    fn unblock(&self, value: &BoxedUint) -> Vec<u8> {
        let short = value.to_be_bytes_trimmed_vartime();
        let mut out = vec![0; self.size().saturating_sub(short.len())];
        out.extend_from_slice(&short);
        out
    }

    /// The operation of the public key on a padded block.
    pub fn open(&self, input: &[u8]) -> Result<Vec<u8>, &'static str> {
        let key = self.public.as_ref().ok_or("VALUE_MISSING")?;
        let out = rsa::hazmat::rsa_encrypt(key, &self.block(input)?).map_err(reason)?;
        Ok(self.unblock(&out))
    }

    /// The operation of the private key on a padded block.
    pub fn close(&self, input: &[u8], rng: &mut impl CryptoRng) -> Result<Vec<u8>, &'static str> {
        let Some(Private::Own(key)) = &self.private else { return Err("VALUE_MISSING") };
        let out =
            rsa::hazmat::rsa_decrypt_and_check(&**key, Some(rng), &self.block(input)?).map_err(reason)?;
        Ok(self.unblock(&out))
    }

    /// n, e, d, p, q, d mod p-1, d mod q-1 and the inverse of q mod p.
    fn parts(&self) -> Option<[Vec<u8>; 8]> {
        let Some(Private::Own(key)) = &self.private else { return None };
        let [p, q] = key.primes() else { return None };
        let inverse = key.crt_coefficient()?;
        Some([
            self.n.clone(),
            self.e.clone(),
            bytes(key.d()),
            bytes(p),
            bytes(q),
            bytes(key.dp()?),
            bytes(key.dq()?),
            bytes(&inverse),
        ])
    }
}

fn algorithm(oid: &str, parameter: &[u8]) -> Vec<u8> {
    let oid = der::wrap(der::OID, &[&der::oid_bytes(oid).unwrap_or_default()]);
    der::wrap(der::SEQUENCE, &[&oid, parameter])
}

/// The parameter that names the curve of an EC key.
fn curve_of(parameter: &der::Element<'_>) -> Result<Curve, &'static str> {
    if parameter.tag != der::OID {
        return Err("UNKNOWN_GROUP");
    }
    Curve::from_oid(parameter.body).ok_or("UNKNOWN_GROUP")
}

impl PKey {
    pub fn into_peer(self, env: &Env) -> PKeyPeer {
        Peer::new(env, Arc::new(self))
    }

    /// The number that OpenSSL has for the kind of key.
    pub fn kind(&self) -> i32 {
        match self {
            PKey::Rsa(_) => 6,
            PKey::Ec(_) => 408,
        }
    }

    /// Reads a `SubjectPublicKeyInfo`.
    pub fn from_spki(data: &[u8]) -> Result<PKey, &'static str> {
        const BAD: &str = "DECODE_ERROR";
        let mut info = der::Reader(data).sequence().ok_or(BAD)?;
        let mut how = info.sequence().ok_or(BAD)?;
        let oid = der::oid_text(how.want(der::OID).ok_or(BAD)?.body).ok_or(BAD)?;
        let key = info.want(der::BIT_STRING).ok_or(BAD)?.body;
        let key = key.strip_prefix(&[0]).ok_or(BAD)?;
        match &*oid {
            RSA_OID => {
                let mut parts = der::Reader(key).sequence().ok_or(BAD)?;
                let (n, e) = (parts.unsigned().ok_or(BAD)?, parts.unsigned().ok_or(BAD)?);
                RsaKey::from_public(n, e).map(PKey::Rsa)
            }
            EC_OID => {
                let curve = curve_of(&how.next().ok_or(BAD)?)?;
                Ok(PKey::Ec(EcKey { curve, public: Some(curve.check(key)?), private: None }))
            }
            _ => Err("UNSUPPORTED_ALGORITHM"),
        }
    }

    pub fn to_spki(&self) -> Option<Vec<u8>> {
        let (how, key) = match self {
            PKey::Rsa(k) => (
                algorithm(RSA_OID, &[der::NULL, 0]),
                der::wrap(der::SEQUENCE, &[&der::integer(&k.n), &der::integer(&k.e)]),
            ),
            PKey::Ec(k) => (algorithm(EC_OID, &der::wrap(der::OID, &[&k.curve.oid()])), k.public.clone()?),
        };
        Some(der::wrap(der::SEQUENCE, &[&how, &der::wrap(der::BIT_STRING, &[&[0], &key])]))
    }

    /// Reads a `PrivateKeyInfo` (PKCS #8).
    pub fn from_pkcs8(data: &[u8]) -> Result<PKey, &'static str> {
        const BAD: &str = "DECODE_ERROR";
        let mut info = der::Reader(data).sequence().ok_or(BAD)?;
        info.unsigned().ok_or(BAD)?;
        let mut how = info.sequence().ok_or(BAD)?;
        let oid = der::oid_text(how.want(der::OID).ok_or(BAD)?.body).ok_or(BAD)?;
        let key = info.want(der::OCTET_STRING).ok_or(BAD)?.body;
        match &*oid {
            RSA_OID => PKey::from_pkcs1(key),
            EC_OID => PKey::from_sec1(key, Some(curve_of(&how.next().ok_or(BAD)?)?)),
            _ => Err("UNSUPPORTED_ALGORITHM"),
        }
    }

    /// Reads an `RSAPrivateKey`.
    fn from_pkcs1(data: &[u8]) -> Result<PKey, &'static str> {
        const BAD: &str = "DECODE_ERROR";
        let mut parts = der::Reader(data).sequence().ok_or(BAD)?;
        if parts.unsigned().ok_or(BAD)? != [0] {
            return Err("BAD_VERSION");
        }
        let mut next = || parts.unsigned().ok_or(BAD);
        let (n, e, d, p, q) = (next()?, next()?, next()?, next()?, next()?);
        RsaKey::from_private(n, Some(e), d, &[p, q]).map(PKey::Rsa)
    }

    /// Reads an `ECPrivateKey`.
    fn from_sec1(data: &[u8], curve: Option<Curve>) -> Result<PKey, &'static str> {
        const BAD: &str = "DECODE_ERROR";
        let mut parts = der::Reader(data).sequence().ok_or(BAD)?;
        parts.unsigned().ok_or(BAD)?;
        let secret = parts.want(der::OCTET_STRING).ok_or(BAD)?.body.to_vec();
        let inner = parts.want(0xa0).and_then(|e| der::Reader(e.body).next());
        let curve = match (curve, inner) {
            (Some(c), _) => c,
            (None, Some(e)) => curve_of(&e)?,
            (None, None) => return Err("MISSING_PARAMETERS"),
        };
        let public = curve.public(&secret)?;
        Ok(PKey::Ec(EcKey { curve, public: Some(public), private: Some(Private::Own(secret)) }))
    }

    /// None for a key that has no secret part or that another provider keeps.
    pub fn to_pkcs8(&self) -> Option<Vec<u8>> {
        let (how, key) = match self {
            PKey::Rsa(k) => {
                let parts: Vec<u8> = k.parts()?.iter().flat_map(|p| der::integer(p)).collect();
                (algorithm(RSA_OID, &[der::NULL, 0]), der::wrap(der::SEQUENCE, &[&der::integer(&[]), &parts]))
            }
            PKey::Ec(k) => {
                let (Some(Private::Own(secret)), Some(public)) = (&k.private, &k.public) else { return None };
                let mut fixed = vec![0; k.curve.size().saturating_sub(secret.len())];
                fixed.extend_from_slice(secret);
                let public = der::wrap(0xa1, &[&der::wrap(der::BIT_STRING, &[&[0], public])]);
                let secret = der::wrap(der::OCTET_STRING, &[&fixed]);
                let key = der::wrap(der::SEQUENCE, &[&der::integer(&[1]), &secret, &public]);
                (algorithm(EC_OID, &der::wrap(der::OID, &[&k.curve.oid()])), key)
            }
        };
        let key = der::wrap(der::OCTET_STRING, &[&key]);
        Some(der::wrap(der::SEQUENCE, &[&der::integer(&[]), &how, &key]))
    }

    /// The public part as text.
    fn describe(&self) -> String {
        let mut out = String::new();
        let mut rows = |name: &str, bytes: &[u8]| {
            let _ = write!(out, "{name}:");
            for (i, b) in bytes.iter().enumerate() {
                out.push_str(if i % 15 == 0 { "\n    " } else { "" });
                let _ = write!(out, "{b:02x}{}", if i + 1 < bytes.len() { ":" } else { "" });
            }
            out.push('\n');
        };
        match self {
            PKey::Rsa(k) => {
                let n = [&[0], &k.n[..]].concat();
                rows("modulus", if k.n.first().is_some_and(|b| b & 0x80 != 0) { &n } else { &k.n });
                let e = k.e.iter().fold(0u64, |v, b| v << 8 | u64::from(*b));
                format!("Public-Key: ({} bit)\n{out}Exponent: {e} (0x{e:x})\n", k.bits())
            }
            PKey::Ec(k) => {
                rows("pub", k.public.as_deref().unwrap_or_default());
                format!("Public-Key: ({})\n{out}", k.curve.nist_name())
            }
        }
    }

    pub fn from_pem(label: &str, data: &[u8]) -> Result<PKey, &'static str> {
        match label {
            "PUBLIC KEY" => PKey::from_spki(data),
            "PRIVATE KEY" => PKey::from_pkcs8(data),
            "RSA PRIVATE KEY" => PKey::from_pkcs1(data),
            "EC PRIVATE KEY" => PKey::from_sec1(data, None),
            _ => Err("UNSUPPORTED_ALGORITHM"),
        }
    }
}

pub(super) fn throw_rsa(env: &Env, why: &str) -> Thrown {
    let class = match why {
        "BLOCK_TYPE_IS_NOT_01" | "PKCS_DECODING_ERROR" | "OAEP_DECODING_ERROR" => {
            "javax/crypto/BadPaddingException"
        }
        "BAD_SIGNATURE" | "INVALID_MESSAGE_LENGTH" | "WRONG_SIGNATURE_LENGTH" => {
            "java/security/SignatureException"
        }
        "MODULUS_TOO_LARGE" | "NO_PUBLIC_EXPONENT" => "java/security/InvalidKeyException",
        "DATA_TOO_LARGE" | "DATA_TOO_LARGE_FOR_KEY_SIZE" | "DATA_TOO_LARGE_FOR_MODULUS" => {
            "javax/crypto/IllegalBlockSizeException"
        }
        _ => super::RUNTIME,
    };
    env.throw(class, &format!("error:04000000:RSA routines:OPENSSL_internal:{why}"))
}

fn rsa_key(env: &Env, key: Ref) -> Result<PKeyPeer, Thrown> {
    let key: PKeyPeer = peer(env, key)?;
    match &**key {
        PKey::Rsa(_) => Ok(key),
        PKey::Ec(_) => Err(throw_runtime(env, "EVP_PKEY_get1_RSA: the key is not an RSA key")),
    }
}

/// A number for `new BigInteger(byte[])`, which reads a sign.
fn number(n: &[u8]) -> Vec<u8> {
    [&[0], n].concat()
}

fn is_same(a: &PKey, b: &PKey) -> Option<bool> {
    match (a, b) {
        (PKey::Rsa(a), PKey::Rsa(b)) => Some(a.n == b.n && a.e == b.e),
        (PKey::Ec(a), PKey::Ec(b)) => Some(a.curve == b.curve && a.public == b.public),
        _ => None,
    }
}

pub(super) fn register(reg: &mut Registry) {
    native(reg)
        .method(
            "EVP_PKEY_new_RSA",
            "([B[B[B[B[B[B[B[B)J",
            |env: &Env, n: Ref, e: Ref, d: Ref, p: Ref, q: Ref, _: Ref, _: Ref, _: Ref| {
                let (n, e, d) = (all(env, n)?, optional(env, e)?, optional(env, d)?);
                let (p, q) = (optional(env, p)?, optional(env, q)?);
                let made = match (&d, &e) {
                    (Some(d), _) => {
                        let primes = [&p, &q].map(|p| p.as_deref().unwrap_or_default());
                        let primes = if p.is_some() && q.is_some() { &primes[..] } else { &[] };
                        RsaKey::from_private(&n, e.as_deref(), d, primes)
                    }
                    (None, Some(e)) => RsaKey::from_public(&n, e),
                    (None, None) => return Err(env.throw_argument("e == null && d == null")),
                };
                made.map(|k| PKey::Rsa(k).into_peer(env)).map_err(|e| throw_rsa(env, e))
            },
        )
        .method("EVP_PKEY_new_EC_KEY", sig!(GROUP POINT "[B" => "J"), new_ec_key)
        .method("EVP_PKEY_type", sig!(KEY => "I"), |env: &Env, key: Ref| {
            peer::<Arc<PKey>>(env, key).map(|k| k.kind())
        })
        .method("EVP_PKEY_free", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("EVP_PKEY_cmp", sig!(KEY KEY => "I"), |env: &Env, a: Ref, b: Ref| {
            let (a, b): (PKeyPeer, PKeyPeer) = (peer(env, a)?, peer(env, b)?);
            Ok::<_, Thrown>(is_same(&a, &b).map_or(-1, i32::from))
        })
        .method("EVP_PKEY_print_public", sig!(KEY => "Ljava/lang/String;"), |env: &Env, key: Ref| {
            peer::<Arc<PKey>>(env, key).map(|k| k.describe())
        })
        .method("EVP_PKEY_print_params", sig!(KEY => "Ljava/lang/String;"), |env: &Env, key: Ref| {
            let key: PKeyPeer = peer(env, key)?;
            Ok::<_, Thrown>(match &**key {
                PKey::Rsa(_) => String::new(),
                PKey::Ec(k) => format!("ECDSA-Parameters: ({})\n", k.curve.nist_name()),
            })
        })
        .method("EVP_marshal_private_key", sig!(KEY => "[B"), |env: &Env, key: Ref| match peer::<Arc<PKey>>(
            env, key,
        )?
        .to_pkcs8()
        {
            Some(b) => array(env, &b),
            None => Err(throw_runtime(env, "EVP_marshal_private_key: the key has no private part")),
        })
        .method("EVP_marshal_public_key", sig!(KEY => "[B"), |env: &Env, key: Ref| {
            match peer::<Arc<PKey>>(env, key)?.to_spki() {
                Some(b) => array(env, &b),
                None => Err(throw_runtime(env, "EVP_marshal_public_key: the key has no public part")),
            }
        })
        .method("EVP_parse_private_key", "([B)J", |env: &Env, data: Ref| {
            let made = PKey::from_pkcs8(&all(env, data)?);
            made.map(|k| k.into_peer(env)).map_err(|_| env.throw(PARSING, "Error parsing private key"))
        })
        .method("EVP_parse_public_key", "([B)J", |env: &Env, data: Ref| {
            let made = PKey::from_spki(&all(env, data)?);
            made.map(|k| k.into_peer(env)).map_err(|_| env.throw(PARSING, "Error parsing public key"))
        })
        .method("RSA_generate_key_ex", "(I[B)J", |env: &Env, bits: i32, e: Ref| {
            let e = all(env, e)?;
            if !(256..=16384).contains(&bits) {
                return Err(throw_rsa(env, "KEY_SIZE_TOO_SMALL"));
            }
            let mut rng = Random::new(env);
            let made = env.blocking(|| RsaKey::generate(bits as usize, &e, &mut rng));
            made.map(|k| PKey::Rsa(k).into_peer(env)).map_err(|e| throw_rsa(env, e))
        })
        .method("RSA_size", sig!(KEY => "I"), |env: &Env, key: Ref| {
            let key = rsa_key(env, key)?;
            let PKey::Rsa(k) = &**key else { return Ok(0) };
            Ok::<_, Thrown>(k.size() as i32)
        })
        .method("get_RSA_public_params", sig!(KEY => "[[B"), |env: &Env, key: Ref| {
            let key = rsa_key(env, key)?;
            let PKey::Rsa(k) = &**key else { return Ok(Ref::NULL) };
            arrays(env, &[number(&k.n), number(&k.e)])
        })
        .method("get_RSA_private_params", sig!(KEY => "[[B"), |env: &Env, key: Ref| {
            let key = rsa_key(env, key)?;
            let PKey::Rsa(k) = &**key else { return Ok(Ref::NULL) };
            match k.parts() {
                Some(parts) => arrays(env, &parts.map(|p| number(&p))),
                None => Err(throw_runtime(env, "get_RSA_private_params: the key has no private part")),
            }
        })
        .method(
            "getRSAPrivateKeyWrapper",
            "(Ljava/security/PrivateKey;[B)J",
            |env: &Env, key: Ref, n: Ref| {
                let n = trim(&all(env, n)?).to_vec();
                let private = Some(Private::Java(env.global(key)));
                Ok::<_, Thrown>(PKey::Rsa(RsaKey { n, e: Vec::new(), public: None, private }).into_peer(env))
            },
        )
        .method(
            "getECPrivateKeyWrapper",
            sig!("Ljava/security/PrivateKey;" GROUP => "J"),
            |env: &Env, key: Ref, group: Ref| {
                let curve = *peer::<Curve>(env, group)?;
                let private = Some(Private::Java(env.global(key)));
                Ok::<_, Thrown>(PKey::Ec(EcKey { curve, public: None, private }).into_peer(env))
            },
        );
}

fn new_ec_key(env: &Env, group: Ref, point: Ref, secret: Ref) -> Result<PKeyPeer, Thrown> {
    let curve = *peer::<Curve>(env, group)?;
    let public = match point.non_null() {
        Some(p) => Some(super::hash::lock(&*peer::<std::sync::Mutex<Vec<u8>>>(env, p)?).clone()),
        None => None,
    };
    let secret = optional(env, secret)?;
    // The public part of a private key is what its number says.
    let public = match &secret {
        Some(s) => Some(curve.public(s).map_err(|e| throw_ec(env, e))?),
        None => public,
    };
    Ok(PKey::Ec(EcKey { curve, public, private: secret.map(Private::Own) }).into_peer(env))
}
