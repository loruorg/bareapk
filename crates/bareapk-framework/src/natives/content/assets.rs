//! Open files of an `AssetManager`.

use bareapk_apk::res::{ApkAssets, Asset};
use bareapk_os::abi::O_CLOEXEC;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use bytes::Bytes;
use parking_lot::Mutex;
use std::sync::Arc;

use super::asset_manager::{Assets, cookie};
use super::io_error;
use super::xml::Block;

/// The Rust side of an `AssetInputStream`.
struct Stream {
    data: Bytes,
    at: Mutex<usize>,
    /// The file belongs to the platform.
    is_system: bool,
}

type A = Peer<Assets>;

/// All bytes of an open asset, wherever its reader is now.
pub(crate) fn bytes_of(env: &Env, stream: i64) -> Option<Bytes> {
    Peer::<Stream>::from_raw(env, stream).map(|s| s.data.clone())
}

/// If an open asset comes from the resources of the platform, whose files are known to be good.
pub(crate) fn is_system(env: &Env, stream: i64) -> bool {
    Peer::<Stream>::from_raw(env, stream).is_some_and(|s| s.is_system)
}

/// Finds a file. `java_cookie` 0 searches all APKs.
fn find(
    env: &Env,
    assets: &Assets,
    java_cookie: i32,
    name: &str,
) -> Result<(u32, Asset, Arc<ApkAssets>), Thrown> {
    // Opening can unpack a large file, so other threads must not wait for the lock.
    let apks = assets.0.lock().apks().to_vec();
    let one = |n: usize| Some((n as u32, apks.get(n)?.clone()));
    let search = || match cookie(java_cookie) {
        Some(only) => {
            let (n, apk) = one(only as usize).ok_or_else(|| bareapk_apk::Error::not_found("asset", name))?;
            let found = apk.open_file(name);
            // A name with the number of its APK comes from a table, so only a small platform can lack the file.
            if apk.usage().system && found.as_ref().is_err_and(bareapk_apk::Error::is_not_found) {
                env.vm().note_missing(&format!("file of the platform {name}"));
            }
            found.map(|asset| (n, asset, apk))
        }
        None => {
            for (n, apk) in (0..apks.len()).rev().filter_map(one) {
                match apk.open_file(name) {
                    Ok(asset) => return Ok((n, asset, apk)),
                    Err(error) if error.is_not_found() => {}
                    Err(error) => return Err(error),
                }
            }
            Err(bareapk_apk::Error::not_found("asset", name))
        }
    };
    env.blocking(search).map_err(|error| io_error(env, &error, name))
}

fn stream(env: &Env, asset: Asset, apk: &ApkAssets) -> Peer<Stream> {
    Peer::new(env, Stream { data: asset.data, at: Mutex::new(0), is_system: apk.usage().system })
}

fn open_asset(env: &Env, assets: A, name: String, _mode: i32) -> Result<Peer<Stream>, Thrown> {
    let (_, asset, apk) =
        find(env, &assets, 0, &format!("assets/{name}")).map_err(|t| rename(env, t, &name))?;
    Ok(stream(env, asset, &apk))
}

/// Apps see the name that they asked for, without the folder in the APK.
fn rename(env: &Env, thrown: Thrown, name: &str) -> Thrown {
    let exception = env.catch(thrown);
    let missing =
        env.find_class("java/io/FileNotFoundException").map(|class| env.is_instance(exception, class));
    match missing {
        Ok(true) => env.throw("java/io/FileNotFoundException", name),
        Ok(false) => env.throw_object(exception),
        Err(thrown) => thrown,
    }
}

fn open_file(env: &Env, assets: A, cookie: i32, name: String, _mode: i32) -> Result<Peer<Stream>, Thrown> {
    find(env, &assets, cookie, &name).map(|(_, asset, apk)| stream(env, asset, &apk))
}

/// Opens the APK itself and tells where in it the file is.
fn descriptor(env: &Env, asset: &Asset, apk: &ApkAssets, name: &str, out: Ref) -> Result<Ref, Thrown> {
    let fail = || {
        let text = "This file can not be opened as a file descriptor; it is probably compressed";
        env.throw("java/io/FileNotFoundException", text)
    };
    let start = asset.mapped_at.ok_or_else(fail)?;
    let path = apk.path().ok_or_else(fail)?;
    let path = if apk.archive().is_some() { path.to_owned() } else { format!("{path}/{name}") };
    let fd = env.disk(|os| os.open(&path, O_CLOEXEC, 0)).map_err(|_| fail())?;
    let offsets = env.elements::<i64>(out)?;
    if offsets.len() < 2 {
        return Err(env.throw_argument("the array for the offsets is too small"));
    }
    offsets.write(0, &[start as i64, asset.data.len() as i64]);
    let object = crate::natives::os::parcel::new_descriptor(env, fd)?;
    env.new_object("android/os/ParcelFileDescriptor", "(Ljava/io/FileDescriptor;)V", (object,))
}

fn open_asset_fd(env: &Env, assets: A, name: String, out: Ref) -> Result<Ref, Thrown> {
    let full = format!("assets/{name}");
    let (_, asset, apk) = find(env, &assets, 0, &full).map_err(|t| rename(env, t, &name))?;
    descriptor(env, &asset, &apk, &full, out)
}

fn open_file_fd(env: &Env, assets: A, cookie: i32, name: String, out: Ref) -> Result<Ref, Thrown> {
    let (_, asset, apk) = find(env, &assets, cookie, &name)?;
    descriptor(env, &asset, &apk, &name, out)
}

fn open_xml(env: &Env, assets: A, java_cookie: i32, name: String) -> Result<Peer<Block>, Thrown> {
    let (cookie, asset, _) = find(env, &assets, java_cookie, &name)?;
    let refs = assets.0.lock().refs(cookie);
    match Block::new(asset.data, refs) {
        Ok(block) => Ok(Peer::new(env, block)),
        Err(error) => {
            let text = format!("Corrupt XML binary file {name}: {error}");
            Err(env.throw("java/io/FileNotFoundException", &text))
        }
    }
}

fn list(env: &Env, assets: A, folder: String) -> Result<Ref, Thrown> {
    let names: Vec<String> = assets.0.lock().list(&folder).into_keys().collect();
    env.new_string_array(&names)
}

fn read(env: &Env, stream: Peer<Stream>, array: Ref, offset: i32, len: i32) -> Result<i32, Thrown> {
    if len == 0 {
        return Ok(0);
    }
    let out = env.array_range::<i8>(array, offset, len)?;
    let mut at = stream.at.lock();
    let rest = &stream.data[(*at).min(stream.data.len())..];
    let part = &rest[..rest.len().min(out.len())];
    if part.is_empty() {
        return Ok(-1);
    }
    // SAFETY: `i8` and `u8` have the same layout, and the length is that of `part`.
    let signed = unsafe { std::slice::from_raw_parts(part.as_ptr().cast::<i8>(), part.len()) };
    out.write(0, signed);
    *at += part.len();
    Ok(part.len() as i32)
}

fn read_byte(_: &Env, stream: Peer<Stream>) -> i32 {
    let mut at = stream.at.lock();
    match stream.data.get(*at) {
        Some(byte) => {
            *at += 1;
            i32::from(*byte)
        }
        None => -1,
    }
}

/// `whence` is negative for the start, 0 for the present position and positive for the end.
fn seek(_: &Env, stream: Peer<Stream>, offset: i64, whence: i32) -> i64 {
    let mut at = stream.at.lock();
    let base = match whence {
        ..0 => 0,
        0 => *at as i64,
        1.. => stream.data.len() as i64,
    };
    match base.checked_add(offset).filter(|to| (0..=stream.data.len() as i64).contains(to)) {
        Some(to) => {
            *at = to as usize;
            to
        }
        None => -1,
    }
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/content/res/AssetManager")
        .method("nativeList", "(JLjava/lang/String;)[Ljava/lang/String;", list)
        .method("nativeOpenAsset", "(JLjava/lang/String;I)J", open_asset)
        .method("nativeOpenNonAsset", "(JILjava/lang/String;I)J", open_file)
        .method(
            "nativeOpenAssetFd",
            "(JLjava/lang/String;[J)Landroid/os/ParcelFileDescriptor;",
            open_asset_fd,
        )
        .method(
            "nativeOpenNonAssetFd",
            "(JILjava/lang/String;[J)Landroid/os/ParcelFileDescriptor;",
            open_file_fd,
        )
        .method("nativeOpenXmlAsset", "(JILjava/lang/String;)J", open_xml)
        .method("nativeAssetDestroy", "(J)V", |_: &Env, stream: Peer<Stream>| stream.free())
        .method("nativeAssetReadChar", "(J)I", read_byte)
        .method("nativeAssetRead", "(J[BII)I", read)
        .method("nativeAssetSeek", "(JJI)J", seek)
        .method("nativeAssetGetLength", "(J)J", |_: &Env, stream: Peer<Stream>| stream.data.len() as i64)
        .method("nativeAssetGetRemainingLength", "(J)J", |_: &Env, stream: Peer<Stream>| {
            stream.data.len() as i64 - *stream.at.lock() as i64
        });
}
