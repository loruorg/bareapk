//! `AAssetManager`: files in the APKs of the app.

use std::sync::Arc;

use bareapk_apk::Bytes;
use bareapk_apk::res::AssetKind;
use bareapk_native::{Thread, user};
use bareapk_os::abi::{O_CLOEXEC, SEEK_CUR, SEEK_END, SEEK_SET};
use bareapk_vm::Peer;
use parking_lot::Mutex;

use super::{Answer, FAILED, Guest, Library, text};
use crate::natives::content::asset_manager::Assets;

/// An `AAsset`.
pub(super) struct Open {
    data: Bytes,
    at: Mutex<usize>,
    /// The file that has the bytes as they are, and where.
    place: Option<(String, u64)>,
}

/// An `AAssetDir`.
pub(super) struct Folder {
    /// Names that end in zero, because the caller gets their addresses.
    names: Vec<Box<[u8]>>,
    next: Mutex<usize>,
}

fn manager(g: &Guest, name: u64) -> Option<Peer<Assets>> {
    Peer::from_raw_in(&*g.vm()?, name as i64)
}

fn from_java(g: &Guest, t: &mut Thread) -> Answer {
    // The second argument is the Java object, whose native object is the manager.
    let handle = t.argument(1);
    let found = g.java(t, |java| match java.object(handle).filter(|r| !r.is_null()) {
        Some(object) => java.env.field::<i64>(object, "mObject"),
        None => Ok(0),
    });
    Ok(found.unwrap_or(0) as u64)
}

fn open(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(manager), Some(name)) = (manager(g, t.argument(0)), text(t.argument(1))) else { return Ok(0) };
    let name = format!("assets/{}", name.trim_start_matches('/'));
    // The files are read without the lock, because that can take long.
    let apks = manager.0.lock().apks().to_vec();
    let found = apks.iter().rev().find_map(|apk| Some((apk, apk.open_file(&name).ok()?)));
    let Some((apk, asset)) = found else { return Ok(0) };
    let place = asset.mapped_at.zip(apk.path()).filter(|_| apk.archive().is_some());
    let place = place.map(|(at, path)| (path.to_owned(), at));
    Ok(g.assets.lend(Arc::new(Open { data: asset.data, at: Mutex::new(0), place })))
}

fn open_folder(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(manager), Some(name)) = (manager(g, t.argument(0)), text(t.argument(1))) else { return Ok(0) };
    let folder = format!("assets/{name}");
    let all = manager.0.lock().list(folder.trim_end_matches('/'));
    let files = all.into_iter().filter(|(_, kind)| matches!(kind, AssetKind::File));
    let names = files.map(|(name, _)| [name.as_bytes(), &[0]].concat().into()).collect();
    Ok(g.folders.lend(Arc::new(Folder { names, next: Mutex::new(0) })))
}

fn next_name(g: &Guest, t: &mut Thread) -> Answer {
    let Some(folder) = g.folders.get(t.argument(0)) else { return Ok(0) };
    let mut next = folder.next.lock();
    let name = folder.names.get(*next);
    *next += 1;
    Ok(name.map_or(0, |n| n.as_ptr() as u64))
}

fn rewind(g: &Guest, t: &mut Thread) -> Answer {
    if let Some(folder) = g.folders.get(t.argument(0)) {
        *folder.next.lock() = 0;
    }
    Ok(0)
}

fn read(g: &Guest, t: &mut Thread) -> Answer {
    let Some(asset) = g.assets.get(t.argument(0)) else { return Ok(FAILED) };
    let mut at = asset.at.lock();
    let rest = &asset.data[(*at).min(asset.data.len())..];
    let count = rest.len().min(t.argument(2) as usize);
    if user::write_bytes(t.argument(1), &rest[..count]).is_err() {
        return Ok(FAILED);
    }
    *at += count;
    Ok(count as u64)
}

fn seek(g: &Guest, t: &mut Thread) -> Answer {
    let Some(asset) = g.assets.get(t.argument(0)) else { return Ok(FAILED) };
    let mut at = asset.at.lock();
    let base = match t.argument(2) as i32 {
        SEEK_SET => 0,
        SEEK_CUR => *at as i64,
        SEEK_END => asset.data.len() as i64,
        _ => return Ok(FAILED),
    };
    match base.checked_add(t.argument(1) as i64).filter(|p| (0..=asset.data.len() as i64).contains(p)) {
        Some(p) => {
            *at = p as usize;
            Ok(p as u64)
        }
        None => Ok(FAILED),
    }
}

fn length(g: &Guest, t: &mut Thread) -> Answer {
    Ok(g.assets.get(t.argument(0)).map_or(0, |a| a.data.len() as u64))
}

fn remaining(g: &Guest, t: &mut Thread) -> Answer {
    Ok(g.assets.get(t.argument(0)).map_or(0, |a| (a.data.len() - *a.at.lock()) as u64))
}

fn buffer(g: &Guest, t: &mut Thread) -> Answer {
    // The bytes stay where they are until the asset is closed.
    Ok(g.assets.get(t.argument(0)).map_or(0, |a| a.data.as_ptr() as u64))
}

fn descriptor(g: &Guest, t: &mut Thread) -> Answer {
    let asset = g.assets.get(t.argument(0));
    let Some((path, start)) = asset.as_ref().and_then(|a| a.place.clone()) else { return Ok(FAILED) };
    let Ok(fd) = t.os().open(&path, O_CLOEXEC, 0) else { return Ok(FAILED) };
    let len = asset.map_or(0, |a| a.data.len()) as u64;
    let written = user::write(t.argument(1), start).and_then(|()| user::write(t.argument(2), len));
    if written.is_err() {
        // Nobody knows the descriptor yet.
        let _ = t.os().close(fd);
        return Ok(FAILED);
    }
    Ok(fd as u64)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AAssetManager_fromJava", from_java),
        ("AAssetManager_open", open),
        ("AAssetManager_openDir", open_folder),
        ("AAssetDir_getNextFileName", next_name),
        ("AAssetDir_rewind", rewind),
        ("AAssetDir_close", |g, t| Ok(g.folders.release(t.argument(0)) as u64)),
        ("AAsset_read", read),
        ("AAsset_seek", seek),
        ("AAsset_seek64", seek),
        ("AAsset_getLength", length),
        ("AAsset_getLength64", length),
        ("AAsset_getRemainingLength", remaining),
        ("AAsset_getRemainingLength64", remaining),
        ("AAsset_getBuffer", buffer),
        ("AAsset_isAllocated", |g, t| {
            Ok(g.assets.get(t.argument(0)).is_some_and(|a| a.place.is_none()) as u64)
        }),
        ("AAsset_openFileDescriptor", descriptor),
        ("AAsset_openFileDescriptor64", descriptor),
        ("AAsset_close", |g, t| Ok(g.assets.release(t.argument(0)) as u64)),
    ])
}
