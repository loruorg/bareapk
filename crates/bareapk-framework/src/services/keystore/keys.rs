//! The keys of the app, in one file of the profile.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::parameters::{Parameter, Parameters, Value, tag};
use super::{bytes, certificate, code, new_bytes, refuse};

const FILE: &str = "keystore.json";

/// Numbers of `Algorithm`.
pub(super) const RSA: i32 = 1;
pub(super) const EC: i32 = 3;
pub(super) const AES: i32 = 32;
pub(super) const TRIPLE_DES: i32 = 33;
pub(super) const HMAC: i32 = 128;
/// `EcCurve.CURVE_25519`, and the curves before it by their names in Java.
pub(super) const CURVE_25519: i32 = 4;
const CURVES: [(&str, i32); 4] =
    [("secp224r1", 224), ("prime256v1", 256), ("secp384r1", 384), ("secp521r1", 521)];
/// `KeyOrigin`.
const GENERATED: i32 = 0;
const IMPORTED: i32 = 2;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Entry {
    /// `Domain.KEY_ID` names keys by this.
    pub number: i64,
    /// The bytes of a secret key, or a private key as PKCS #8. An entry can also have only certificates.
    pub secret: Option<Vec<u8>>,
    pub parameters: Vec<Parameter>,
    pub certificate: Option<Vec<u8>>,
    pub chain: Option<Vec<u8>>,
    pub changed_ms: i64,
    /// How often it was used, when there is a limit.
    #[serde(default)]
    pub uses: i32,
}

#[derive(Default, Serialize, Deserialize)]
struct Content {
    last: i64,
    entries: BTreeMap<String, Entry>,
}

pub(super) struct Keys {
    /// Locked while somebody changes the keys, until the file has them.
    file: Mutex<PathBuf>,
    /// Only locked for a moment, because threads that read it hold a collection up.
    content: Mutex<Content>,
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as i64)
}

impl Keys {
    pub fn open(profile: &Path) -> Result<Self, String> {
        let file = profile.join(FILE);
        let content = match std::fs::read(&file) {
            // Without its keys an app cannot read its data, so a damaged file must not become an empty one.
            Ok(text) => {
                serde_json::from_slice(&text).map_err(|e| format!("{} is damaged: {e}", file.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Content::default(),
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        Ok(Self { file: Mutex::new(file), content: Mutex::new(content) })
    }

    pub fn get(&self, alias: &str) -> Option<Entry> {
        self.content.lock().entries.get(alias).cloned()
    }

    pub fn by_number(&self, number: i64) -> Option<(String, Entry)> {
        let content = self.content.lock();
        let found = content.entries.iter().find(|(_, e)| e.number == number);
        found.map(|(alias, entry)| (alias.clone(), entry.clone()))
    }

    /// All aliases, sorted.
    pub fn names(&self) -> Vec<String> {
        self.content.lock().entries.keys().cloned().collect()
    }

    /// Stores an entry in the place of one with the same alias. A new key gets a number of its own.
    pub fn put(&self, env: &Env, alias: String, mut entry: Entry) -> Result<Entry, Thrown> {
        self.change(env, |content| {
            if entry.number == 0 {
                content.last += 1;
                entry.number = content.last;
            }
            entry.changed_ms = now_ms();
            content.entries.insert(alias, entry.clone());
            Some(entry)
        })?
        .ok_or_else(|| refuse(env, code::SYSTEM_ERROR, "the key was not stored"))
    }

    pub fn remove(&self, env: &Env, alias: &str) -> Result<(), Thrown> {
        self.change(env, |content| Some(content.entries.remove(alias))).map(drop)
    }

    /// Counts the use of a key that may be used only so many times, and forgets it after the last one.
    pub fn count_use(&self, env: &Env, alias: &str) -> Result<(), Thrown> {
        let count = |content: &mut Content| {
            let entry = content.entries.get_mut(alias)?;
            let limit = entry.parameters.int(tag::USAGE_COUNT_LIMIT)?;
            entry.uses += 1;
            if entry.uses >= limit {
                content.entries.remove(alias);
            }
            Some(())
        };
        self.change(env, count).map(drop)
    }

    /// Changes the keys, and returns when the file has them. The disk can take seconds, and collections go on meanwhile. None
    /// from `f` means that nothing has changed.
    fn change<R>(&self, env: &Env, f: impl FnOnce(&mut Content) -> Option<R>) -> Result<Option<R>, Thrown> {
        let result = env.blocking(|| {
            let file = self.file.lock();
            let (out, text) = {
                let mut content = self.content.lock();
                let Some(out) = f(&mut content) else { return Ok(None) };
                (out, serde_json::to_vec(&*content))
            };
            let written = text.map_err(std::io::Error::from).and_then(|text| write(&file, &text));
            written.map(|()| Some(out)).map_err(|e| format!("cannot write {}: {e}", file.display()))
        });
        result.map_err(|text| refuse(env, code::SYSTEM_ERROR, &text))
    }
}

/// Replaces the file. A computer that loses its power has the old one or the new one.
fn write(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let partial = file.with_extension("partial");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(&partial)?;
    out.write_all(text)?;
    out.sync_all()?;
    std::fs::rename(&partial, file)
}

/// The parameters that stay with a key. The others were only for making it.
fn lasting(env: &Env, parameters: &[Parameter], origin: i32) -> Vec<Parameter> {
    const FOR_MAKING: [i32; 8] = [
        tag::APPLICATION_ID,
        tag::APPLICATION_DATA,
        tag::ATTESTATION_CHALLENGE,
        tag::ATTESTATION_APPLICATION_ID,
        tag::CERTIFICATE_SERIAL,
        tag::CERTIFICATE_SUBJECT,
        tag::CERTIFICATE_NOT_BEFORE,
        tag::CERTIFICATE_NOT_AFTER,
    ];
    let mut out: Vec<_> = parameters.iter().filter(|p| !FOR_MAKING.contains(&p.tag)).cloned().collect();
    let property = |name: &str| env.vm().os().property(name).unwrap_or_default();
    // Android 14.0.0 is 140000, and the patch level of May 2024 is 202405.
    let version = property("ro.build.version.release").parse().unwrap_or(0) * 10_000;
    let digits = property("ro.build.version.security_patch").replace('-', "");
    let patch = digits.get(..6).and_then(|d| d.parse().ok()).unwrap_or(0);
    out.extend([
        Parameter::new(tag::ORIGIN, Value::Int(origin)),
        Parameter::new(tag::OS_VERSION, Value::Int(version)),
        Parameter::new(tag::OS_PATCH_LEVEL, Value::Int(patch)),
        Parameter::new(tag::CREATION_DATE, Value::Long(now_ms())),
    ]);
    out
}

/// Adds a parameter that the caller has left out.
fn complete(parameters: &mut Vec<Parameter>, tag: i32, value: Value) {
    if !parameters.has(tag) {
        parameters.push(Parameter::new(tag, value));
    }
}

fn algorithm(env: &Env, parameters: &[Parameter]) -> Result<i32, Thrown> {
    let found = parameters.int(tag::ALGORITHM);
    found.ok_or_else(|| refuse(env, code::UNSUPPORTED_ALGORITHM, "the key has no algorithm"))
}

/// Makes a new key as the parameters say.
pub(super) fn generate(env: &Env, mut parameters: Vec<Parameter>) -> Result<Entry, Thrown> {
    if parameters.has(tag::ATTESTATION_CHALLENGE) {
        // Only a maker of phones gets keys from Google that prove what a device is.
        crate::services::package::google::wants_proof(env);
        return Err(refuse(env, code::NO_ATTESTATION_KEYS, "the device has no keys for attestation"));
    }
    let algorithm = algorithm(env, &parameters)?;
    let size = parameters.int(tag::KEY_SIZE);
    if matches!(algorithm, RSA | EC) {
        let pair = new_pair(env, algorithm, &mut parameters)?;
        return with_certificate(env, pair, parameters, GENERATED);
    }
    let size = size.unwrap_or(0);
    let fits = match algorithm {
        AES => matches!(size, 128 | 192 | 256),
        TRIPLE_DES => size == 168,
        HMAC => (64..=512).contains(&size) && size % 8 == 0,
        _ => return Err(refuse(env, code::UNSUPPORTED_ALGORITHM, "no such algorithm")),
    };
    if !fits {
        return Err(refuse(env, code::UNSUPPORTED_KEY_SIZE, &format!("a key cannot have {size} bits")));
    }
    // Each eighth bit of a key for Triple DES is only for a check, so 168 bits have 24 bytes.
    let mut secret = vec![0; if algorithm == TRIPLE_DES { 24 } else { size as usize / 8 }];
    env.vm().os().getrandom(&mut secret);
    let parameters = lasting(env, &parameters, GENERATED);
    Ok(Entry { secret: Some(secret), parameters, ..Entry::default() })
}

/// Takes over a key that the app has.
pub(super) fn import(env: &Env, mut parameters: Vec<Parameter>, data: Vec<u8>) -> Result<Entry, Thrown> {
    let algorithm = algorithm(env, &parameters)?;
    if !matches!(algorithm, RSA | EC) {
        let bits = if algorithm == TRIPLE_DES { data.len() * 7 } else { data.len() * 8 };
        complete(&mut parameters, tag::KEY_SIZE, Value::Int(bits as i32));
        let parameters = lasting(env, &parameters, IMPORTED);
        return Ok(Entry { secret: Some(data), parameters, ..Entry::default() });
    }
    let private = private_key(env, &parameters, &data)?;
    let public = public_of(env, algorithm, private, &mut parameters)?;
    with_certificate(env, Pair { private: data, public, key: private }, parameters, IMPORTED)
}

/// Both halves in their encoded form, and the private one as an object of Java.
pub(super) struct Pair {
    private: Vec<u8>,
    public: Vec<u8>,
    key: Ref,
}

fn with_certificate(env: &Env, pair: Pair, parameters: Vec<Parameter>, origin: i32) -> Result<Entry, Thrown> {
    let certificate = certificate::make(env, &parameters, &pair.public, pair.key)?;
    let parameters = lasting(env, &parameters, origin);
    Ok(Entry { secret: Some(pair.private), certificate: Some(certificate), parameters, ..Entry::default() })
}

/// The name of the key factory for a private key.
fn factory_name(parameters: &[Parameter]) -> &'static str {
    match (parameters.int(tag::ALGORITHM), parameters.int(tag::EC_CURVE)) {
        (Some(RSA), _) => "RSA",
        (_, Some(CURVE_25519)) => "XDH",
        _ => "EC",
    }
}

const PROVIDER: &str = "AndroidOpenSSL";

/// Asks a class such as `Cipher` for an object of the platform's own provider. The provider of the keystore has the same
/// names and would ask us again.
pub(super) fn instance(env: &Env, class: &str, name: &str) -> Result<Ref, Thrown> {
    let text = format!("(Ljava/lang/String;Ljava/lang/String;)L{class};");
    env.call_static(class, "getInstance", &text, (env.new_string(name)?, env.new_string(PROVIDER)?))
}

pub(super) fn private_key(env: &Env, parameters: &[Parameter], encoded: &[u8]) -> Result<Ref, Thrown> {
    let factory = instance(env, "java/security/KeyFactory", factory_name(parameters))?;
    let encoded = new_bytes(env, Some(encoded))?;
    let spec = env.new_object("java/security/spec/PKCS8EncodedKeySpec", "([B)V", (encoded,))?;
    let text = "(Ljava/security/spec/KeySpec;)Ljava/security/PrivateKey;";
    env.call(factory, "generatePrivate", text, (spec,)).map_err(|thrown| {
        let why = env.describe(env.catch(thrown));
        refuse(env, code::INVALID_DATA, &format!("the private key cannot be read: {why}"))
    })
}

fn encoded(env: &Env, key: Ref) -> Result<Vec<u8>, Thrown> {
    bytes(env, env.call(key, "getEncoded", "()[B", ())?).map(Option::unwrap_or_default)
}

fn new_pair(env: &Env, algorithm: i32, parameters: &mut Vec<Parameter>) -> Result<Pair, Thrown> {
    let curve = parameters.int(tag::EC_CURVE);
    let name = if algorithm == RSA {
        "RSA"
    } else if curve == Some(CURVE_25519) {
        // Signatures with this curve have no provider here yet.
        if parameters.ints(tag::PURPOSE).any(|p| p == super::operation::SIGN) {
            env.vm().note_missing("keystore: Ed25519");
            return Err(refuse(env, code::UNSUPPORTED_EC_CURVE, "the keystore has no Ed25519"));
        }
        "XDH"
    } else {
        "EC"
    };
    let maker = instance(env, "java/security/KeyPairGenerator", name)?;
    let spec = match name {
        "RSA" => {
            let size = parameters.int(tag::KEY_SIZE).unwrap_or(2048);
            if !(512..=8192).contains(&size) || size % 8 != 0 {
                return Err(refuse(env, code::UNSUPPORTED_KEY_SIZE, &format!("RSA cannot have {size} bits")));
            }
            complete(parameters, tag::KEY_SIZE, Value::Int(size));
            complete(parameters, tag::RSA_PUBLIC_EXPONENT, Value::Long(65537));
            let exponent = parameters.long(tag::RSA_PUBLIC_EXPONENT).unwrap_or(65537);
            let number = "(J)Ljava/math/BigInteger;";
            let exponent: Ref = env.call_static("java/math/BigInteger", "valueOf", number, (exponent,))?;
            let text = "(ILjava/math/BigInteger;)V";
            env.new_object("java/security/spec/RSAKeyGenParameterSpec", text, (size, exponent))?
        }
        "EC" => {
            let size = parameters.int(tag::KEY_SIZE);
            let by_size = || CURVES.iter().position(|(_, bits)| Some(*bits) == size).map(|i| i as i32);
            let known = curve.or_else(by_size).and_then(|c| Some((c, CURVES.get(usize::try_from(c).ok()?)?)));
            let (curve, (name, bits)) =
                known.ok_or_else(|| refuse(env, code::UNSUPPORTED_EC_CURVE, "no such curve"))?;
            complete(parameters, tag::EC_CURVE, Value::Int(curve));
            complete(parameters, tag::KEY_SIZE, Value::Int(*bits));
            let name = env.new_string(name)?;
            env.new_object("java/security/spec/ECGenParameterSpec", "(Ljava/lang/String;)V", (name,))?
        }
        _ => {
            complete(parameters, tag::KEY_SIZE, Value::Int(256));
            Ref::NULL
        }
    };
    if !spec.is_null() {
        env.call::<()>(maker, "initialize", "(Ljava/security/spec/AlgorithmParameterSpec;)V", (spec,))?;
    }
    let pair: Ref = env.call(maker, "generateKeyPair", "()Ljava/security/KeyPair;", ())?;
    let key: Ref = env.call(pair, "getPrivate", "()Ljava/security/PrivateKey;", ())?;
    let public: Ref = env.call(pair, "getPublic", "()Ljava/security/PublicKey;", ())?;
    Ok(Pair { private: encoded(env, key)?, public: encoded(env, public)?, key })
}

/// Encodes the public half of a private key, and adds what the parameters do not say about it.
fn public_of(
    env: &Env,
    algorithm: i32,
    private: Ref,
    parameters: &mut Vec<Parameter>,
) -> Result<Vec<u8>, Thrown> {
    let bits_of = |number: Ref| env.call::<i32>(number, "bitLength", "()I", ());
    let number = |of: Ref, name: &str| env.call::<Ref>(of, name, "()Ljava/math/BigInteger;", ());
    if algorithm == RSA {
        let bits = bits_of(number(private, "getModulus")?)?;
        let exponent: i64 = env.call(number(private, "getPublicExponent")?, "longValue", "()J", ())?;
        complete(parameters, tag::KEY_SIZE, Value::Int(bits));
        complete(parameters, tag::RSA_PUBLIC_EXPONENT, Value::Long(exponent));
    } else if parameters.int(tag::EC_CURVE) == Some(CURVE_25519) {
        env.vm().note_missing("keystore: import of a key for Curve25519");
        return Err(refuse(env, code::UNSUPPORTED_EC_CURVE, "a key of this curve cannot be imported"));
    } else {
        let spec: Ref = env.call(private, "getParams", "()Ljava/security/spec/ECParameterSpec;", ())?;
        let bits = bits_of(number(spec, "getOrder")?)?;
        let curve = CURVES.iter().position(|(_, size)| *size == bits);
        let curve = curve.ok_or_else(|| refuse(env, code::UNSUPPORTED_EC_CURVE, "no such curve"))?;
        complete(parameters, tag::EC_CURVE, Value::Int(curve as i32));
        complete(parameters, tag::KEY_SIZE, Value::Int(bits));
    }
    // Java has no way from a private key to its public half, but the provider's own library has.
    const KEY: &str = "com/android/org/conscrypt/OpenSSLKey";
    const NATIVE: &str = "Lcom/android/org/conscrypt/NativeRef$EVP_PKEY;";
    let key: Ref =
        env.call_static(KEY, "fromPrivateKey", &format!("(Ljava/security/PrivateKey;)L{KEY};"), (private,))?;
    let native: Ref = env.call(key, "getNativeRef", &format!("(){NATIVE}"), ())?;
    let class = "com/android/org/conscrypt/NativeCrypto";
    let public = env.call_static(class, "EVP_marshal_public_key", &format!("({NATIVE})[B"), (native,))?;
    bytes(env, public).map(Option::unwrap_or_default)
}

/// Whether the time allows an operation. Making signatures and secret texts can end earlier than reading them.
pub(super) fn check_dates(env: &Env, entry: &Entry, makes: bool) -> Result<(), Thrown> {
    let now = now_ms();
    if entry.parameters.long(tag::ACTIVE_DATE).is_some_and(|d| d > now) {
        return Err(refuse(env, code::KEY_NOT_YET_VALID, "the key is not valid yet"));
    }
    let end = if makes { tag::ORIGINATION_EXPIRE_DATE } else { tag::USAGE_EXPIRE_DATE };
    if entry.parameters.long(end).is_some_and(|d| d < now) {
        return Err(refuse(env, code::KEY_EXPIRED, "the key has expired"));
    }
    Ok(())
}
