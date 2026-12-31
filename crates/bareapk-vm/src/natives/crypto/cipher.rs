//! Block ciphers with their modes, stream ciphers, and ciphers with authentication.

use std::sync::Mutex;

use ::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aead::consts::{U12, U13, U14, U15, U16};
use aead::{Aead, Payload};
use aes_gcm::AesGcm;

use super::hash::lock;
use super::{native, throw_runtime};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

/// A block cipher with its key.
#[derive(Clone)]
pub(super) enum Block {
    Aes128(aes::Aes128),
    Aes192(aes::Aes192),
    Aes256(aes::Aes256),
    Des2(des::TdesEde2),
    Des3(des::TdesEde3),
}

macro_rules! each {
    ($on:expr, $c:ident => $e:expr) => {
        match $on {
            Block::Aes128($c) => $e,
            Block::Aes192($c) => $e,
            Block::Aes256($c) => $e,
            Block::Des2($c) => $e,
            Block::Des3($c) => $e,
        }
    };
}

fn blocks<C: ::cipher::common::BlockSizeUser>(data: &mut [u8]) -> &mut [::cipher::Block<C>] {
    ::cipher::Block::<C>::slice_as_chunks_mut(data).0
}

fn encrypt_all<C: BlockCipherEncrypt>(c: &C, data: &mut [u8]) {
    c.encrypt_blocks(blocks::<C>(data));
}

fn decrypt_all<C: BlockCipherDecrypt>(c: &C, data: &mut [u8]) {
    c.decrypt_blocks(blocks::<C>(data));
}

impl Block {
    pub fn aes(key: &[u8]) -> Option<Block> {
        Some(match key.len() {
            16 => Block::Aes128(aes::Aes128::new_from_slice(key).ok()?),
            24 => Block::Aes192(aes::Aes192::new_from_slice(key).ok()?),
            32 => Block::Aes256(aes::Aes256::new_from_slice(key).ok()?),
            _ => return None,
        })
    }

    fn des(key: &[u8]) -> Option<Block> {
        Some(match key.len() {
            16 => Block::Des2(des::TdesEde2::new_from_slice(key).ok()?),
            24 => Block::Des3(des::TdesEde3::new_from_slice(key).ok()?),
            _ => return None,
        })
    }

    fn size(&self) -> usize {
        if matches!(self, Block::Des2(_) | Block::Des3(_)) { 8 } else { 16 }
    }

    /// Encrypts whole blocks, each by itself.
    pub fn encrypt(&self, data: &mut [u8]) {
        each!(self, c => encrypt_all(c, data));
    }

    fn decrypt(&self, data: &mut [u8]) {
        each!(self, c => decrypt_all(c, data));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Ecb,
    Cbc,
    Ctr,
    /// RC4, which has no blocks.
    Stream,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Kind {
    name: &'static str,
    mode: Mode,
    key: usize,
    des: bool,
}

const KINDS: [Kind; 13] = {
    const fn aes(name: &'static str, mode: Mode, key: usize) -> Kind {
        Kind { name, mode, key, des: false }
    }
    [
        aes("aes-128-ecb", Mode::Ecb, 16),
        aes("aes-192-ecb", Mode::Ecb, 24),
        aes("aes-256-ecb", Mode::Ecb, 32),
        aes("aes-128-cbc", Mode::Cbc, 16),
        aes("aes-192-cbc", Mode::Cbc, 24),
        aes("aes-256-cbc", Mode::Cbc, 32),
        aes("aes-128-ctr", Mode::Ctr, 16),
        aes("aes-192-ctr", Mode::Ctr, 24),
        aes("aes-256-ctr", Mode::Ctr, 32),
        Kind { name: "des-ede-cbc", mode: Mode::Cbc, key: 16, des: true },
        Kind { name: "des-ede3-cbc", mode: Mode::Cbc, key: 24, des: true },
        Kind { name: "des-ede3-ecb", mode: Mode::Ecb, key: 24, des: true },
        Kind { name: "rc4", mode: Mode::Stream, key: 16, des: false },
    ]
};
const FIRST: i64 = 0x200;

impl Kind {
    fn from_handle(handle: i64) -> Option<Kind> {
        KINDS.get(usize::try_from(handle - FIRST).ok()?).copied()
    }

    fn block(&self) -> usize {
        match self.mode {
            Mode::Ctr | Mode::Stream => 1,
            _ if self.des => 8,
            _ => 16,
        }
    }

    fn iv(&self) -> usize {
        match self.mode {
            Mode::Ecb | Mode::Stream => 0,
            _ if self.des => 8,
            _ => 16,
        }
    }
}

struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    fn new(key: &[u8]) -> Rc4 {
        let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j.into());
        }
        Rc4 { s, i: 0, j: 0 }
    }

    fn apply(&mut self, data: &mut [u8]) {
        for b in data {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[usize::from(self.i)]);
            self.s.swap(self.i.into(), self.j.into());
            let k = self.s[usize::from(self.i)].wrapping_add(self.s[usize::from(self.j)]);
            *b ^= self.s[usize::from(k)];
        }
    }
}

#[derive(Default)]
struct Ctx {
    kind: Option<Kind>,
    key_len: usize,
    block: Option<Block>,
    rc4: Option<Rc4>,
    iv: Vec<u8>,
    encrypt: bool,
    no_padding: bool,
    /// Input that does not fill a block yet. When decrypting with padding, also the last whole block.
    rest: Vec<u8>,
    /// The key stream of the current block, and how much of it was used.
    stream: Vec<u8>,
    used: usize,
}

type CtxPeer = Peer<Mutex<Ctx>>;

impl Ctx {
    fn is_block(&self) -> bool {
        self.kind.is_some_and(|k| k.block() > 1)
    }

    /// Runs whole blocks through the mode.
    fn run(&mut self, data: &mut [u8]) {
        let (Some(kind), Some(block)) = (self.kind, &self.block) else { return };
        let n = block.size();
        match (kind.mode, self.encrypt) {
            (Mode::Ecb, true) => block.encrypt(data),
            (Mode::Ecb, false) => block.decrypt(data),
            (_, true) => {
                for b in data.chunks_exact_mut(n) {
                    b.iter_mut().zip(&self.iv).for_each(|(b, v)| *b ^= v);
                    block.encrypt(b);
                    self.iv.copy_from_slice(b);
                }
            }
            (_, false) => {
                let before = data.to_vec();
                block.decrypt(data);
                for (b, i) in data.chunks_exact_mut(n).zip(0..) {
                    let last = if i == 0 { &self.iv[..] } else { &before[(i - 1) * n..i * n] };
                    b.iter_mut().zip(last).for_each(|(b, v)| *b ^= v);
                }
                if let Some(last) = before.len().checked_sub(n) {
                    self.iv.copy_from_slice(&before[last..]);
                }
            }
        }
    }

    fn update(&mut self, input: &[u8]) -> Vec<u8> {
        let mut data = input.to_vec();
        if let Some(r) = &mut self.rc4 {
            r.apply(&mut data);
            return data;
        }
        if !self.is_block() {
            self.count(&mut data);
            return data;
        }
        let n = self.block.as_ref().map_or(16, Block::size);
        self.rest.extend_from_slice(input);
        // The last block can be padding, which only the end tells.
        let hold =
            !self.encrypt && !self.no_padding && !self.rest.is_empty() && self.rest.len().is_multiple_of(n);
        let ready = self.rest.len() / n * n - if hold { n } else { 0 };
        let mut out: Vec<u8> = self.rest.drain(..ready).collect();
        self.run(&mut out);
        out
    }

    /// Counter mode.
    fn count(&mut self, data: &mut [u8]) {
        let Some(block) = &self.block else { return };
        let mut at = 0;
        while at < data.len() {
            if self.used == self.stream.len() {
                // Many blocks at once are faster than one after the other.
                let blocks = (data.len() - at).div_ceil(16).min(64);
                self.stream.clear();
                for _ in 0..blocks {
                    self.stream.extend_from_slice(&self.iv);
                    for b in self.iv.iter_mut().rev() {
                        *b = b.wrapping_add(1);
                        if *b != 0 {
                            break;
                        }
                    }
                }
                block.encrypt(&mut self.stream);
                self.used = 0;
            }
            let n = (data.len() - at).min(self.stream.len() - self.used);
            data[at..at + n].iter_mut().zip(&self.stream[self.used..]).for_each(|(d, k)| *d ^= k);
            self.used += n;
            at += n;
        }
    }

    fn finish(&mut self) -> Result<Vec<u8>, &'static str> {
        if !self.is_block() {
            return Ok(Vec::new());
        }
        let n = self.block.as_ref().map_or(16, Block::size);
        let mut last = std::mem::take(&mut self.rest);
        if self.encrypt {
            if self.no_padding {
                return if last.is_empty() { Ok(last) } else { Err("DATA_NOT_MULTIPLE_OF_BLOCK_LENGTH") };
            }
            let pad = n - last.len();
            last.resize(n, pad as u8);
            self.run(&mut last);
            return Ok(last);
        }
        if self.no_padding {
            return if last.is_empty() { Ok(last) } else { Err("DATA_NOT_MULTIPLE_OF_BLOCK_LENGTH") };
        }
        if last.len() != n {
            return Err("WRONG_FINAL_BLOCK_LENGTH");
        }
        self.run(&mut last);
        let pad = usize::from(last[n - 1]);
        if pad == 0 || pad > n || last[n - pad..].iter().any(|b| usize::from(*b) != pad) {
            return Err("BAD_DECRYPT");
        }
        last.truncate(n - pad);
        Ok(last)
    }

    fn init(
        &mut self,
        env: &Env,
        kind: Option<Kind>,
        key: Option<&[u8]>,
        iv: Option<&[u8]>,
        encrypt: bool,
    ) -> Result<(), Thrown> {
        if let Some(k) = kind {
            let no_padding = self.no_padding;
            *self = Ctx { kind: Some(k), key_len: k.key, no_padding, ..Ctx::default() };
        }
        self.encrypt = encrypt;
        let Some(kind) = self.kind else { return Err(env.throw_null("cipher type is not set")) };
        if let Some(key) = key {
            if key.len() < self.key_len || key.is_empty() {
                return Err(env.throw("java/security/InvalidKeyException", "Wrong key length"));
            }
            if kind.mode == Mode::Stream {
                self.rc4 = Some(Rc4::new(&key[..self.key_len]));
            } else {
                let key = &key[..self.key_len];
                self.block = if kind.des { Block::des(key) } else { Block::aes(key) };
                if self.block.is_none() {
                    return Err(env.throw("java/security/InvalidKeyException", "Wrong key length"));
                }
            }
        }
        if let Some(iv) = iv {
            if iv.len() != kind.iv() {
                return Err(env.throw("java/security/InvalidAlgorithmParameterException", "Wrong IV length"));
            }
            self.iv = iv.to_vec();
        } else if self.iv.is_empty() {
            self.iv = vec![0; kind.iv()];
        }
        self.rest.clear();
        self.stream.clear();
        self.used = 0;
        Ok(())
    }
}

pub(super) fn register(reg: &mut Registry) {
    native(reg)
        .method("EVP_get_cipherbyname", "(Ljava/lang/String;)J", |_: &Env, name: String| {
            let name = name.to_ascii_lowercase();
            KINDS.iter().position(|k| k.name == name).map_or(0, |i| FIRST + i as i64)
        })
        .method("EVP_CIPHER_CTX_new", "()J", |env: &Env| Peer::new(env, Mutex::new(Ctx::default())))
        .method("EVP_CIPHER_CTX_free", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("EVP_CIPHER_iv_length", "(J)I", |_: &Env, kind: i64| {
            Kind::from_handle(kind).map_or(0, |k| k.iv() as i32)
        })
        .method("EVP_CIPHER_CTX_block_size", sig!(CIPHER_CTX => "I"), |env: &Env, ctx: Ref| {
            let ctx: CtxPeer = super::peer(env, ctx)?;
            Ok::<_, Thrown>(lock(&ctx).kind.map_or(0, |k| k.block() as i32))
        })
        .method("get_EVP_CIPHER_CTX_buf_len", sig!(CIPHER_CTX => "I"), |env: &Env, ctx: Ref| {
            let ctx: CtxPeer = super::peer(env, ctx)?;
            let c = lock(&ctx);
            let n = c.block.as_ref().map_or(16, Block::size);
            // Java computes the room for the output from it, and there a held block does not count.
            Ok::<_, Thrown>(if c.is_block() { (c.rest.len() % n) as i32 } else { 0 })
        })
        .method("get_EVP_CIPHER_CTX_final_used", sig!(CIPHER_CTX => "Z"), |env: &Env, ctx: Ref| {
            let ctx: CtxPeer = super::peer(env, ctx)?;
            let c = lock(&ctx);
            let n = c.block.as_ref().map_or(16, Block::size);
            Ok::<_, Thrown>(c.is_block() && c.rest.len() == n)
        })
        .method("EVP_CIPHER_CTX_set_padding", sig!(CIPHER_CTX "Z" => "V"), |env: &Env, ctx: Ref, on: bool| {
            let ctx: CtxPeer = super::peer(env, ctx)?;
            lock(&ctx).no_padding = !on;
            Ok::<_, Thrown>(())
        })
        .method(
            "EVP_CIPHER_CTX_set_key_length",
            sig!(CIPHER_CTX "I" => "V"),
            |env: &Env, ctx: Ref, n: i32| {
                let ctx: CtxPeer = super::peer(env, ctx)?;
                lock(&ctx).key_len = n.max(0) as usize;
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "EVP_CipherInit_ex",
            sig!(CIPHER_CTX "J[B[BZ" => "V"),
            |env: &Env, ctx: Ref, kind: i64, key: Ref, iv: Ref, encrypt: bool| {
                let ctx: CtxPeer = super::peer(env, ctx)?;
                let key = key.non_null().map(|k| super::all(env, k)).transpose()?;
                let iv = iv.non_null().map(|k| super::all(env, k)).transpose()?;
                lock(&ctx).init(env, Kind::from_handle(kind), key.as_deref(), iv.as_deref(), encrypt)
            },
        )
        .method(
            "EVP_CipherUpdate",
            sig!(CIPHER_CTX "[BI[BII" => "I"),
            |env: &Env, ctx: Ref, out: Ref, out_at: i32, input: Ref, at: i32, n: i32| {
                let ctx: CtxPeer = super::peer(env, ctx)?;
                let input = super::range(env, input, at, n)?;
                let made = lock(&ctx).update(&input);
                env.array_range::<i8>(out, out_at, made.len() as i32)?.write(0, bytemuck::cast_slice(&made));
                Ok::<_, Thrown>(made.len() as i32)
            },
        )
        .method(
            "EVP_CipherFinal_ex",
            sig!(CIPHER_CTX "[BI" => "I"),
            |env: &Env, ctx: Ref, out: Ref, at: i32| {
                let ctx: CtxPeer = super::peer(env, ctx)?;
                let done = lock(&ctx).finish();
                let made = done.map_err(|text| {
                    let class = if text == "BAD_DECRYPT" {
                        "javax/crypto/BadPaddingException"
                    } else {
                        "javax/crypto/IllegalBlockSizeException"
                    };
                    env.throw(class, &format!("error:1e000065:Cipher functions:OPENSSL_internal:{text}"))
                })?;
                env.array_range::<i8>(out, at, made.len() as i32)?.write(0, bytemuck::cast_slice(&made));
                Ok::<_, Thrown>(made.len() as i32)
            },
        )
        .method("chacha20_encrypt_decrypt", "([BI[BII[B[BI)V", chacha20);
    aeads(reg);
}

fn chacha20(
    env: &Env,
    input: Ref,
    at: i32,
    out: Ref,
    out_at: i32,
    n: i32,
    key: Ref,
    nonce: Ref,
    counter: i32,
) -> Result<(), Thrown> {
    use ::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
    let mut data = super::range(env, input, at, n)?;
    let (key, nonce) = (super::all(env, key)?, super::all(env, nonce)?);
    let mut c = chacha20::ChaCha20::new_from_slices(&key, &nonce)
        .map_err(|_| throw_runtime(env, "wrong length of a ChaCha20 key or nonce"))?;
    c.seek(u64::from(counter as u32) * 64);
    c.apply_keystream(&mut data);
    env.array_range::<i8>(out, out_at, n)?.write(0, bytemuck::cast_slice(&data));
    Ok(())
}

/// Ciphers with authentication.
#[derive(Clone, Copy)]
enum Sealed {
    Gcm128,
    Gcm256,
    GcmSiv128,
    GcmSiv256,
    ChaCha,
}

const SEALED: [(&str, Sealed); 5] = [
    ("EVP_aead_aes_128_gcm", Sealed::Gcm128),
    ("EVP_aead_aes_256_gcm", Sealed::Gcm256),
    ("EVP_aead_aes_128_gcm_siv", Sealed::GcmSiv128),
    ("EVP_aead_aes_256_gcm_siv", Sealed::GcmSiv256),
    ("EVP_aead_chacha20_poly1305", Sealed::ChaCha),
];
const FIRST_SEALED: i64 = 0x300;
const TAG: usize = 16;

fn crypt<C: Aead + KeyInit>(key: &[u8], nonce: &[u8], msg: &[u8], aad: &[u8], seal: bool) -> Option<Vec<u8>> {
    let c = C::new_from_slice(key).ok()?;
    let nonce = aead::Nonce::<C>::try_from(nonce).ok()?;
    let payload = Payload { msg, aad };
    if seal { c.encrypt(&nonce, payload) } else { c.decrypt(&nonce, payload) }.ok()
}

/// Only this mode has tags of several lengths.
macro_rules! gcm {
    ($aes:ty, $tag:expr, $($given:expr),*) => {
        match $tag {
            12 => crypt::<AesGcm<$aes, U12, U12>>($($given),*),
            13 => crypt::<AesGcm<$aes, U12, U13>>($($given),*),
            14 => crypt::<AesGcm<$aes, U12, U14>>($($given),*),
            15 => crypt::<AesGcm<$aes, U12, U15>>($($given),*),
            _ => crypt::<AesGcm<$aes, U12, U16>>($($given),*),
        }
    };
}

impl Sealed {
    /// `tag` is the length of the proof behind the sealed bytes.
    fn run(
        self,
        key: &[u8],
        tag: i32,
        nonce: &[u8],
        msg: &[u8],
        aad: &[u8],
        seal: bool,
    ) -> Option<Vec<u8>> {
        match self {
            Sealed::Gcm128 => gcm!(aes::Aes128, tag, key, nonce, msg, aad, seal),
            Sealed::Gcm256 => gcm!(aes::Aes256, tag, key, nonce, msg, aad, seal),
            Sealed::GcmSiv128 => crypt::<aes_gcm_siv::Aes128GcmSiv>(key, nonce, msg, aad, seal),
            Sealed::GcmSiv256 => crypt::<aes_gcm_siv::Aes256GcmSiv>(key, nonce, msg, aad, seal),
            Sealed::ChaCha => crypt::<chacha20poly1305::ChaCha20Poly1305>(key, nonce, msg, aad, seal),
        }
    }
}

fn sealed(env: &Env, handle: i64) -> Result<Sealed, Thrown> {
    let found = usize::try_from(handle - FIRST_SEALED).ok().and_then(|i| SEALED.get(i));
    found.map(|s| s.1).ok_or_else(|| env.throw_null("evpAead == null"))
}

/// The bytes of a direct or array buffer between its position and its limit.
fn buffer(env: &Env, b: Ref) -> Result<(Vec<u8>, i32), Thrown> {
    let (at, limit): (i32, i32) = (env.field(b, "position")?, env.field(b, "limit")?);
    let array: Ref = env.field(b, "hb")?;
    if array.is_null() {
        let address: i64 = env.field(b, "address")?;
        return Ok((super::direct(address + i64::from(at), limit - at).to_vec(), limit - at));
    }
    let offset: i32 = env.field(b, "offset")?;
    Ok((super::range(env, array, offset + at, limit - at)?, limit - at))
}

fn put(env: &Env, b: Ref, data: &[u8]) -> Result<(), Thrown> {
    let at: i32 = env.field(b, "position")?;
    let array: Ref = env.field(b, "hb")?;
    if array.is_null() {
        let address: i64 = env.field(b, "address")?;
        // SAFETY: the caller compared the length with what remains in the buffer.
        unsafe { super::super::nio::bytes(address + i64::from(at), data.len()) }.copy_from_slice(data);
        return Ok(());
    }
    let offset: i32 = env.field(b, "offset")?;
    env.array_range::<i8>(array, offset + at, data.len() as i32)?.write(0, bytemuck::cast_slice(data));
    Ok(())
}

fn finish_aead(env: &Env, done: Option<Vec<u8>>, room: i32, seal: bool) -> Result<Vec<u8>, Thrown> {
    match done {
        Some(d) if d.len() > room.max(0) as usize => Err(env
            .throw("com/android/org/conscrypt/ShortBufferWithoutStackTraceException", "output is too small")),
        Some(d) => Ok(d),
        None if seal => Err(throw_runtime(env, "EVP_AEAD_CTX_seal")),
        None => Err(env.throw(
            "javax/crypto/AEADBadTagException",
            "error:1e000065:Cipher functions:OPENSSL_internal:BAD_DECRYPT",
        )),
    }
}

fn aeads(reg: &mut Registry) {
    let mut c = native(reg);
    for (i, (name, _)) in SEALED.iter().enumerate() {
        c.method(name, "()J", move |_: &Env| FIRST_SEALED + i as i64);
    }
    c.method("EVP_AEAD_nonce_length", "(J)I", |_: &Env, _: i64| 12).method(
        "EVP_AEAD_max_overhead",
        "(J)I",
        |_: &Env, _: i64| TAG as i32,
    );
    for (name, seal) in [("EVP_AEAD_CTX_seal", true), ("EVP_AEAD_CTX_open", false)] {
        c.method(
            name,
            "(J[BI[BI[B[BII[B)I",
            move |env: &Env,
                  kind: i64,
                  key: Ref,
                  tag: i32,
                  out: Ref,
                  out_at: i32,
                  nonce: Ref,
                  input: Ref,
                  at: i32,
                  n: i32,
                  aad: Ref| {
                let kind = sealed(env, kind)?;
                let (key, nonce) = (super::all(env, key)?, super::all(env, nonce)?);
                let input = super::range(env, input, at, n)?;
                let aad = aad.non_null().map_or(Ok(Vec::new()), |a| super::all(env, a))?;
                let done = env.blocking(|| kind.run(&key, tag, &nonce, &input, &aad, seal));
                let done = finish_aead(env, done, env.array_len(out) as i32 - out_at, seal)?;
                env.array_range::<i8>(out, out_at, done.len() as i32)?.write(0, bytemuck::cast_slice(&done));
                Ok::<_, Thrown>(done.len() as i32)
            },
        );
    }
    let buffers = "(J[BILjava/nio/ByteBuffer;[BLjava/nio/ByteBuffer;[B)I";
    for (name, seal) in [("EVP_AEAD_CTX_seal_buf", true), ("EVP_AEAD_CTX_open_buf", false)] {
        c.method(
            name,
            buffers,
            move |env: &Env, kind: i64, key: Ref, tag: i32, out: Ref, nonce: Ref, input: Ref, aad: Ref| {
                let kind = sealed(env, kind)?;
                let (key, nonce) = (super::all(env, key)?, super::all(env, nonce)?);
                let input = buffer(env, input)?.0;
                let aad = aad.non_null().map_or(Ok(Vec::new()), |a| super::all(env, a))?;
                let done = kind.run(&key, tag, &nonce, &input, &aad, seal);
                let room = env.field::<i32>(out, "limit")? - env.field::<i32>(out, "position")?;
                let done = finish_aead(env, done, room, seal)?;
                put(env, out, &done)?;
                Ok::<_, Thrown>(done.len() as i32)
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(name: &str, key: &[u8], iv: &[u8], encrypt: bool) -> Ctx {
        let kind = KINDS.iter().find(|k| k.name == name).copied().unwrap();
        let block = if kind.des { Block::des(key) } else { Block::aes(key) };
        Ctx { kind: Some(kind), key_len: kind.key, block, iv: iv.to_vec(), encrypt, ..Ctx::default() }
    }

    #[test]
    fn pieces_give_the_same_as_the_whole() {
        let text: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        for (name, key, iv) in [
            ("aes-128-cbc", 16, 16),
            ("aes-256-ctr", 32, 16),
            ("aes-192-ecb", 24, 0),
            ("des-ede3-cbc", 24, 8),
            ("des-ede-cbc", 16, 8),
        ] {
            let (key, iv) = (vec![0x42; key], vec![9; iv]);
            let run = |encrypt, data: &[u8], step: usize| {
                let mut c = context(name, &key, &iv, encrypt);
                let mut out: Vec<u8> = data.chunks(step).flat_map(|p| c.update(p)).collect();
                out.extend(c.finish().unwrap());
                out
            };
            let sealed = run(true, &text, 1000);
            assert_eq!(run(true, &text, 7), sealed, "{name}");
            for step in [1, 16, 17, 2000] {
                assert_eq!(run(false, &sealed, step), text, "{name} {step}");
            }
        }
        let mut c = context("aes-128-cbc", &[1; 16], &[0; 16], false);
        c.update(&[5; 32]);
        assert_eq!(c.finish(), Err("BAD_DECRYPT"));
    }

    #[test]
    fn known_streams() {
        let mut data = *b"Plaintext";
        Rc4::new(b"Key").apply(&mut data);
        assert_eq!(data, [0xbb, 0xf3, 0x16, 0xe8, 0xd9, 0x40, 0xaf, 0x0a, 0xd3]);
    }
}
