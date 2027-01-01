//! `IKeystoreOperation`: one use of a key, from its start to its end.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown, Value as Raw};
use parking_lot::Mutex;

use super::keys::{self, AES, CURVE_25519, EC, Entry, HMAC, RSA, TRIPLE_DES};
use super::parameters::{Parameter, Parameters, tag};
use super::{bytes, code, new_bytes, refuse};
use crate::callback::far_callback;
use crate::services::lock::{lock, since_start};

/// Numbers of `KeyPurpose`.
const ENCRYPT: i32 = 0;
const DECRYPT: i32 = 1;
pub(super) const SIGN: i32 = 2;
const VERIFY: i32 = 3;
const AGREE: i32 = 6;

/// Numbers of `BlockMode`.
const ECB: i32 = 1;
const CBC: i32 = 2;
const CTR: i32 = 3;
const GCM: i32 = 32;

/// Numbers of `PaddingMode`.
const NO_PADDING: i32 = 1;
const OAEP: i32 = 2;
const PSS: i32 = 3;
const PKCS1_ENCRYPT: i32 = 4;
const PKCS1_SIGN: i32 = 5;
const PKCS7: i32 = 64;

/// Names of the values of `Digest`, as signatures and as digests have them.
const DIGESTS: [(&str, &str); 7] = [
    ("NONE", "NONE"),
    ("MD5", "MD5"),
    ("SHA1", "SHA-1"),
    ("SHA224", "SHA-224"),
    ("SHA256", "SHA-256"),
    ("SHA384", "SHA-384"),
    ("SHA512", "SHA-512"),
];

/// What does the work, an object of Java.
enum Work {
    Cipher(Global),
    Signature(Global),
    /// A `Mac`, and how many bytes of its result count.
    Mac(Global, usize),
    /// A `KeyAgreement` and the name of the key factory for the other side.
    Agreement(Global, &'static str),
}

/// An operation that has begun.
pub(super) struct Started {
    work: Work,
    /// The nonce that the keystore has chosen.
    pub nonce: Option<Vec<u8>>,
}

/// The parameter that the caller has chosen, which must be one that the key allows. Without a choice, it is the only one of
/// the key.
fn allowed(env: &Env, entry: &Entry, wanted: &[Parameter], tag: i32, refusal: i32) -> Result<i32, Thrown> {
    let mut own = entry.parameters.ints(tag);
    match wanted.int(tag) {
        Some(choice) if own.any(|p| p == choice) => Ok(choice),
        Some(choice) => {
            Err(refuse(env, refusal, &format!("the key does not allow {choice} for tag {tag:#x}")))
        }
        None => match (own.next(), own.next()) {
            (Some(only), None) => Ok(only),
            _ => Err(refuse(env, refusal, &format!("the operation must choose a value for tag {tag:#x}"))),
        },
    }
}

fn digest(env: &Env, entry: &Entry, wanted: &[Parameter]) -> Result<(&'static str, &'static str), Thrown> {
    let number = allowed(env, entry, wanted, tag::DIGEST, code::INCOMPATIBLE_DIGEST)?;
    let known = usize::try_from(number).ok().and_then(|n| DIGESTS.get(n).copied());
    known.ok_or_else(|| refuse(env, code::INCOMPATIBLE_DIGEST, "no such digest"))
}

/// What a person has to allow before a key works. None when nothing is to do, else the number of the question for them. Some keys
/// work for a while after the PIN, and have no question of their own.
pub(super) fn question(env: &Env, entry: &Entry) -> Result<Option<i64>, Thrown> {
    if !entry.parameters.has(tag::USER_SECURE_ID) {
        return Ok(None);
    }
    let Some(seconds) = entry.parameters.int(tag::AUTH_TIMEOUT) else {
        let mut number = [0; 8];
        env.vm().os().getrandom(&mut number);
        // 0 stands for no question.
        return Ok(Some(i64::from_le_bytes(number) | 1));
    };
    if lock(env).was_here(seconds, since_start(env)) { Ok(None) } else { Err(not_allowed(env)) }
}

fn not_allowed(env: &Env) -> Thrown {
    refuse(env, code::KEY_USER_NOT_AUTHENTICATED, "the key waits for the PIN of the device")
}

pub(super) fn begin(env: &Env, entry: &Entry, wanted: &[Parameter]) -> Result<Started, Thrown> {
    let purpose = wanted.int(tag::PURPOSE).unwrap_or(-1);
    if !entry.parameters.ints(tag::PURPOSE).any(|p| p == purpose) {
        return Err(refuse(
            env,
            code::INCOMPATIBLE_PURPOSE,
            &format!("the key is not for purpose {purpose}"),
        ));
    }
    keys::check_dates(env, entry, matches!(purpose, ENCRYPT | SIGN))?;
    let secret = entry.secret.as_deref();
    let secret = secret.ok_or_else(|| refuse(env, code::KEY_NOT_FOUND, "the entry has no key"))?;
    match (entry.parameters.int(tag::ALGORITHM).unwrap_or(0), purpose) {
        (AES | TRIPLE_DES, ENCRYPT | DECRYPT) => begin_cipher(env, entry, secret, wanted, purpose == ENCRYPT),
        (HMAC, SIGN | VERIFY) => begin_mac(env, entry, secret, wanted),
        (RSA, DECRYPT) => begin_rsa(env, entry, secret, wanted),
        (RSA | EC, SIGN) => begin_signature(env, entry, secret, wanted),
        (EC, AGREE) => {
            let is_x = entry.parameters.int(tag::EC_CURVE) == Some(CURVE_25519);
            let (name, factory) = if is_x { ("XDH", "XDH") } else { ("ECDH", "EC") };
            let agreement = keys::instance(env, "javax/crypto/KeyAgreement", name)?;
            let key = keys::private_key(env, &entry.parameters, secret)?;
            env.call::<()>(agreement, "init", "(Ljava/security/Key;)V", (key,))?;
            Ok(Started { work: Work::Agreement(env.global(agreement), factory), nonce: None })
        }
        // Whoever has the public half does not need the keystore for it.
        _ => Err(refuse(env, code::UNSUPPORTED_PURPOSE, &format!("the key cannot do purpose {purpose}"))),
    }
}

fn secret_key(env: &Env, secret: &[u8], name: &str) -> Result<Ref, Thrown> {
    let (secret, name) = (new_bytes(env, Some(secret))?, env.new_string(name)?);
    env.new_object("javax/crypto/spec/SecretKeySpec", "([BLjava/lang/String;)V", (secret, name))
}

fn begin_cipher(
    env: &Env,
    entry: &Entry,
    secret: &[u8],
    wanted: &[Parameter],
    encrypts: bool,
) -> Result<Started, Thrown> {
    let is_aes = entry.parameters.int(tag::ALGORITHM) == Some(AES);
    let mode = allowed(env, entry, wanted, tag::BLOCK_MODE, code::INCOMPATIBLE_BLOCK_MODE)?;
    let padding = allowed(env, entry, wanted, tag::PADDING, code::INCOMPATIBLE_PADDING_MODE)?;
    let (mode_name, nonce_len) = match mode {
        ECB => ("ECB", 0),
        CBC => ("CBC", if is_aes { 16 } else { 8 }),
        CTR if is_aes => ("CTR", 16),
        GCM if is_aes => ("GCM", 12),
        _ => return Err(refuse(env, code::UNSUPPORTED_BLOCK_MODE, &format!("no block mode {mode}"))),
    };
    let padding = match (padding, mode) {
        (NO_PADDING, _) => "NoPadding",
        (PKCS7, ECB | CBC) => "PKCS5Padding",
        _ => return Err(refuse(env, code::INCOMPATIBLE_PADDING_MODE, "the block mode has no such padding")),
    };
    let given = wanted.bytes(tag::NONCE).map(<[u8]>::to_vec);
    let mut chosen = None;
    let nonce = match given {
        _ if nonce_len == 0 => Vec::new(),
        Some(_) if encrypts && !entry.parameters.has(tag::CALLER_NONCE) => {
            return Err(refuse(env, code::CALLER_NONCE_PROHIBITED, "the key wants to choose the nonce"));
        }
        Some(nonce) => nonce,
        None if encrypts => {
            let mut nonce = vec![0; nonce_len];
            env.vm().os().getrandom(&mut nonce);
            chosen = Some(nonce.clone());
            nonce
        }
        None => return Err(refuse(env, code::MISSING_NONCE, "the nonce of the encryption is missing")),
    };
    let nonce = new_bytes(env, Some(&nonce))?;
    let spec = match mode {
        ECB => Ref::NULL,
        GCM => {
            let bits = wanted.int(tag::MAC_LENGTH).unwrap_or(128);
            env.new_object("javax/crypto/spec/GCMParameterSpec", "(I[B)V", (bits, nonce))?
        }
        _ => env.new_object("javax/crypto/spec/IvParameterSpec", "([B)V", (nonce,))?,
    };
    let name = if is_aes { "AES" } else { "DESede" };
    let cipher = keys::instance(env, "javax/crypto/Cipher", &format!("{name}/{mode_name}/{padding}"))?;
    start(env, cipher, encrypts, secret_key(env, secret, name)?, spec)?;
    Ok(Started { work: Work::Cipher(env.global(cipher)), nonce: chosen })
}

/// `Cipher.init` with a specification that can be null.
fn start(env: &Env, cipher: Ref, encrypts: bool, key: Ref, spec: Ref) -> Result<(), Thrown> {
    let text = "(ILjava/security/Key;Ljava/security/spec/AlgorithmParameterSpec;)V";
    // `Cipher.ENCRYPT_MODE` and `DECRYPT_MODE`.
    let started = env.call::<()>(cipher, "init", text, (if encrypts { 1 } else { 2 }, key, spec));
    started.map_err(|thrown| failure(env, thrown))
}

fn begin_rsa(env: &Env, entry: &Entry, secret: &[u8], wanted: &[Parameter]) -> Result<Started, Thrown> {
    let padding = allowed(env, entry, wanted, tag::PADDING, code::INCOMPATIBLE_PADDING_MODE)?;
    let mut spec = Ref::NULL;
    let name = match padding {
        NO_PADDING => "RSA/ECB/NoPadding".to_owned(),
        PKCS1_ENCRYPT => "RSA/ECB/PKCS1Padding".to_owned(),
        OAEP => {
            let main = digest(env, entry, wanted)?.1;
            let mask = wanted.int(tag::RSA_OAEP_MGF_DIGEST);
            let mask = mask.and_then(|n| DIGESTS.get(usize::try_from(n).ok()?)).map_or("SHA-1", |d| d.1);
            spec = oaep(env, main, mask)?;
            format!("RSA/ECB/OAEPWith{main}AndMGF1Padding")
        }
        _ => return Err(refuse(env, code::INCOMPATIBLE_PADDING_MODE, "RSA has no such padding")),
    };
    let cipher = keys::instance(env, "javax/crypto/Cipher", &name)?;
    start(env, cipher, false, keys::private_key(env, &entry.parameters, secret)?, spec)?;
    Ok(Started { work: Work::Cipher(env.global(cipher)), nonce: None })
}

fn oaep(env: &Env, main: &str, mask: &str) -> Result<Ref, Thrown> {
    let mask = (env.new_string(mask)?,);
    let mask = env.new_object("java/security/spec/MGF1ParameterSpec", "(Ljava/lang/String;)V", mask)?;
    const SOURCE: &str = "javax/crypto/spec/PSource$PSpecified";
    let source: Ref = env.static_field(SOURCE, "DEFAULT")?;
    let text = "(Ljava/lang/String;Ljava/lang/String;Ljava/security/spec/AlgorithmParameterSpec;Ljavax/crypto/spec/PSource;)V";
    let names = (env.new_string(main)?, env.new_string("MGF1")?);
    env.new_object("javax/crypto/spec/OAEPParameterSpec", text, (names.0, names.1, mask, source))
}

fn begin_signature(env: &Env, entry: &Entry, secret: &[u8], wanted: &[Parameter]) -> Result<Started, Thrown> {
    let digest = digest(env, entry, wanted)?.0;
    let key = keys::private_key(env, &entry.parameters, secret)?;
    let name = if entry.parameters.int(tag::ALGORITHM) == Some(EC) {
        format!("{digest}withECDSA")
    } else {
        match allowed(env, entry, wanted, tag::PADDING, code::INCOMPATIBLE_PADDING_MODE)? {
            PKCS1_SIGN => format!("{digest}withRSA"),
            PSS => format!("{digest}withRSA/PSS"),
            NO_PADDING if digest == "NONE" => {
                // The bare arithmetic of RSA, which is the same as decryption.
                let cipher = keys::instance(env, "javax/crypto/Cipher", "RSA/ECB/NoPadding")?;
                start(env, cipher, false, key, Ref::NULL)?;
                return Ok(Started { work: Work::Cipher(env.global(cipher)), nonce: None });
            }
            _ => return Err(refuse(env, code::INCOMPATIBLE_PADDING_MODE, "RSA has no such padding")),
        }
    };
    let signer = keys::instance(env, "java/security/Signature", &name)?;
    let started = env.call::<()>(signer, "initSign", "(Ljava/security/PrivateKey;)V", (key,));
    started.map_err(|thrown| failure(env, thrown))?;
    Ok(Started { work: Work::Signature(env.global(signer)), nonce: None })
}

fn begin_mac(env: &Env, entry: &Entry, secret: &[u8], wanted: &[Parameter]) -> Result<Started, Thrown> {
    let name = format!("Hmac{}", digest(env, entry, wanted)?.0);
    let mac = keys::instance(env, "javax/crypto/Mac", &name)?;
    env.call::<()>(mac, "init", "(Ljava/security/Key;)V", (secret_key(env, secret, &name)?,))?;
    let len = wanted.int(tag::MAC_LENGTH).map_or(usize::MAX, |bits| bits.max(0) as usize / 8);
    Ok(Started { work: Work::Mac(env.global(mac), len), nonce: None })
}

/// Says with a number of the keystore what a class of Java has thrown.
fn failure(env: &Env, thrown: Thrown) -> Thrown {
    let exception = env.catch(thrown);
    let class = env.class_of(exception).name().to_owned();
    let number = match class.as_str() {
        "javax.crypto.AEADBadTagException" => code::VERIFICATION_FAILED,
        "javax.crypto.IllegalBlockSizeException" => code::INVALID_INPUT_LENGTH,
        _ => code::INVALID_DATA,
    };
    refuse(env, number, &env.describe(exception))
}

impl Work {
    fn update_aad(&self, env: &Env, data: Ref) -> Result<(), Thrown> {
        match self {
            Work::Cipher(cipher) if !data.is_null() => {
                env.call::<()>(cipher.get(env), "updateAAD", "([B)V", (data,)).map_err(|t| failure(env, t))
            }
            _ => Err(refuse(env, code::INVALID_DATA, "the operation has no additional data")),
        }
    }

    fn update(&self, env: &Env, data: Ref) -> Result<Ref, Thrown> {
        if data.is_null() {
            return Ok(Ref::NULL);
        }
        let done = match self {
            Work::Cipher(cipher) => env.call::<Ref>(cipher.get(env), "update", "([B)[B", (data,)),
            Work::Signature(o) | Work::Mac(o, _) => {
                env.call::<()>(o.get(env), "update", "([B)V", (data,)).map(|()| Ref::NULL)
            }
            Work::Agreement(..) => Ok(Ref::NULL),
        };
        done.map_err(|t| failure(env, t))
    }

    fn finish(&self, env: &Env, data: Ref, signature: Ref) -> Result<Ref, Thrown> {
        let result = match self {
            Work::Cipher(cipher) if data.is_null() => env.call::<Ref>(cipher.get(env), "doFinal", "()[B", ()),
            Work::Cipher(cipher) => env.call::<Ref>(cipher.get(env), "doFinal", "([B)[B", (data,)),
            Work::Signature(signer) => {
                self.update(env, data)?;
                env.call::<Ref>(signer.get(env), "sign", "()[B", ())
            }
            Work::Mac(mac, len) => {
                self.update(env, data)?;
                return finish_mac(env, env.call(mac.get(env), "doFinal", "()[B", ())?, *len, signature);
            }
            Work::Agreement(agreement, factory) => return agree(env, agreement.get(env), factory, data),
        };
        result.map_err(|t| failure(env, t))
    }
}

/// Shortens a result, or compares it with the one that the caller has.
fn finish_mac(env: &Env, made: Ref, len: usize, signature: Ref) -> Result<Ref, Thrown> {
    let mut made = bytes(env, made)?.unwrap_or_default();
    let Some(wanted) = bytes(env, signature)? else {
        made.truncate(len);
        return new_bytes(env, Some(&made));
    };
    // Looks at all bytes, so that the time does not tell where the first wrong one is.
    let differs = made.iter().zip(&wanted).fold(0, |all, (a, b)| all | (a ^ b));
    if wanted.is_empty() || wanted.len() > made.len() || differs != 0 {
        return Err(refuse(env, code::VERIFICATION_FAILED, "the signature is wrong"));
    }
    Ok(Ref::NULL)
}

/// Finds the common secret with the public key of the other side.
fn agree(env: &Env, agreement: Ref, factory: &str, public: Ref) -> Result<Ref, Thrown> {
    let work = || {
        let factory = keys::instance(env, "java/security/KeyFactory", factory)?;
        let spec = env.new_object("java/security/spec/X509EncodedKeySpec", "([B)V", (public,))?;
        let text = "(Ljava/security/spec/KeySpec;)Ljava/security/PublicKey;";
        let public: Ref = env.call(factory, "generatePublic", text, (spec,))?;
        let text = "(Ljava/security/Key;Z)Ljava/security/Key;";
        env.call::<Ref>(agreement, "doPhase", text, (public, true))?;
        env.call(agreement, "generateSecret", "()[B", ())
    };
    work().map_err(|t| failure(env, t))
}

/// The object that the app drives the operation with. The operation lives as long as this object.
/// `question` is the number that a person has to allow first.
pub(super) fn object(env: &Env, started: Started, question: Option<i64>) -> Result<Ref, Thrown> {
    let work = Mutex::new(Some(Arc::new(started.work)));
    let question = Mutex::new(question);
    let allowed = move |env: &Env| {
        let mut open = question.lock();
        if open.is_some_and(|number| !lock(env).take(number)) {
            return Err(not_allowed(env));
        }
        *open = None;
        Ok(())
    };
    far_callback(env, "android/system/keystore2/IKeystoreOperation", move |env, call| {
        let name = call.method().name();
        if name == "asBinder" {
            // Only a call to another process has a binder that somebody could ask for.
            return Ok(Raw::Ref(Ref::NULL));
        }
        let ended = || refuse(env, code::INVALID_OPERATION_HANDLE, "the operation has ended");
        let current = work.lock().clone().ok_or_else(ended)?;
        let argument = |n: usize| call.get::<Ref>(env, n);
        match name.as_ref() {
            "updateAad" => {
                allowed(env)?;
                current.update_aad(env, argument(0)?).map(|()| Raw::Void)
            }
            "update" => {
                allowed(env)?;
                current.update(env, argument(0)?).map(Raw::Ref)
            }
            "finish" => {
                *work.lock() = None;
                allowed(env)?;
                current.finish(env, argument(0)?, argument(1)?).map(Raw::Ref)
            }
            "abort" => {
                *work.lock() = None;
                Ok(Raw::Void)
            }
            _ => {
                env.vm().note_missing(&call.method().full_name());
                Ok(Raw::zero(call.method().shorty()[0]))
            }
        }
    })
}
