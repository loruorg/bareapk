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
    let obtain = || env.call_static::<Ref>("android/os/Parcel", "obtain", "()Landroid/os/Parcel;", ());
    let (data, reply) = (obtain()?, obtain()?);
    env.call::<()>(data, "writeInterfaceToken", "(Ljava/lang/String;)V", (env.new_string(interface)?,))?;
    values.into_iter().try_for_each(|value| write(env, data, value))?;
    env.call::<()>(data, "setDataPosition", "(I)V", (0,))?;
    let caller = Caller { pid: env.vm().os().getpid(), uid };
    let arguments =
        (code, env.field::<i64>(data, "mNativePtr")?, env.field::<i64>(reply, "mNativePtr")?, NO_FLAGS);
    // What the method throws comes back in the answer.
    binder::for_caller(env, caller, || env.call::<bool>(object, "execTransact", "(IJJI)Z", arguments))?;
    let answer = parcel::of_object(env, reply)?.bytes();
    for parcel in [data, reply] {
        env.call::<()>(parcel, "recycle", "()V", ())?;
    }
    Ok(answer)
}
