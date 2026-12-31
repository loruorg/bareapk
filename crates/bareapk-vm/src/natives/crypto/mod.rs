//! The native half of the security provider: digests, ciphers, keys, certificates and TLS.
//!
//! Java code holds native objects in two ways. Some methods take the number of a [`Peer`], others take an object of
//! `NativeRef`, which has the number in its field `address` and frees it.

/// Makes a method descriptor from short names of the classes that many methods take.
macro_rules! sig {
    (@ [$($d:literal)*] => $r:literal) => { concat!("(", $($d,)* ")", $r) };
    (@ [$($d:literal)*] MD_CTX $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$EVP_MD_CTX;"] $($t)*)
    };
    (@ [$($d:literal)*] CIPHER_CTX $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$EVP_CIPHER_CTX;"] $($t)*)
    };
    (@ [$($d:literal)*] HMAC_CTX $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$HMAC_CTX;"] $($t)*)
    };
    (@ [$($d:literal)*] CMAC_CTX $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$CMAC_CTX;"] $($t)*)
    };
    (@ [$($d:literal)*] KEY_CTX $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$EVP_PKEY_CTX;"] $($t)*)
    };
    (@ [$($d:literal)*] KEY $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$EVP_PKEY;"] $($t)*)
    };
    (@ [$($d:literal)*] GROUP $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$EC_GROUP;"] $($t)*)
    };
    (@ [$($d:literal)*] POINT $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeRef$EC_POINT;"] $($t)*)
    };
    (@ [$($d:literal)*] CERT $($t:tt)*) => {
        sig!(@ [$($d)* "JLcom/android/org/conscrypt/OpenSSLX509Certificate;"] $($t)*)
    };
    (@ [$($d:literal)*] SSL $($t:tt)*) => {
        sig!(@ [$($d)* "JLcom/android/org/conscrypt/NativeSsl;"] $($t)*)
    };
    (@ [$($d:literal)*] SSL_CTX $($t:tt)*) => {
        sig!(@ [$($d)* "JLcom/android/org/conscrypt/AbstractSessionContext;"] $($t)*)
    };
    (@ [$($d:literal)*] CALLBACKS $($t:tt)*) => {
        sig!(@ [$($d)* "Lcom/android/org/conscrypt/NativeCrypto$SSLHandshakeCallbacks;"] $($t)*)
    };
    (@ [$($d:literal)*] CRL $($t:tt)*) => {
        sig!(@ [$($d)* "JLcom/android/org/conscrypt/OpenSSLX509CRL;"] $($t)*)
    };
    (@ [$($d:literal)*] $l:literal $($t:tt)*) => { sig!(@ [$($d)* $l] $($t)*) };
    ($($t:tt)*) => { sig!(@ [] $($t)*) };
}

mod asn1;
mod bio;
mod cipher;
mod crl;
mod der;
mod ec;
mod hash;
mod keys;
mod names;
mod pad;
mod pkcs7;
mod sign;
// Many facts are only of interest to a connection.
#[cfg_attr(not(feature = "tls"), allow(dead_code))]
mod tls;
mod x509;

use std::convert::Infallible;

use bareapk_os::Os;

use crate::object::Ref;
use crate::registry::ClassNatives;
use crate::{Env, Peer, Registry, Thrown};

const RUNTIME: &str = "java/lang/RuntimeException";

fn native(reg: &mut Registry) -> ClassNatives<'_> {
    reg.class("com/android/org/conscrypt/NativeCrypto")
}

/// The value that a `NativeRef` names.
fn peer<T: Send + Sync + 'static>(env: &Env, object: Ref) -> Result<Peer<T>, Thrown> {
    if object.is_null() {
        return Err(env.throw_null("native object is null"));
    }
    named(env, env.field(object, "address")?)
}

/// The value with this number.
fn named<T: Send + Sync + 'static>(env: &Env, raw: i64) -> Result<Peer<T>, Thrown> {
    if raw == 0 {
        return Err(env.throw_null("native object is null"));
    }
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("native object was freed or has another type"))
}

fn throw_runtime(env: &Env, text: &str) -> Thrown {
    env.throw(RUNTIME, text)
}

fn range(env: &Env, array: Ref, at: i32, n: i32) -> Result<Vec<u8>, Thrown> {
    let mut out = vec![0; n.max(0) as usize];
    env.array_range::<i8>(array, at, n)?.read(0, bytemuck::cast_slice_mut(&mut out));
    Ok(out)
}

/// A whole byte array.
fn all(env: &Env, array: Ref) -> Result<Vec<u8>, Thrown> {
    range(env, array, 0, env.elements::<i8>(array)?.len() as i32)
}

fn optional(env: &Env, array: Ref) -> Result<Option<Vec<u8>>, Thrown> {
    array.non_null().map(|a| all(env, a)).transpose()
}

fn array(env: &Env, bytes: &[u8]) -> Result<Ref, Thrown> {
    env.new_array_from::<i8>(bytemuck::cast_slice(bytes))
}

/// Writes to a byte array from an index on.
fn store(env: &Env, array: Ref, at: i32, bytes: &[u8]) -> Result<i32, Thrown> {
    env.array_range::<i8>(array, at, bytes.len() as i32)?.write(0, bytemuck::cast_slice(bytes));
    Ok(bytes.len() as i32)
}

/// An array of byte arrays.
fn arrays<B: AsRef<[u8]>>(env: &Env, parts: &[B]) -> Result<Ref, Thrown> {
    let made = env.ref_vec();
    for p in parts {
        made.push(array(env, p.as_ref())?);
    }
    made.to_array(env.find_class("[B")?)
}

/// Bytes of a direct buffer, whose address and length come from Java code.
fn direct<'a>(at: i64, n: i32) -> &'a mut [u8] {
    // SAFETY: the Java class keeps the buffer while the call runs, and it checked the range.
    unsafe { super::nio::bytes(at, n.max(0) as usize) }
}

/// The random numbers of the system, for libraries that want a generator.
struct Random<'a>(&'a Os);

impl<'a> Random<'a> {
    fn new(env: &'a Env) -> Random<'a> {
        Random(env.vm().os())
    }
}

impl rand_core::TryRng for Random<'_> {
    type Error = Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut b = [0; 4];
        self.0.getrandom(&mut b);
        Ok(u32::from_le_bytes(b))
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut b = [0; 8];
        self.0.getrandom(&mut b);
        Ok(u64::from_le_bytes(b))
    }
    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), Infallible> {
        self.0.getrandom(out);
        Ok(())
    }
}

impl rand_core::TryCryptoRng for Random<'_> {}

pub(super) fn register(reg: &mut Registry) {
    native(reg)
        .method("clinit", "()V", |_: &Env| {})
        .method("usesBoringSsl_FIPS_mode", "()Z", |_: &Env| false)
        .method("EVP_has_aes_hardware", "()I", |_: &Env| 1)
        .method("getDirectBufferAddress", "(Ljava/nio/Buffer;)J", |env: &Env, b: Ref| {
            env.field::<i64>(b, "address")
        })
        .method("RAND_bytes", "([B)V", |env: &Env, out: Ref| {
            let mut bytes = vec![0; env.elements::<i8>(out)?.len()];
            env.vm().os().getrandom(&mut bytes);
            store(env, out, 0, &bytes).map(|_| ())
        });
    hash::register(reg);
    cipher::register(reg);
    keys::register(reg);
    ec::register(reg);
    sign::register(reg);
    bio::register(reg);
    asn1::register(reg);
    x509::register(reg);
    crl::register(reg);
    pkcs7::register(reg);
    tls::register(reg);
}
