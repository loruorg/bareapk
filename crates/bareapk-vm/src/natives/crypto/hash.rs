//! Digests, HMAC and CMAC.

use std::sync::Mutex;

use digest::Digest;

use super::{direct, native, throw_runtime};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

/// A digest function. Java code holds its number in the place of a pointer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Md {
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

const ALL: [Md; 6] = [Md::Md5, Md::Sha1, Md::Sha224, Md::Sha256, Md::Sha384, Md::Sha512];
const FIRST: i64 = 0x100;

impl Md {
    pub fn handle(self) -> i64 {
        FIRST + self as i64
    }

    pub fn from_handle(env: &Env, handle: i64) -> Result<Md, Thrown> {
        let found = usize::try_from(handle - FIRST).ok().and_then(|i| ALL.get(i)).copied();
        found.ok_or_else(|| env.throw_null("evp_md == null"))
    }

    pub fn size(self) -> usize {
        match self {
            Md::Md5 => 16,
            Md::Sha1 => 20,
            Md::Sha224 => 28,
            Md::Sha256 => 32,
            Md::Sha384 => 48,
            Md::Sha512 => 64,
        }
    }

    fn block(self) -> usize {
        if matches!(self, Md::Sha384 | Md::Sha512) { 128 } else { 64 }
    }

    fn by_name(name: &str) -> Option<Md> {
        Some(match &*name.to_ascii_lowercase() {
            "md5" => Md::Md5,
            "sha1" | "sha-1" => Md::Sha1,
            "sha224" | "sha-224" => Md::Sha224,
            "sha256" | "sha-256" => Md::Sha256,
            "sha384" | "sha-384" => Md::Sha384,
            "sha512" | "sha-512" => Md::Sha512,
            _ => return None,
        })
    }

    pub fn hash(self, parts: &[&[u8]]) -> Vec<u8> {
        let mut h = Hasher::new(self);
        parts.iter().for_each(|p| h.update(p));
        h.finish()
    }
}

#[derive(Clone)]
pub(super) enum Hasher {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha224(sha2::Sha224),
    Sha256(sha2::Sha256),
    Sha384(sha2::Sha384),
    Sha512(sha2::Sha512),
}

macro_rules! each {
    ($on:expr, $h:ident => $e:expr) => {
        match $on {
            Hasher::Md5($h) => $e,
            Hasher::Sha1($h) => $e,
            Hasher::Sha224($h) => $e,
            Hasher::Sha256($h) => $e,
            Hasher::Sha384($h) => $e,
            Hasher::Sha512($h) => $e,
        }
    };
}

impl Hasher {
    pub fn new(md: Md) -> Hasher {
        match md {
            Md::Md5 => Hasher::Md5(Digest::new()),
            Md::Sha1 => Hasher::Sha1(Digest::new()),
            Md::Sha224 => Hasher::Sha224(Digest::new()),
            Md::Sha256 => Hasher::Sha256(Digest::new()),
            Md::Sha384 => Hasher::Sha384(Digest::new()),
            Md::Sha512 => Hasher::Sha512(Digest::new()),
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        each!(self, h => h.update(data));
    }

    pub fn finish(self) -> Vec<u8> {
        each!(self, h => h.finalize().to_vec())
    }
}

/// A running digest, which is also the base of signatures.
#[derive(Default)]
pub(super) struct MdCtx {
    pub md: Option<Md>,
    pub hasher: Option<Hasher>,
    pub signer: Option<super::sign::Use>,
}

pub(super) type MdCtxPeer = Peer<Mutex<MdCtx>>;

pub(super) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct HmacState {
    md: Md,
    inner: Hasher,
    outer: Hasher,
}

type Hmac = Mutex<Option<HmacState>>;

fn hmac_start(md: Md, key: &[u8]) -> HmacState {
    let mut block = if key.len() > md.block() { md.hash(&[key]) } else { key.to_vec() };
    block.resize(md.block(), 0);
    let start = |pad: u8| {
        let mut h = Hasher::new(md);
        h.update(&block.iter().map(|b| b ^ pad).collect::<Vec<u8>>());
        h
    };
    HmacState { md, inner: start(0x36), outer: start(0x5c) }
}

#[derive(Default)]
struct Cmac {
    key: Option<super::cipher::Block>,
    last: Vec<u8>,
    state: [u8; 16],
}

impl Cmac {
    fn update(&mut self, data: &[u8]) {
        for b in data {
            // The last block is treated in another way, so it waits until more comes.
            if self.last.len() == 16 {
                self.mix();
            }
            self.last.push(*b);
        }
    }

    fn mix(&mut self) {
        self.state.iter_mut().zip(&self.last).for_each(|(s, b)| *s ^= b);
        self.last.clear();
        if let Some(k) = &self.key {
            k.encrypt(&mut self.state);
        }
    }

    fn finish(&mut self) -> Vec<u8> {
        let mut key = [0; 16];
        if let Some(k) = &self.key {
            k.encrypt(&mut key);
        }
        let double = |k: [u8; 16]| {
            let v = u128::from_be_bytes(k);
            ((v << 1) ^ if v >> 127 != 0 { 0x87 } else { 0 }).to_be_bytes()
        };
        key = double(key);
        if self.last.len() < 16 {
            key = double(key);
            self.last.push(0x80);
            self.last.resize(16, 0);
        }
        self.last.iter_mut().zip(key).for_each(|(b, k)| *b ^= k);
        self.mix();
        let out = self.state.to_vec();
        self.state = [0; 16];
        out
    }
}

fn data(env: &Env, bytes: Ref, at: i32, n: i32) -> Result<Vec<u8>, Thrown> {
    super::range(env, bytes, at, n)
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = native(reg);
    c.method("EVP_get_digestbyname", "(Ljava/lang/String;)J", |env: &Env, name: String| {
        Md::by_name(&name)
            .map(Md::handle)
            .ok_or_else(|| throw_runtime(env, &format!("no digest named {name}")))
    })
    .method("EVP_MD_size", "(J)I", |env: &Env, md: i64| Md::from_handle(env, md).map(|m| m.size() as i32))
    .method("EVP_MD_CTX_create", "()J", |env: &Env| Peer::new(env, Mutex::new(MdCtx::default())))
    .method("EVP_MD_CTX_destroy", "(J)V", |env: &Env, raw: i64| {
        env.free_peer(raw);
    })
    .method("EVP_MD_CTX_cleanup", sig!(MD_CTX => "V"), |env: &Env, ctx: Ref| {
        *lock(&*super::peer::<Mutex<MdCtx>>(env, ctx)?) = MdCtx::default();
        Ok::<_, Thrown>(())
    })
    .method("EVP_MD_CTX_copy_ex", sig!(MD_CTX MD_CTX => "I"), |env: &Env, to: Ref, from: Ref| {
        let from: MdCtxPeer = super::peer(env, from)?;
        let to: MdCtxPeer = super::peer(env, to)?;
        let copy = {
            let f = lock(&from);
            MdCtx { md: f.md, hasher: f.hasher.clone(), signer: f.signer.clone() }
        };
        *lock(&to) = copy;
        Ok::<_, Thrown>(1)
    })
    .method("EVP_DigestInit_ex", sig!(MD_CTX "J" => "I"), |env: &Env, ctx: Ref, md: i64| {
        let md = Md::from_handle(env, md)?;
        let ctx: MdCtxPeer = super::peer(env, ctx)?;
        *lock(&ctx) = MdCtx { md: Some(md), hasher: Some(Hasher::new(md)), signer: None };
        Ok::<_, Thrown>(1)
    })
    .method(
        "EVP_DigestFinal_ex",
        sig!(MD_CTX "[BI" => "I"),
        |env: &Env, ctx: Ref, out: Ref, at: i32| {
            let ctx: MdCtxPeer = super::peer(env, ctx)?;
            let Some(h) = lock(&ctx).hasher.take() else {
                return Err(throw_runtime(env, "digest is not started"));
            };
            let sum = h.finish();
            env.array_range::<i8>(out, at, sum.len() as i32)?.write(0, bytemuck::cast_slice(&sum));
            Ok(sum.len() as i32)
        },
    );
    for name in ["EVP_DigestUpdate", "EVP_DigestSignUpdate", "EVP_DigestVerifyUpdate"] {
        c.method(name, sig!(MD_CTX "[BII" => "V"), |env: &Env, ctx: Ref, b: Ref, at: i32, n: i32| {
            let part = data(env, b, at, n)?;
            update(env, ctx, &part)
        });
    }
    for name in ["EVP_DigestUpdateDirect", "EVP_DigestSignUpdateDirect", "EVP_DigestVerifyUpdateDirect"] {
        c.method(name, sig!(MD_CTX "JI" => "V"), |env: &Env, ctx: Ref, at: i64, n: i32| {
            update(env, ctx, direct(at, n))
        });
    }
    c.method("HMAC_CTX_new", "()J", |env: &Env| Peer::new(env, Hmac::default()))
        .method("HMAC_CTX_free", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("HMAC_Init_ex", sig!(HMAC_CTX "[BJ" => "V"), |env: &Env, ctx: Ref, key: Ref, md: i64| {
            let md = Md::from_handle(env, md)?;
            let key = super::all(env, key)?;
            *lock(&*super::peer::<Hmac>(env, ctx)?) = Some(hmac_start(md, &key));
            Ok::<_, Thrown>(())
        })
        .method(
            "HMAC_Update",
            sig!(HMAC_CTX "[BII" => "V"),
            |env: &Env, ctx: Ref, b: Ref, at: i32, n: i32| {
                let part = data(env, b, at, n)?;
                if let Some(s) = lock(&*super::peer::<Hmac>(env, ctx)?).as_mut() {
                    s.inner.update(&part);
                }
                Ok::<_, Thrown>(())
            },
        )
        .method("HMAC_UpdateDirect", sig!(HMAC_CTX "JI" => "V"), |env: &Env, ctx: Ref, at: i64, n: i32| {
            if let Some(s) = lock(&*super::peer::<Hmac>(env, ctx)?).as_mut() {
                s.inner.update(direct(at, n));
            }
            Ok::<_, Thrown>(())
        })
        .method("HMAC_Final", sig!(HMAC_CTX => "[B"), |env: &Env, ctx: Ref| {
            let state = lock(&*super::peer::<Hmac>(env, ctx)?).take();
            let Some(mut s) = state else { return Err(throw_runtime(env, "HMAC is not started")) };
            debug_assert!(s.md.size() <= 64);
            s.outer.update(&s.inner.finish());
            super::array(env, &s.outer.finish())
        })
        .method("CMAC_CTX_new", "()J", |env: &Env| Peer::new(env, Mutex::new(Cmac::default())))
        .method("CMAC_CTX_free", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("CMAC_Init", sig!(CMAC_CTX "[B" => "V"), |env: &Env, ctx: Ref, key: Ref| {
            let key = super::all(env, key)?;
            let Some(key) = super::cipher::Block::aes(&key) else {
                return Err(throw_runtime(env, "CMAC_Init: Unsupported key length"));
            };
            *lock(&*super::peer::<Mutex<Cmac>>(env, ctx)?) = Cmac { key: Some(key), ..Cmac::default() };
            Ok(())
        })
        .method(
            "CMAC_Update",
            sig!(CMAC_CTX "[BII" => "V"),
            |env: &Env, ctx: Ref, b: Ref, at: i32, n: i32| {
                let part = data(env, b, at, n)?;
                lock(&*super::peer::<Mutex<Cmac>>(env, ctx)?).update(&part);
                Ok::<_, Thrown>(())
            },
        )
        .method("CMAC_UpdateDirect", sig!(CMAC_CTX "JI" => "V"), |env: &Env, ctx: Ref, at: i64, n: i32| {
            lock(&*super::peer::<Mutex<Cmac>>(env, ctx)?).update(direct(at, n));
            Ok::<_, Thrown>(())
        })
        .method("CMAC_Final", sig!(CMAC_CTX => "[B"), |env: &Env, ctx: Ref| {
            let sum = lock(&*super::peer::<Mutex<Cmac>>(env, ctx)?).finish();
            super::array(env, &sum)
        });
}

fn update(env: &Env, ctx: Ref, data: &[u8]) -> Result<(), Thrown> {
    let ctx: MdCtxPeer = super::peer(env, ctx)?;
    match lock(&ctx).hasher.as_mut() {
        Some(h) => {
            h.update(data);
            Ok(())
        }
        None => Err(throw_runtime(env, "digest is not started")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HMAC of a whole message.
    fn hmac(md: Md, key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut s = hmac_start(md, key);
        s.inner.update(data);
        s.outer.update(&s.inner.finish());
        s.outer.finish()
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn values_from_the_standards() {
        // RFC 2202 and RFC 4231, test case 2, and RFC 4493, examples 1 and 2.
        assert_eq!(
            hex(&hmac(Md::Sha1, b"Jefe", b"what do ya want for nothing?")),
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"
        );
        assert!(
            hex(&hmac(Md::Sha256, b"Jefe", b"what do ya want for nothing?"))
                .starts_with("5bdcc146bf60754e6a042426")
        );
        let key =
            [0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c];
        let mac = |data: &[u8]| {
            let mut c = Cmac { key: super::super::cipher::Block::aes(&key), ..Cmac::default() };
            c.update(data);
            hex(&c.finish())
        };
        assert_eq!(mac(b""), "bb1d6929e95937287fa37d129b756746");
        let text =
            [0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a];
        assert_eq!(mac(&text), "070a16b46b4d4144f79bdd9dd04a287c");
    }
}
