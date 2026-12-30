//! Signatures, and encryption with RSA keys.

use std::sync::{Arc, Mutex};

use super::ec::throw_ec;
use super::hash::{Hasher, Md, MdCtx, MdCtxPeer, lock};
use super::keys::{EcKey, PKey, PKeyPeer, Private, RsaKey, throw_rsa};
use super::{Random, all, array, named, native, pad, peer, range, store, throw_runtime};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

/// The paddings by their number in OpenSSL.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Padding {
    Pkcs1 = 1,
    None = 3,
    Oaep = 4,
    Pss = 6,
}

impl Padding {
    fn new(env: &Env, number: i32) -> Result<Padding, Thrown> {
        [Padding::Pkcs1, Padding::None, Padding::Oaep, Padding::Pss]
            .into_iter()
            .find(|p| *p as i32 == number)
            .ok_or_else(|| throw_rsa(env, "UNKNOWN_PADDING_TYPE"))
    }
}

/// How long the salt of a PSS signature is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Salt {
    /// As long as the digest.
    Digest,
    /// As long as possible. A check takes any length.
    Max,
    Bytes(usize),
}

/// A key with the choices for its use.
#[derive(Clone)]
pub(super) struct Use {
    pub key: Arc<PKey>,
    pub padding: Padding,
    pub salt: Salt,
    pub md: Md,
    pub mgf: Option<Md>,
    pub label: Vec<u8>,
}

impl Use {
    pub fn new(key: Arc<PKey>, md: Md) -> Use {
        Use { key, padding: Padding::Pkcs1, salt: Salt::Max, md, mgf: None, label: Vec::new() }
    }

    fn mgf(&self) -> Md {
        self.mgf.unwrap_or(self.md)
    }

    /// Signs a digest.
    pub fn sign(&self, env: &Env, digest: &[u8]) -> Result<Vec<u8>, Thrown> {
        let key = match &*self.key {
            PKey::Ec(_) => return sign_digest_ec(env, &self.key, digest),
            PKey::Rsa(k) => k,
        };
        if self.padding != Padding::Pss {
            return sign_rsa(env, key, &pad::with_digest_info(self.md, digest), Padding::Pkcs1);
        }
        let most = (key.bits() - 1).div_ceil(8).saturating_sub(self.md.size() + 2);
        let mut salt = vec![
            0;
            match self.salt {
                Salt::Digest => self.md.size(),
                Salt::Max => most,
                Salt::Bytes(n) => n,
            }
        ];
        env.vm().os().getrandom(&mut salt);
        let block =
            pad::pss(digest, key.bits(), self.md, self.mgf(), &salt).map_err(|e| throw_rsa(env, e))?;
        sign_rsa(env, key, &block, Padding::None)
    }

    pub fn verify(&self, digest: &[u8], signature: &[u8]) -> bool {
        match &*self.key {
            PKey::Ec(EcKey { curve, public: Some(p), .. }) => curve.verify(p, digest, signature),
            PKey::Ec(_) => false,
            PKey::Rsa(k) => {
                let Ok(block) = (if signature.len() == k.size() { k.open(signature) } else { Err("") })
                else {
                    return false;
                };
                if self.padding == Padding::Pss {
                    let salt = match self.salt {
                        Salt::Digest => Some(self.md.size()),
                        Salt::Max => None,
                        Salt::Bytes(n) => Some(n),
                    };
                    return pad::check_pss(&block, digest, k.bits(), self.md, self.mgf(), salt);
                }
                pad::open_sign_v15(&block).is_ok_and(|t| t == pad::with_digest_info(self.md, digest))
            }
        }
    }
}

const UPCALLS: &str = "com/android/org/conscrypt/CryptoUpcalls";

/// Lets the Java key of another provider work. It gives null when it cannot.
fn upcall(env: &Env, made: Result<Ref, Thrown>) -> Result<Vec<u8>, Thrown> {
    match made?.non_null() {
        Some(r) => all(env, r),
        None => Err(env.throw("java/security/SignatureException", "Could not sign with the private key")),
    }
}

fn sign_rsa(env: &Env, key: &RsaKey, data: &[u8], padding: Padding) -> Result<Vec<u8>, Thrown> {
    if let Some(Private::Java(java)) = &key.private {
        let args = (java.get(env), padding as i32, array(env, data)?);
        let made = env.call_static(
            UPCALLS,
            "rsaSignDigestWithPrivateKey",
            "(Ljava/security/PrivateKey;I[B)[B",
            args,
        );
        return upcall(env, made);
    }
    let block = match padding {
        Padding::Pkcs1 => pad::sign_v15(data, key.size()).map_err(|e| throw_rsa(env, e))?,
        _ if data.len() < key.size() => return Err(throw_rsa(env, "DATA_TOO_SMALL")),
        _ if data.len() > key.size() => return Err(throw_rsa(env, "DATA_TOO_LARGE_FOR_KEY_SIZE")),
        _ => data.to_vec(),
    };
    let mut rng = Random::new(env);
    env.blocking(|| key.close(&block, &mut rng)).map_err(|e| throw_rsa(env, e))
}

pub(super) fn sign_digest_ec(env: &Env, key: &PKey, digest: &[u8]) -> Result<Vec<u8>, Thrown> {
    match key {
        PKey::Ec(EcKey { private: Some(Private::Java(java)), .. }) => {
            let args = (java.get(env), array(env, digest)?);
            upcall(
                env,
                env.call_static(
                    UPCALLS,
                    "ecSignDigestWithPrivateKey",
                    "(Ljava/security/PrivateKey;[B)[B",
                    args,
                ),
            )
        }
        PKey::Ec(EcKey { curve, private: Some(Private::Own(s)), .. }) => {
            curve.sign(s, digest, &mut Random::new(env)).map_err(|e| throw_ec(env, e))
        }
        _ => Err(throw_runtime(env, "ECDSA_sign: the key has no private part")),
    }
}

/// The private operation for decryption.
fn decrypt_rsa(env: &Env, key: &RsaKey, data: &[u8], padding: Padding) -> Result<Vec<u8>, Thrown> {
    if let Some(Private::Java(java)) = &key.private {
        let args = (java.get(env), padding as i32, array(env, data)?);
        let made =
            env.call_static(UPCALLS, "rsaDecryptWithPrivateKey", "(Ljava/security/PrivateKey;I[B)[B", args);
        return upcall(env, made);
    }
    if data.len() != key.size() {
        return Err(throw_rsa(env, "DATA_LEN_NOT_EQUAL_TO_MOD_LEN"));
    }
    let mut rng = Random::new(env);
    let block = env.blocking(|| key.close(data, &mut rng)).map_err(|e| throw_rsa(env, e))?;
    if padding == Padding::Pkcs1 {
        pad::open_encrypt_v15(&block).map_err(|e| throw_rsa(env, e))
    } else {
        Ok(block)
    }
}

fn start(env: &Env, ctx: Ref, md: i64, key: Ref) -> Result<i64, Thrown> {
    let ctx: MdCtxPeer = peer(env, ctx)?;
    let key: PKeyPeer = peer(env, key)?;
    let md = Md::from_handle(env, md)?;
    let signer = Some(Use::new(Arc::clone(&key), md));
    *lock(&ctx) = MdCtx { md: Some(md), hasher: Some(Hasher::new(md)), signer };
    // Java gives this number only to the `EVP_PKEY_CTX_set_*` methods, and never frees it.
    Ok(ctx.raw())
}

fn finish(env: &Env, ctx: Ref) -> Result<(Vec<u8>, Use), Thrown> {
    let ctx: MdCtxPeer = peer(env, ctx)?;
    let mut c = lock(&ctx);
    match (c.hasher.take(), c.signer.clone()) {
        (Some(h), Some(u)) => Ok((h.finish(), u)),
        _ => Err(throw_runtime(env, "signature is not started")),
    }
}

fn change(env: &Env, ctx: i64, f: impl FnOnce(&mut Use)) -> Result<(), Thrown> {
    let ctx: MdCtxPeer = named(env, ctx)?;
    match lock(&ctx).signer.as_mut() {
        Some(u) => {
            f(u);
            Ok(())
        }
        None => Err(throw_runtime(env, "the context has no key")),
    }
}

/// `RSA_public_encrypt` and its relatives: the input, the size of the key, and where the result goes.
type RawRsa = fn(&Env, &RsaKey, &[u8], Padding) -> Result<Vec<u8>, Thrown>;

fn raw_rsa(run: RawRsa) -> impl Fn(&Env, i32, Ref, Ref, Ref, i32) -> Result<i32, Thrown> {
    move |env, n, from, to, key, padding| {
        let key: PKeyPeer = peer(env, key)?;
        let PKey::Rsa(k) = &**key else { return Err(throw_runtime(env, "the key is not an RSA key")) };
        let data = range(env, from, 0, n)?;
        let made = run(env, k, &data, Padding::new(env, padding)?)?;
        store(env, to, 0, &made)
    }
}

fn encrypt_rsa(env: &Env, key: &RsaKey, data: &[u8], padding: Padding) -> Result<Vec<u8>, Thrown> {
    let random = |b: &mut [u8]| env.vm().os().getrandom(b);
    let block = match padding {
        Padding::Pkcs1 => pad::encrypt_v15(data, key.size(), random),
        _ if data.len() < key.size() => Err("DATA_TOO_SMALL"),
        _ if data.len() > key.size() => Err("DATA_TOO_LARGE_FOR_KEY_SIZE"),
        _ => Ok(data.to_vec()),
    };
    block.and_then(|b| key.open(&b)).map_err(|e| throw_rsa(env, e))
}

fn recover_rsa(env: &Env, key: &RsaKey, data: &[u8], padding: Padding) -> Result<Vec<u8>, Thrown> {
    if data.len() != key.size() {
        return Err(throw_rsa(env, "DATA_LEN_NOT_EQUAL_TO_MOD_LEN"));
    }
    let block = key.open(data).map_err(|e| throw_rsa(env, e))?;
    if padding == Padding::Pkcs1 {
        pad::open_sign_v15(&block).map_err(|e| throw_rsa(env, e))
    } else {
        Ok(block)
    }
}

/// Encrypts or decrypts with the choices of a context.
fn crypt(env: &Env, ctx: Ref, out: Ref, out_at: i32, data: &[u8], encrypt: bool) -> Result<i32, Thrown> {
    let ctx: MdCtxPeer = peer(env, ctx)?;
    let Some(u) = lock(&ctx).signer.clone() else { return Err(throw_runtime(env, "the context has no key")) };
    let PKey::Rsa(key) = &*u.key else {
        return Err(env.throw("java/security/InvalidKeyException", "the key cannot encrypt"));
    };
    let how = (u.md, u.mgf(), &u.label[..]);
    let made = match (u.padding, encrypt) {
        (Padding::Oaep, true) => pad::oaep(data, key.size(), how, |b| env.vm().os().getrandom(b))
            .and_then(|b| key.open(&b))
            .map_err(|e| throw_rsa(env, e))?,
        (Padding::Oaep, false) => {
            let block = decrypt_rsa(env, key, data, Padding::None)?;
            pad::open_oaep(&block, how).map_err(|e| throw_rsa(env, e))?
        }
        (p, true) => encrypt_rsa(env, key, data, p)?,
        (p, false) => decrypt_rsa(env, key, data, p)?,
    };
    store(env, out, out_at, &made)
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = native(reg);
    c.method("EVP_DigestSignInit", sig!(MD_CTX "J" KEY => "J"), start)
        .method("EVP_DigestVerifyInit", sig!(MD_CTX "J" KEY => "J"), start)
        .method("EVP_DigestSignFinal", sig!(MD_CTX => "[B"), |env: &Env, ctx: Ref| {
            let (digest, how) = finish(env, ctx)?;
            array(env, &how.sign(env, &digest)?)
        })
        .method(
            "EVP_DigestVerifyFinal",
            sig!(MD_CTX "[BII" => "Z"),
            |env: &Env, ctx: Ref, b: Ref, at: i32, n: i32| {
                let signature = range(env, b, at, n)?;
                let (digest, how) = finish(env, ctx)?;
                Ok::<_, Thrown>(how.verify(&digest, &signature))
            },
        )
        .method("EVP_PKEY_CTX_set_rsa_padding", "(JI)V", |env: &Env, ctx: i64, p: i32| {
            let padding = Padding::new(env, p)?;
            change(env, ctx, |u| u.padding = padding)
        })
        .method("EVP_PKEY_CTX_set_rsa_pss_saltlen", "(JI)V", |env: &Env, ctx: i64, n: i32| {
            change(env, ctx, |u| {
                u.salt = match n {
                    -1 => Salt::Digest,
                    n => usize::try_from(n).map_or(Salt::Max, Salt::Bytes),
                }
            })
        })
        .method("EVP_PKEY_CTX_set_rsa_mgf1_md", "(JJ)V", |env: &Env, ctx: i64, md: i64| {
            let md = Md::from_handle(env, md)?;
            change(env, ctx, |u| u.mgf = Some(md))
        })
        .method("EVP_PKEY_CTX_set_rsa_oaep_md", "(JJ)V", |env: &Env, ctx: i64, md: i64| {
            let md = Md::from_handle(env, md)?;
            change(env, ctx, |u| u.md = md)
        })
        .method("EVP_PKEY_CTX_set_rsa_oaep_label", "(J[B)V", |env: &Env, ctx: i64, label: Ref| {
            let label = all(env, label)?;
            change(env, ctx, |u| u.label = label)
        })
        .method("EVP_PKEY_CTX_free", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        });
    for (init, run, encrypt) in [
        ("EVP_PKEY_encrypt_init", "EVP_PKEY_encrypt", true),
        ("EVP_PKEY_decrypt_init", "EVP_PKEY_decrypt", false),
    ] {
        c.method(init, sig!(KEY => "J"), |env: &Env, key: Ref| {
            let key: PKeyPeer = peer(env, key)?;
            // SHA-1 is what OAEP uses if nothing else is set.
            let signer = Some(Use::new(Arc::clone(&key), Md::Sha1));
            Ok::<_, Thrown>(Peer::new(env, Mutex::new(MdCtx { signer, ..MdCtx::default() })))
        })
        .method(
            run,
            sig!(KEY_CTX "[BI[BII" => "I"),
            move |env: &Env, ctx: Ref, out: Ref, out_at: i32, from: Ref, at: i32, n: i32| {
                let data = range(env, from, at, n)?;
                crypt(env, ctx, out, out_at, &data, encrypt)
            },
        );
    }
    let raw = sig!("I[B[B" KEY "I" => "I");
    c.method("RSA_public_encrypt", raw, raw_rsa(encrypt_rsa))
        .method("RSA_private_decrypt", raw, raw_rsa(decrypt_rsa))
        .method("RSA_private_encrypt", raw, raw_rsa(sign_rsa))
        .method("RSA_public_decrypt", raw, raw_rsa(recover_rsa));
}
