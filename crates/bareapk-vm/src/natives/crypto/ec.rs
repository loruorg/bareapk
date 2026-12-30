//! Elliptic curves: groups, points, key agreement and signatures.

use elliptic_curve::Generate;
use elliptic_curve::sec1::ToSec1Point;
use num_bigint::BigUint;
use rand_core::CryptoRng;

use super::keys::{EcKey, PKey, PKeyPeer, Private};
use super::{Random, all, array, arrays, der, native, peer, store, throw_runtime};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Curve {
    P224,
    P256,
    P384,
    P521,
}

/// Runs code with the module of the curve under one name.
macro_rules! on {
    ($curve:expr, $k:ident => $body:expr) => {
        match $curve {
            Curve::P224 => {
                use p224 as $k;
                $body
            }
            Curve::P256 => {
                use p256 as $k;
                $body
            }
            Curve::P384 => {
                use p384 as $k;
                $body
            }
            Curve::P521 => {
                use p521 as $k;
                $body
            }
        }
    };
}

/// Names that a curve has in OpenSSL, in SEC 2 and at NIST, and its object identifier.
const NAMES: [(Curve, [&str; 3], &str); 4] = [
    (Curve::P224, ["secp224r1", "secp224r1", "P-224"], "1.3.132.0.33"),
    (Curve::P256, ["prime256v1", "secp256r1", "P-256"], "1.2.840.10045.3.1.7"),
    (Curve::P384, ["secp384r1", "secp384r1", "P-384"], "1.3.132.0.34"),
    (Curve::P521, ["secp521r1", "secp521r1", "P-521"], "1.3.132.0.35"),
];

/// What is wrong with a signature, a point or a number.
pub(super) type Wrong = &'static str;

impl Curve {
    fn row(self) -> &'static (Curve, [&'static str; 3], &'static str) {
        &NAMES[self as usize]
    }

    pub fn nist_name(self) -> &'static str {
        self.row().1[2]
    }

    pub fn oid(self) -> Vec<u8> {
        der::oid_bytes(self.row().2).unwrap_or_default()
    }

    pub fn from_oid(oid: &[u8]) -> Option<Curve> {
        let text = der::oid_text(oid)?;
        NAMES.iter().find(|n| n.2 == text).map(|n| n.0)
    }

    fn by_name(name: &str) -> Option<Curve> {
        NAMES.iter().find(|n| n.1.contains(&name)).map(|n| n.0)
    }

    pub fn bits(self) -> usize {
        match self {
            Curve::P224 => 224,
            Curve::P256 => 256,
            Curve::P384 => 384,
            Curve::P521 => 521,
        }
    }

    /// The length of a coordinate and of a private key.
    pub fn size(self) -> usize {
        self.bits().div_ceil(8)
    }

    /// The prime of the field.
    fn p(self) -> BigUint {
        let two = |n: u32| BigUint::from(1u8) << n;
        let one = two(0);
        match self {
            Curve::P224 => two(224) + one - two(96),
            Curve::P256 => two(256) + two(192) + two(96) - two(224) - one,
            Curve::P384 => two(384) + two(32) - two(128) - two(96) - one,
            Curve::P521 => two(521) - one,
        }
    }

    pub fn order(self) -> BigUint {
        use elliptic_curve::ff::PrimeField;
        // One less than the order is the largest private key.
        let last = on!(self, k => (k::Scalar::ZERO - k::Scalar::ONE).to_repr().to_vec());
        BigUint::from_bytes_be(&last) + 1u8
    }

    pub fn generator(self) -> Vec<u8> {
        self.public(&[1]).unwrap_or_default()
    }

    /// The numbers p, a and b of the curve equation.
    fn equation(self) -> [BigUint; 3] {
        let (p, g) = (self.p(), self.generator());
        let (x, y) = self.split(&g);
        let a = &p - 3u8;
        // The generator is on the curve, so it tells b.
        let b = (&y * &y + (&p - (&x * &x * &x) % &p) + 3u8 * &x) % &p;
        [p, a, b]
    }

    fn split(self, point: &[u8]) -> (BigUint, BigUint) {
        let n = self.size();
        let part = |at: usize| BigUint::from_bytes_be(point.get(at..at + n).unwrap_or_default());
        (part(1), part(1 + n))
    }

    /// A number with the length of a coordinate. None if it is larger.
    fn fit(self, bytes: &[u8]) -> Option<Vec<u8>> {
        let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
        let used = &bytes[start..];
        let mut out = vec![0; self.size().checked_sub(used.len())?];
        out.extend_from_slice(used);
        Some(out)
    }

    /// The public point of a private key, or why the key is not valid.
    pub fn public(self, secret: &[u8]) -> Result<Vec<u8>, Wrong> {
        let secret = self.fit(secret).ok_or("INVALID_PRIVATE_KEY")?;
        on!(self, k => {
            let key = k::SecretKey::from_slice(&secret).map_err(|_| "INVALID_PRIVATE_KEY")?;
            Ok(key.public_key().to_sec1_point(false).as_bytes().to_vec())
        })
    }

    pub fn random_secret(self, rng: &mut impl CryptoRng) -> Vec<u8> {
        on!(self, k => k::SecretKey::generate_from_rng(rng).to_bytes().to_vec())
    }

    /// The point in its long form, if it is on the curve.
    pub fn check(self, point: &[u8]) -> Result<Vec<u8>, Wrong> {
        on!(self, k => {
            let key = k::PublicKey::from_sec1_bytes(point).map_err(|_| "POINT_IS_NOT_ON_CURVE")?;
            Ok(key.to_sec1_point(false).as_bytes().to_vec())
        })
    }

    pub fn point(self, x: &[u8], y: &[u8]) -> Result<Vec<u8>, Wrong> {
        let (Some(x), Some(y)) = (self.fit(x), self.fit(y)) else { return Err("POINT_IS_NOT_ON_CURVE") };
        self.check(&[&[4], &x[..], &y[..]].concat())
    }

    pub fn agree(self, secret: &[u8], point: &[u8]) -> Result<Vec<u8>, Wrong> {
        let secret = self.fit(secret).ok_or("INVALID_PRIVATE_KEY")?;
        on!(self, k => {
            let secret = k::SecretKey::from_slice(&secret).map_err(|_| "INVALID_PRIVATE_KEY")?;
            let public = k::PublicKey::from_sec1_bytes(point).map_err(|_| "POINT_IS_NOT_ON_CURVE")?;
            Ok(secret.diffie_hellman(&public).raw_secret_bytes().to_vec())
        })
    }

    /// Signs a digest. The signature is in DER.
    pub fn sign(self, secret: &[u8], digest: &[u8], rng: &mut impl CryptoRng) -> Result<Vec<u8>, Wrong> {
        let secret = self.fit(secret).ok_or("INVALID_PRIVATE_KEY")?;
        // Entropy in addition to the key and the digest protects against faults, and the result differs each time.
        let mut extra = [0; 32];
        rng.fill_bytes(&mut extra);
        on!(self, k => {
            let secret = k::SecretKey::from_slice(&secret).map_err(|_| "INVALID_PRIVATE_KEY")?;
            let scalar = secret.to_nonzero_scalar();
            let made = ecdsa::hazmat::sign_prehashed_rfc6979::<_, sha2::Sha512>(&scalar, digest, &extra);
            Ok(made.0.to_der().as_bytes().to_vec())
        })
    }

    pub fn verify(self, point: &[u8], digest: &[u8], signature: &[u8]) -> bool {
        on!(self, k => {
            let Ok(key) = k::PublicKey::from_sec1_bytes(point) else { return false };
            let Ok(signature) = k::ecdsa::Signature::from_der(signature) else { return false };
            ecdsa::hazmat::verify_prehashed(&key.to_projective(), digest, &signature).is_ok()
        })
    }
}

/// `BigInteger` reads a number with a sign, so a zero byte goes first.
fn number(n: &BigUint) -> Vec<u8> {
    let mut out = vec![0];
    out.extend(n.to_bytes_be());
    out
}

/// The point at infinity until Java sets the coordinates.
type Point = std::sync::Mutex<Vec<u8>>;

fn point(env: &Env, object: Ref) -> Result<Vec<u8>, Thrown> {
    let p: Peer<Point> = peer(env, object)?;
    Ok(super::hash::lock(&p).clone())
}

pub(super) fn throw_ec(env: &Env, why: Wrong) -> Thrown {
    throw_runtime(env, &format!("error:0f000000:elliptic curve routines:OPENSSL_internal:{why}"))
}

fn ec_key(env: &Env, key: Ref) -> Result<(PKeyPeer, Curve), Thrown> {
    let key: PKeyPeer = peer(env, key)?;
    match &**key {
        PKey::Ec(e) => {
            let curve = e.curve;
            Ok((key, curve))
        }
        PKey::Rsa(_) => Err(throw_runtime(env, "EVP_PKEY_get1_EC_KEY: the key is not an EC key")),
    }
}

fn group(env: &Env, object: Ref) -> Result<Curve, Thrown> {
    peer::<Curve>(env, object).map(|g| *g)
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = native(reg);
    c.method("EC_GROUP_new_by_curve_name", "(Ljava/lang/String;)J", |env: &Env, name: String| {
        Curve::by_name(&name).map_or(0, |c| Peer::new(env, c).raw())
    })
    .method(
        "EC_GROUP_new_arbitrary",
        "([B[B[B[B[B[BI)J",
        |env: &Env, p: Ref, a: Ref, b: Ref, x: Ref, y: Ref, order: Ref, cofactor: i32| {
            let mut given = Vec::new();
            for r in [p, a, b, x, y, order] {
                given.push(BigUint::from_bytes_be(&all(env, r)?));
            }
            let known = NAMES.iter().map(|n| n.0).find(|c| {
                let (x, y) = c.split(&c.generator());
                let [p, a, b] = c.equation();
                given == [p, a, b, x, y, c.order()]
            });
            match known {
                Some(c) if cofactor == 1 => Ok(Peer::new(env, c)),
                _ => Err(throw_ec(env, "UNKNOWN_GROUP")),
            }
        },
    )
    .method("EC_GROUP_clear_free", "(J)V", |env: &Env, raw: i64| {
        env.free_peer(raw);
    })
    .method("EC_GROUP_get_curve_name", sig!(GROUP => "Ljava/lang/String;"), |env: &Env, g: Ref| {
        group(env, g).map(|c| c.row().1[0])
    })
    .method("EC_GROUP_get_curve", sig!(GROUP => "[[B"), |env: &Env, g: Ref| {
        let parts = group(env, g)?.equation();
        arrays(env, &parts.map(|n| number(&n)))
    })
    .method("EC_GROUP_get_order", sig!(GROUP => "[B"), |env: &Env, g: Ref| {
        array(env, &number(&group(env, g)?.order()))
    })
    .method("EC_GROUP_get_cofactor", sig!(GROUP => "[B"), |env: &Env, g: Ref| {
        group(env, g)?;
        array(env, &[0, 1])
    })
    .method("EC_GROUP_get_degree", sig!(GROUP => "I"), |env: &Env, g: Ref| {
        group(env, g).map(|c| c.bits() as i32)
    })
    .method("EC_GROUP_get_generator", sig!(GROUP => "J"), |env: &Env, g: Ref| {
        group(env, g).map(|c| Peer::new(env, Point::new(c.generator())))
    })
    .method("EC_POINT_new", sig!(GROUP => "J"), |env: &Env, g: Ref| {
        group(env, g).map(|_| Peer::new(env, Point::default()))
    })
    .method("EC_POINT_clear_free", "(J)V", |env: &Env, raw: i64| {
        env.free_peer(raw);
    })
    .method("EC_POINT_get_affine_coordinates", sig!(GROUP POINT => "[[B"), |env: &Env, g: Ref, p: Ref| {
        let (curve, p) = (group(env, g)?, point(env, p)?);
        if p.is_empty() {
            return Err(throw_ec(env, "POINT_AT_INFINITY"));
        }
        let (x, y) = curve.split(&p);
        arrays(env, &[number(&x), number(&y)])
    })
    .method(
        "EC_POINT_set_affine_coordinates",
        sig!(GROUP POINT "[B[B" => "V"),
        |env: &Env, g: Ref, p: Ref, x: Ref, y: Ref| {
            let curve = group(env, g)?;
            let made = curve.point(&all(env, x)?, &all(env, y)?).map_err(|e| throw_ec(env, e))?;
            *super::hash::lock(&*peer::<Point>(env, p)?) = made;
            Ok::<_, Thrown>(())
        },
    )
    .method("EC_KEY_generate_key", sig!(GROUP => "J"), |env: &Env, g: Ref| {
        let curve = group(env, g)?;
        let secret = curve.random_secret(&mut Random::new(env));
        let public = curve.public(&secret).map_err(|e| throw_ec(env, e))?;
        let key = EcKey { curve, public: Some(public), private: Some(Private::Own(secret)) };
        Ok::<_, Thrown>(PKey::Ec(key).into_peer(env))
    })
    .method("EC_KEY_get1_group", sig!(KEY => "J"), |env: &Env, key: Ref| {
        ec_key(env, key).map(|(_, c)| Peer::new(env, c))
    })
    .method("EC_KEY_get_private_key", sig!(KEY => "[B"), |env: &Env, key: Ref| match &**ec_key(env, key)?.0 {
        PKey::Ec(EcKey { private: Some(Private::Own(s)), .. }) => {
            array(env, &number(&BigUint::from_bytes_be(s)))
        }
        _ => Ok(Ref::NULL),
    })
    .method("EC_KEY_get_public_key", sig!(KEY => "J"), |env: &Env, key: Ref| match &**ec_key(env, key)?.0 {
        PKey::Ec(EcKey { public: Some(p), .. }) => {
            Ok::<_, Thrown>(Peer::new(env, Point::new(p.clone())).raw())
        }
        _ => Ok(0),
    })
    .method("EC_KEY_marshal_curve_name", sig!(GROUP => "[B"), |env: &Env, g: Ref| {
        array(env, &der::wrap(der::OID, &[&group(env, g)?.oid()]))
    })
    .method("EC_KEY_parse_curve_name", "([B)J", |env: &Env, bytes: Ref| {
        let bytes = all(env, bytes)?;
        let curve = der::Reader(&bytes).want(der::OID).and_then(|o| Curve::from_oid(o.body));
        curve.map(|c| Peer::new(env, c)).ok_or_else(|| env.throw_io("Error reading ASN.1 encoding"))
    })
    .method(
        "ECDH_compute_key",
        sig!("[BI" KEY KEY => "I"),
        |env: &Env, out: Ref, at: i32, public: Ref, own: Ref| {
            let ((public, curve), (own, other)) = (ec_key(env, public)?, ec_key(env, own)?);
            let (
                PKey::Ec(EcKey { public: Some(p), .. }),
                PKey::Ec(EcKey { private: Some(Private::Own(s)), .. }),
            ) = (&**public, &**own)
            else {
                return Err(throw_runtime(env, "ECDH_compute_key: a key of the pair is missing"));
            };
            if curve != other {
                return Err(throw_ec(env, "INCOMPATIBLE_OBJECTS"));
            }
            let shared = curve.agree(s, p).map_err(|e| throw_ec(env, e))?;
            store(env, out, at, &shared)
        },
    )
    .method("ECDSA_size", sig!(KEY => "I"), |env: &Env, key: Ref| {
        let n = ec_key(env, key)?.1.size() + 1;
        let number = der::wrap(der::INTEGER, &[&vec![0; n]]);
        Ok::<_, Thrown>(der::wrap(der::SEQUENCE, &[&number, &number]).len() as i32)
    })
    .method("ECDSA_sign", sig!("[B[B" KEY => "I"), |env: &Env, digest: Ref, out: Ref, key: Ref| {
        let key = ec_key(env, key)?.0;
        let made = super::sign::sign_digest_ec(env, &key, &all(env, digest)?)?;
        store(env, out, 0, &made)
    })
    .method("ECDSA_verify", sig!("[B[B" KEY => "I"), |env: &Env, digest: Ref, signature: Ref, key: Ref| {
        let (key, curve) = ec_key(env, key)?;
        let PKey::Ec(EcKey { public: Some(p), .. }) = &**key else { return Ok(0) };
        Ok::<_, Thrown>(i32::from(curve.verify(p, &all(env, digest)?, &all(env, signature)?)))
    })
    .method("X25519", "([B[B[B)Z", |env: &Env, out: Ref, secret: Ref, public: Ref| {
        let (secret, public) = (all(env, secret)?, all(env, public)?);
        let (Ok(secret), Ok(public)) = (<[u8; 32]>::try_from(secret), <[u8; 32]>::try_from(public)) else {
            return Err(env.throw_argument("X25519 keys have 32 bytes"));
        };
        let shared = x25519_dalek::x25519(secret, public);
        store(env, out, 0, &shared)?;
        Ok(shared != [0; 32])
    })
    .method("X25519_keypair", "([B[B)V", |env: &Env, public: Ref, secret: Ref| {
        let mut s = [0; 32];
        env.vm().os().getrandom(&mut s);
        // RFC 7748 clears and sets these bits before use. Some libraries read the key and expect it done.
        s[0] &= 248;
        s[31] = s[31] & 127 | 64;
        store(env, public, 0, &x25519_dalek::x25519(s, x25519_dalek::X25519_BASEPOINT_BYTES))?;
        store(env, secret, 0, &s).map(|_| ())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_have_the_published_numbers() {
        let b = |c: Curve| format!("{:x}", c.equation()[2]);
        assert!(b(Curve::P256).starts_with("5ac635d8aa3a93e7b3ebbd55769886bc"));
        assert!(b(Curve::P384).starts_with("b3312fa7e23ee7e4988e056be3f82d19"));
        assert!(b(Curve::P224).starts_with("b4050a850c04b3abf5413256"));
        assert!(b(Curve::P521).starts_with("51953eb9618e1c9a1f929a21a0b68540"));
        assert!(format!("{:x}", Curve::P256.order()).ends_with("f3b9cac2fc632551"));
        for (c, _, oid) in NAMES {
            assert_eq!(Curve::from_oid(&der::oid_bytes(oid).unwrap()), Some(c));
            assert_eq!(c.equation()[0].bits() as usize, c.bits());
        }
    }
}
