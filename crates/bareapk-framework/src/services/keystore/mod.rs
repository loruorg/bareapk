//! The keystore of the device: `IKeystoreService` and its parts, behind Java's provider `AndroidKeyStore`.
//!
//! Keys lie in the profile, in a file that no path of the app names. The device has no secure hardware and says so. The
//! Java provider of the platform does the arithmetic.

mod certificate;
mod keys;
mod operation;
mod parameters;

use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Ref, Thrown};

use self::keys::{Entry, Keys};
use self::parameters::{Parameter, Parameters as _, Value, tag};
use super::Context;
use crate::java;
use crate::session::app_user;

const KEYSTORE: &str = "android/system/keystore2/";
/// `Domain.APP` and `Domain.KEY_ID`.
const DOMAIN_APP: i32 = 0;
const DOMAIN_KEY_ID: i32 = 4;
/// `SecurityLevel`.
const SOFTWARE: i32 = 0;
const STRONGBOX: i32 = 2;

/// Numbers of `ResponseCode`, which are above zero, and of `ErrorCode`, which are below.
pub(super) mod code {
    pub const SYSTEM_ERROR: i32 = 4;
    pub const PERMISSION_DENIED: i32 = 6;
    pub const KEY_NOT_FOUND: i32 = 7;
    pub const INVALID_ARGUMENT: i32 = 20;
    pub const UNSUPPORTED_PURPOSE: i32 = -2;
    pub const INCOMPATIBLE_PURPOSE: i32 = -3;
    pub const UNSUPPORTED_ALGORITHM: i32 = -4;
    pub const UNSUPPORTED_KEY_SIZE: i32 = -6;
    pub const UNSUPPORTED_BLOCK_MODE: i32 = -7;
    pub const INCOMPATIBLE_BLOCK_MODE: i32 = -8;
    pub const INCOMPATIBLE_PADDING_MODE: i32 = -11;
    pub const INCOMPATIBLE_DIGEST: i32 = -13;
    pub const KEY_NOT_YET_VALID: i32 = -24;
    pub const KEY_EXPIRED: i32 = -25;
    pub const INVALID_INPUT_LENGTH: i32 = -21;
    pub const KEY_USER_NOT_AUTHENTICATED: i32 = -26;
    pub const INVALID_OPERATION_HANDLE: i32 = -28;
    pub const VERIFICATION_FAILED: i32 = -30;
    pub const INVALID_DATA: i32 = -38;
    pub const MISSING_NONCE: i32 = -51;
    pub const CALLER_NONCE_PROHIBITED: i32 = -55;
    pub const UNSUPPORTED_EC_CURVE: i32 = -61;
    pub const NO_STRONGBOX: i32 = -68;
    pub const NO_ATTESTATION_KEYS: i32 = -79;
}

/// The exception that carries one of these numbers to the caller of a service.
pub(super) fn refuse(env: &Env, code: i32, why: &str) -> Thrown {
    let made = env.new_string(why).and_then(|why| {
        env.new_object("android/os/ServiceSpecificException", "(ILjava/lang/String;)V", (code, why))
    });
    match made {
        Ok(exception) => env.throw_object(exception),
        Err(thrown) => thrown,
    }
}

fn bytes(env: &Env, array: Ref) -> Result<Option<Vec<u8>>, Thrown> {
    let read = |a| Ok(env.read_array::<i8>(a)?.into_iter().map(|b| b as u8).collect());
    array.non_null().map(read).transpose()
}

fn new_bytes(env: &Env, bytes: Option<&[u8]>) -> Result<Ref, Thrown> {
    bytes.map_or(Ok(Ref::NULL), |b| env.new_array_from::<i8>(bytemuck::cast_slice(b)))
}

fn new_descriptor(env: &Env, domain: i32, space: i64, alias: Option<&str>) -> Result<Ref, Thrown> {
    let out = env.new_object(&format!("{KEYSTORE}KeyDescriptor"), "()V", ())?;
    env.set_field(out, "domain", domain)?;
    env.set_field(out, "nspace", space)?;
    java::set_text(env, out, "alias", alias)?;
    Ok(out)
}

/// The name of a key in a `KeyDescriptor`.
enum Name {
    Alias(String),
    Number(i64),
}

fn name_of(env: &Env, descriptor: Ref) -> Result<Name, Thrown> {
    match env.field::<i32>(descriptor, "domain")? {
        DOMAIN_APP => match java::text_field(env, descriptor, "alias")? {
            Some(alias) => Ok(Name::Alias(alias)),
            None => Err(refuse(env, code::INVALID_ARGUMENT, "the key has no alias")),
        },
        DOMAIN_KEY_ID => Ok(Name::Number(env.field(descriptor, "nspace")?)),
        // Keys of the system, and keys that another app has given away.
        _ => Err(refuse(env, code::PERMISSION_DENIED, "the app may use only its own keys")),
    }
}

fn entry_of(env: &Env, keys: &Keys, descriptor: Ref) -> Result<(String, Entry), Thrown> {
    let found = match name_of(env, descriptor)? {
        Name::Alias(alias) => keys.get(&alias).map(|entry| (alias, entry)),
        Name::Number(number) => keys.by_number(number),
    };
    found.ok_or_else(|| refuse(env, code::KEY_NOT_FOUND, "there is no such key"))
}

fn new_metadata(env: &Env, entry: &Entry) -> Result<Ref, Thrown> {
    let out = env.new_object(&format!("{KEYSTORE}KeyMetadata"), "()V", ())?;
    env.set_field(out, "key", new_descriptor(env, DOMAIN_KEY_ID, entry.number, None)?)?;
    env.set_field(out, "keySecurityLevel", SOFTWARE)?;
    let class = format!("{KEYSTORE}Authorization");
    let all = java::array(env, &class, &entry.parameters, |p| {
        let one = env.new_object(&class, "()V", ())?;
        env.set_field(one, "securityLevel", SOFTWARE)?;
        env.set_field(one, "keyParameter", p.to_java(env)?)?;
        Ok(one)
    })?;
    env.set_field(out, "authorizations", all)?;
    env.set_field(out, "certificate", new_bytes(env, entry.certificate.as_deref())?)?;
    env.set_field(out, "certificateChain", new_bytes(env, entry.chain.as_deref())?)?;
    env.set_field(out, "modificationTimeMs", entry.changed_ms)?;
    Ok(out)
}

struct Store {
    keys: Arc<Keys>,
    /// `IKeystoreSecurityLevel` for all keys.
    level: bareapk_vm::Global,
}

impl Store {
    fn level(&self, env: &Env, wanted: i32) -> Result<Ref, Thrown> {
        if wanted == STRONGBOX {
            return Err(refuse(env, code::NO_STRONGBOX, "the device has no StrongBox"));
        }
        Ok(self.level.get(env))
    }

    fn entry(&self, env: &Env, descriptor: Ref) -> Result<Ref, Thrown> {
        let (_, entry) = entry_of(env, &self.keys, descriptor)?;
        let out = env.new_object(&format!("{KEYSTORE}KeyEntryResponse"), "()V", ())?;
        // An entry with a certificate only has no key that could do something.
        if entry.secret.is_some() {
            env.set_field(out, "iSecurityLevel", self.level.get(env))?;
        }
        env.set_field(out, "metadata", new_metadata(env, &entry)?)?;
        Ok(out)
    }

    /// Sets the certificates of a key, or makes an entry that has only certificates.
    fn update(&self, env: &Env, descriptor: Ref, own: Ref, chain: Ref) -> Result<(), Thrown> {
        let (own, chain) = (bytes(env, own)?, bytes(env, chain)?);
        let alias = match name_of(env, descriptor)? {
            Name::Alias(alias) => alias,
            Name::Number(_) => entry_of(env, &self.keys, descriptor)?.0,
        };
        let entry = self.keys.get(&alias).unwrap_or_default();
        self.keys.put(env, alias, Entry { certificate: own, chain, ..entry }).map(drop)
    }

    fn list(&self, env: &Env, after: Option<&str>) -> Result<Ref, Thrown> {
        let uid = i64::from(app_user(env));
        let names = self.keys.names().into_iter().filter(|n| after.is_none_or(|after| n.as_str() > after));
        java::array(env, &format!("{KEYSTORE}KeyDescriptor"), names, |name| {
            new_descriptor(env, DOMAIN_APP, uid, Some(&name))
        })
    }
}

/// Makes keys and starts operations.
struct Level {
    keys: Arc<Keys>,
}

impl Level {
    fn add(&self, env: &Env, descriptor: Ref, entry: Entry) -> Result<Ref, Thrown> {
        let Name::Alias(alias) = name_of(env, descriptor)? else {
            return Err(refuse(env, code::INVALID_ARGUMENT, "a new key needs an alias"));
        };
        new_metadata(env, &self.keys.put(env, alias, entry)?)
    }

    fn generate(&self, env: &Env, descriptor: Ref, _: Ref, parameters: Ref) -> Result<Ref, Thrown> {
        let parameters = parameters::read(env, parameters)?;
        self.add(env, descriptor, keys::generate(env, parameters)?)
    }

    fn import(
        &self,
        env: &Env,
        descriptor: Ref,
        _: Ref,
        parameters: Ref,
        _flags: i32,
        data: Ref,
    ) -> Result<Ref, Thrown> {
        let parameters = parameters::read(env, parameters)?;
        let data = bytes(env, data)?.unwrap_or_default();
        self.add(env, descriptor, keys::import(env, parameters, data)?)
    }

    fn begin(&self, env: &Env, descriptor: Ref, parameters: Ref) -> Result<Ref, Thrown> {
        let (alias, entry) = entry_of(env, &self.keys, descriptor)?;
        let question = operation::question(env, &entry)?;
        let started = operation::begin(env, &entry, &parameters::read(env, parameters)?)?;
        self.keys.count_use(env, &alias)?;
        let out = env.new_object(&format!("{KEYSTORE}CreateOperationResponse"), "()V", ())?;
        if let Some(nonce) = &started.nonce {
            let nonce = Parameter::new(tag::NONCE, Value::Bytes(nonce.clone()));
            let all = env.new_object(&format!("{KEYSTORE}KeyParameters"), "()V", ())?;
            env.set_field(all, "keyParameter", parameters::to_java(env, &[nonce])?)?;
            env.set_field(out, "parameters", all)?;
        }
        if let Some(number) = question {
            let challenge = env.new_object(&format!("{KEYSTORE}OperationChallenge"), "()V", ())?;
            env.set_field(challenge, "challenge", number)?;
            env.set_field(out, "operationChallenge", challenge)?;
        }
        env.set_field(out, "iOperation", operation::object(env, started, question)?)?;
        Ok(out)
    }
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Keys>>);

/// The keys are there once for all processes, because each change writes the whole file.
fn keys_of(env: &Env) -> Result<Arc<Keys>, Thrown> {
    let session = crate::session::session(env);
    let slot = session.state::<Slot>();
    if let Some(known) = slot.0.get() {
        return Ok(known.clone());
    }
    let opened = env.blocking(|| Keys::open(&session.options.profile)).map_err(|e| env.throw_state(&e))?;
    Ok(slot.0.get_or_init(|| Arc::new(opened)).clone())
}

/// Deletes the keys that wait for the person, because there is no PIN any more by which to know them.
pub(super) fn forget_bound(env: &Env) -> Result<(), Thrown> {
    let keys = keys_of(env)?;
    let is_bound = |name: &String| keys.get(name).is_some_and(|e| e.parameters.has(tag::USER_SECURE_ID));
    keys.names().iter().filter(|name| is_bound(name)).try_for_each(|name| keys.remove(env, name))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let keys = keys_of(env)?;
    let name = format!("{KEYSTORE}IKeystoreSecurityLevel");
    let level =
        Context { class: "com/android/internal/service/keystore_level", interface: &name, ..*context }
            .service(Level { keys: keys.clone() })
            .method("generateKey", Level::generate)
            .method("importKey", Level::import)
            .method("createOperation", Level::begin)
            .method("deleteKey", |level: &Level, env: &Env, key: Ref| delete(env, &level.keys, key))
            .build(env)?;
    let level = super::publish(env, level, &name)?;
    context
        .service(Store { keys, level: env.global(level) })
        .method("getSecurityLevel", Store::level)
        .method("getKeyEntry", Store::entry)
        .method("updateSubcomponent", Store::update)
        .method("listEntries", |s: &Store, env: &Env, _domain: i32, _space: i64| s.list(env, None))
        .method(
            "listEntriesBatched",
            |s: &Store, env: &Env, _domain: i32, _space: i64, after: Option<String>| {
                s.list(env, after.as_deref())
            },
        )
        .method("getNumberOfEntries", |s: &Store, _: &Env, _domain: i32, _space: i64| {
            s.keys.names().len() as i32
        })
        .method("deleteKey", |s: &Store, env: &Env, key: Ref| delete(env, &s.keys, key))
        .build(env)
}

fn delete(env: &Env, keys: &Keys, descriptor: Ref) -> Result<(), Thrown> {
    let (alias, _) = entry_of(env, keys, descriptor)?;
    keys.remove(env, &alias)
}
