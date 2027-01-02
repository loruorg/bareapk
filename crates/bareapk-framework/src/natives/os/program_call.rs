//! Calls of a program that knows only the name of a service and the number of a method, as `service call` of the command line.

use bareapk_shell::CallValue;
use bareapk_vm::{Env, Ref, Thrown};

use super::binder::{self, Caller};
use super::parcel;

/// `FLAG_COLLECT_NOTED_APP_OPS` and all others are absent.
const NO_FLAGS: i32 = 0;

fn write(env: &Env, parcel: Ref, value: CallValue) -> Result<(), Thrown> {
    match value {
        CallValue::Int(value) => env.call(parcel, "writeInt", "(I)V", (value,)),
        CallValue::Long(value) => env.call(parcel, "writeLong", "(J)V", (value,)),
        CallValue::Float(value) => env.call(parcel, "writeFloat", "(F)V", (value,)),
        CallValue::Double(value) => env.call(parcel, "writeDouble", "(D)V", (value,)),
        CallValue::Text(text) => {
            env.call(parcel, "writeString", "(Ljava/lang/String;)V", (env.new_string(&text)?,))
        }
        CallValue::Null => env.call(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (Ref::NULL,)),
    }
}

/// Lets an object unpack a call and write its answer, also what its method throws. False for a number without a method. Without a
/// parcel for the answer nobody waits for it.
pub(super) fn execute(
    env: &Env,
    object: Ref,
    code: i32,
    data: Ref,
    reply: Ref,
    flags: i32,
) -> Result<bool, Thrown> {
    let to_start = |parcel: Ref| env.call::<()>(parcel, "setDataPosition", "(I)V", (0,));
    let answer = match reply.non_null() {
        Some(reply) => reply,
        None => obtain(env)?,
    };
    to_start(data)?;
    let raw = |parcel: Ref| env.field::<i64>(parcel, "mNativePtr");
    let arguments = (code, raw(data)?, raw(answer)?, flags);
    let is_known = env.call::<bool>(object, "execTransact", "(IJJI)Z", arguments)?;
    to_start(answer)?;
    if reply.is_null() {
        env.call::<()>(answer, "recycle", "()V", ())?;
    }
    Ok(is_known)
}

fn obtain(env: &Env) -> Result<Ref, Thrown> {
    env.call_static("android/os/Parcel", "obtain", "()Landroid/os/Parcel;", ())
}

/// Calls a method of an object that unpacks parcels, as the user `uid`. Gives the bytes of the answer, which are none for a number
/// without a method.
pub(crate) fn call(
    env: &Env,
    object: Ref,
    interface: &str,
    uid: i32,
    code: i32,
    values: Vec<CallValue>,
) -> Result<Vec<u8>, Thrown> {
    let (data, reply) = (obtain(env)?, obtain(env)?);
    env.call::<()>(data, "writeInterfaceToken", "(Ljava/lang/String;)V", (env.new_string(interface)?,))?;
    values.into_iter().try_for_each(|value| write(env, data, value))?;
    let caller = Caller { pid: env.vm().os().getpid(), uid };
    binder::for_caller(env, caller, || execute(env, object, code, data, reply, NO_FLAGS))?;
    let answer = parcel::of_object(env, reply)?.bytes();
    for parcel in [data, reply] {
        env.call::<()>(parcel, "recycle", "()V", ())?;
    }
    Ok(answer)
}
