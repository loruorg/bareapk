//! `CameraMetadataNative`: values of cameras as Java code reads and writes them, and the list of cameras for the old interface.

mod old;

use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use crate::camera::data::{Data, kind_of, tag};
use crate::camera::device::{METADATA, Metadata};
use crate::camera;
use crate::natives::os::parcel;
use crate::raw::nothing;
use crate::session::session;

const CAMERA: &str = "android/hardware/Camera";

type M = Peer<Metadata>;

fn tag_of(env: &Env, name: String, _vendor: i64) -> Result<i32, Thrown> {
    let found = tag(&name).map(|tag| tag as i32);
    found.ok_or_else(|| env.throw_argument(&format!("Could not find tag for key '{name}')")))
}

fn type_of(env: &Env, tag: i32, _vendor: i64) -> Result<i32, Thrown> {
    let found = kind_of(tag as u32).map(|kind| kind as i32);
    found.ok_or_else(|| env.throw_argument(&format!("Tag ({tag}) did not have a type")))
}

fn read(env: &Env, tag: i32, data: M) -> Result<Ref, Thrown> {
    let data = data.lock();
    let Some(bytes) = data.bytes(tag as u32) else { return Ok(Ref::NULL) };
    let array = env.new_array::<i8>(bytes.len())?;
    env.elements::<i8>(array)?.write(0, bytemuck::cast_slice(bytes));
    Ok(array)
}

fn write(env: &Env, tag: i32, values: Ref, data: M) -> Result<(), Thrown> {
    let Some(kind) = kind_of(tag as u32) else {
        return Err(env.throw_argument(&format!("Tag ({tag}) did not have a type")));
    };
    let bytes = match values.non_null() {
        Some(values) => Some(bytemuck::cast_slice(&env.read_array::<i8>(values)?).to_vec()),
        None => None,
    };
    if bytes.as_ref().is_some_and(|bytes: &Vec<u8>| bytes.len() % kind.size() != 0) {
        return Err(env.throw_argument("the bytes are no whole number of values"));
    }
    data.lock().put(tag as u32, bytes);
    Ok(())
}

fn swap(_: &Env, one: M, other: M) {
    if one.raw() != other.raw() {
        std::mem::swap(&mut *one.lock(), &mut *other.lock());
    }
}

fn update(_: &Env, to: M, from: M) {
    let from = from.lock().clone();
    to.lock().update(&from);
}

fn to_parcel(env: &Env, parcel: Ref, data: M) -> Result<(), Thrown> {
    let bytes = data.lock().pack();
    parcel::of_object(env, parcel)?.write_bytes(&bytes);
    Ok(())
}

fn from_parcel(env: &Env, parcel: Ref, data: M) -> Result<(), Thrown> {
    let bytes = parcel::of_object(env, parcel)?.read_bytes();
    let read = bytes.and_then(|bytes| Data::unpack(&bytes));
    *data.lock() = read.ok_or_else(|| env.throw_state("the parcel has no values of a camera"))?;
    Ok(())
}

/// `Camera.CameraInfo` of the old interface.
fn info(env: &Env, id: i32, _portrait: bool, out: Ref) -> Result<(), Thrown> {
    let Some(lens) = camera::lens(&session(env), &id.to_string()) else {
        return Err(env.throw("java/lang/RuntimeException", "Unknown camera ID"));
    };
    env.set_field(out, "facing", lens.old_facing())?;
    env.set_field(out, "orientation", lens.orientation)?;
    env.set_field(out, "canDisableShutterSound", true)
}

/// `-EACCES`: no camera lets the app in.
const REFUSED: i32 = -13;

/// Apps with an old minimum version ask for camera 0 before they ask how many there are.
fn info(env: &Env, _number: i32, _to_portrait: bool, _info: Ref) -> Result<(), Thrown> {
    Err(env.throw("java/lang/RuntimeException", "Unknown camera ID"))
}

fn connect(_: &Env, _: Ref, _me: Ref, _number: i32, _package: Ref, _to_portrait: bool, _slow: bool) -> i32 {
    REFUSED
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CAMERA)
        .method("getNumberOfCameras", "()I", |env: &Env| camera::lenses(&session(env)).len() as i32)
        .method("_getCameraInfo", "(IZLandroid/hardware/Camera$CameraInfo;)V", info);
    old::register(reg);
    nothing(reg, "android/hardware/camera2/DngCreator", &[("nativeClassInit", "()V")]);
    // No driver has names of its own for its settings.
    nothing(
        reg,
        METADATA,
        &[("nativeSetupGlobalVendorTagDescriptor", "()I"), ("nativeSetVendorId", "(JJ)V"), ("nativeDump", "(J)V")],
    );
    reg.class(METADATA)
        .method("nativeAllocate", "()J", |env: &Env| Peer::new(env, Metadata::default()))
        .method("nativeAllocateCopy", "(J)J", |env: &Env, other: M| {
            let copy = other.lock().clone();
            Peer::new(env, Mutex::new(copy))
        })
        .method("nativeUpdate", "(JJ)V", update)
        .method("nativeWriteToParcel", "(Landroid/os/Parcel;J)V", to_parcel)
        .method("nativeReadFromParcel", "(Landroid/os/Parcel;J)V", from_parcel)
        .method("nativeSwap", "(JJ)V", swap)
        .method("nativeClose", "(J)V", |_: &Env, data: M| data.free())
        .method("nativeIsEmpty", "(J)Z", |_: &Env, data: M| data.lock().len() == 0)
        .method("nativeGetEntryCount", "(J)I", |_: &Env, data: M| data.lock().len() as i32)
        .method("nativeGetBufferSize", "(J)J", |_: &Env, data: M| data.lock().size() as i64)
        .method("nativeReadValues", "(IJ)[B", read)
        .method("nativeWriteValues", "(I[BJ)V", write)
        .method("nativeGetAllVendorKeys", "(JLjava/lang/Class;)Ljava/util/ArrayList;", |_: &Env, _: i64, _: Ref| Ref::NULL)
        .method("nativeGetTagFromKeyLocal", "(JLjava/lang/String;)I", |env: &Env, _: i64, name: String| tag_of(env, name, 0))
        .method("nativeGetTypeFromTagLocal", "(JI)I", |env: &Env, _: i64, tag: i32| type_of(env, tag, 0))
        .method("nativeGetTagFromKey", "(Ljava/lang/String;J)I", tag_of)
        .method("nativeGetTypeFromTag", "(IJ)I", type_of);
}
