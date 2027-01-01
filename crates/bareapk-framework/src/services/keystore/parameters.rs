//! `KeyParameter`: what a key may do, and what an operation wants.

use bareapk_vm::{Env, Ref, Thrown};
use serde::{Deserialize, Serialize};

const CLASS: &str = "android/hardware/security/keymint/KeyParameter";
const VALUE: &str = "android/hardware/security/keymint/KeyParameterValue";

/// Numbers of `Tag`. The highest four bits say what kind of value a tag has.
pub(super) mod tag {
    const fn number(kind: u32, n: u32) -> i32 {
        (kind << 28 | n) as i32
    }
    pub const PURPOSE: i32 = number(2, 1);
    pub const ALGORITHM: i32 = number(1, 2);
    pub const KEY_SIZE: i32 = number(3, 3);
    pub const BLOCK_MODE: i32 = number(2, 4);
    pub const DIGEST: i32 = number(2, 5);
    pub const PADDING: i32 = number(2, 6);
    pub const CALLER_NONCE: i32 = number(7, 7);
    pub const EC_CURVE: i32 = number(1, 10);
    pub const RSA_PUBLIC_EXPONENT: i32 = number(5, 200);
    pub const RSA_OAEP_MGF_DIGEST: i32 = number(2, 203);
    pub const ACTIVE_DATE: i32 = number(6, 400);
    pub const ORIGINATION_EXPIRE_DATE: i32 = number(6, 401);
    pub const USAGE_EXPIRE_DATE: i32 = number(6, 402);
    pub const USAGE_COUNT_LIMIT: i32 = number(3, 405);
    pub const USER_SECURE_ID: i32 = number(10, 502);
    pub const AUTH_TIMEOUT: i32 = number(3, 505);
    pub const APPLICATION_ID: i32 = number(9, 601);
    pub const APPLICATION_DATA: i32 = number(9, 700);
    pub const CREATION_DATE: i32 = number(6, 701);
    pub const ORIGIN: i32 = number(1, 702);
    pub const OS_VERSION: i32 = number(3, 705);
    pub const OS_PATCH_LEVEL: i32 = number(3, 706);
    pub const ATTESTATION_CHALLENGE: i32 = number(9, 708);
    pub const ATTESTATION_APPLICATION_ID: i32 = number(9, 709);
    pub const NONCE: i32 = number(9, 1001);
    pub const MAC_LENGTH: i32 = number(3, 1003);
    pub const CERTIFICATE_SERIAL: i32 = number(8, 1006);
    pub const CERTIFICATE_SUBJECT: i32 = number(9, 1007);
    pub const CERTIFICATE_NOT_BEFORE: i32 = number(6, 1008);
    pub const CERTIFICATE_NOT_AFTER: i32 = number(6, 1009);
}

/// Names of the values in the union `KeyParameterValue`, for parameters that the device itself adds.
mod member {
    pub const ORIGIN: i32 = 6;
    pub const EC_CURVE: i32 = 5;
    pub const BOOL: i32 = 10;
    pub const INTEGER: i32 = 11;
    pub const LONG: i32 = 12;
    pub const DATE: i32 = 13;
    pub const BYTES: i32 = 14;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Value {
    Bool(bool),
    Int(i32),
    Long(i64),
    Bytes(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Parameter {
    pub tag: i32,
    /// Which member of the union has the value.
    member: i32,
    pub value: Value,
}

impl Parameter {
    pub fn new(tag: i32, value: Value) -> Self {
        let member = match (tag, &value) {
            (tag::ORIGIN, _) => member::ORIGIN,
            (tag::EC_CURVE, _) => member::EC_CURVE,
            (tag::CREATION_DATE, _) => member::DATE,
            (_, Value::Bool(_)) => member::BOOL,
            (_, Value::Int(_)) => member::INTEGER,
            (_, Value::Long(_)) => member::LONG,
            (_, Value::Bytes(_)) => member::BYTES,
        };
        Self { tag, member, value }
    }

    pub fn to_java(&self, env: &Env) -> Result<Ref, Thrown> {
        let boxed: Ref = match &self.value {
            Value::Bool(v) => {
                env.call_static("java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", (*v,))?
            }
            Value::Int(v) => {
                env.call_static("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", (*v,))?
            }
            Value::Long(v) => env.call_static("java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", (*v,))?,
            Value::Bytes(v) => super::new_bytes(env, Some(v))?,
        };
        let value = env.new_object(VALUE, "(ILjava/lang/Object;)V", (self.member, boxed))?;
        let out = env.new_object(CLASS, "()V", ())?;
        env.set_field(out, "tag", self.tag)?;
        env.set_field(out, "value", value)?;
        Ok(out)
    }
}

pub(super) fn to_java(env: &Env, all: &[Parameter]) -> Result<Ref, Thrown> {
    crate::java::array(env, CLASS, all, |p| p.to_java(env))
}

/// Reads a `KeyParameter[]`.
pub(super) fn read(env: &Env, array: Ref) -> Result<Vec<Parameter>, Thrown> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for parameter in env.elements::<Ref>(array)?.iter() {
        let value: Ref = env.field(parameter, "value")?;
        let (member, boxed): (i32, Ref) = (env.field(value, "_tag")?, env.field(value, "_value")?);
        let value = match env.class_of(boxed).name().as_ref() {
            "java.lang.Boolean" => Value::Bool(env.call(boxed, "booleanValue", "()Z", ())?),
            "java.lang.Integer" => Value::Int(env.call(boxed, "intValue", "()I", ())?),
            "java.lang.Long" => Value::Long(env.call(boxed, "longValue", "()J", ())?),
            _ => Value::Bytes(super::bytes(env, boxed)?.unwrap_or_default()),
        };
        out.push(Parameter { tag: env.field(parameter, "tag")?, member, value });
    }
    Ok(out)
}

/// Questions to a list of parameters.
pub(super) trait Parameters {
    fn ints(&self, tag: i32) -> impl Iterator<Item = i32>;
    fn long(&self, tag: i32) -> Option<i64>;
    fn bytes(&self, tag: i32) -> Option<&[u8]>;
    fn has(&self, tag: i32) -> bool;

    fn int(&self, tag: i32) -> Option<i32> {
        self.ints(tag).next()
    }
}

impl Parameters for [Parameter] {
    fn ints(&self, tag: i32) -> impl Iterator<Item = i32> {
        self.iter().filter(move |p| p.tag == tag).filter_map(|p| match p.value {
            Value::Int(v) => Some(v),
            _ => None,
        })
    }

    fn long(&self, tag: i32) -> Option<i64> {
        self.iter().find(|p| p.tag == tag).and_then(|p| match p.value {
            Value::Long(v) => Some(v),
            _ => None,
        })
    }

    fn bytes(&self, tag: i32) -> Option<&[u8]> {
        self.iter().find(|p| p.tag == tag).and_then(|p| match &p.value {
            Value::Bytes(v) => Some(v.as_slice()),
            _ => None,
        })
    }

    fn has(&self, tag: i32) -> bool {
        self.iter().any(|p| p.tag == tag)
    }
}
