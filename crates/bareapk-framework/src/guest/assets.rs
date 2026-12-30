//! `AAssetManager`: files in the APKs of the app.

use std::sync::{Arc, OnceLock};

use bareapk_apk::Bytes;
use bareapk_apk::res::AssetKind;
use bareapk_native::{Loan, Thread, user};
use bareapk_os::Os;
use bareapk_os::abi::{MAP_PRIVATE, O_CLOEXEC, PROT_READ, SEEK_CUR, SEEK_END, SEEK_SET};
use bareapk_vm::Peer;
use parking_lot::Mutex;

use super::{Answer, FAILED, Guest, Library, text};
use crate::natives::content::asset_manager::Assets;

/// The unit of a mapping.
const PAGE: u64 = 4096;

/// An `AAsset`.
pub(super) struct Open {
    data: Bytes,
    at: Mutex<usize>,
    /// The file that has the bytes as they are, and where.
    place: Option<(String, u64)>,
    /// The bytes in the memory of a guest with 32 bits, once it has asked for their address.
    lent: OnceLock<Lent>,
}

enum Lent {
    Copy(Loan),
    /// Pages of the file: where they begin, how many bytes they have, and how far into them the asset begins.
    Pages {
        os: Arc<Os>,
        start: usize,
        len: usize,
        skip: usize,
    },
}

impl Lent {
    fn address(&self) -> u64 {
        match self {
            Lent::Copy(loan) => loan.address(),
            Lent::Pages { start, skip, .. } => (start + skip) as u64,
        }
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        if let Lent::Pages { os, start, len, .. } = self {
            // SAFETY: the pages are only for the reader of this asset, which has closed it.
            let _ = unsafe { os.munmap(*start, *len) };
        }
    }
}

/// An `AAssetDir`.
pub(super) struct Folder {
    names: Vec<Loan>,
    next: Mutex<usize>,
}

fn manager(g: &Guest, t: &Thread, name: u64) -> Option<Peer<Assets>> {
    Peer::from_raw_in(&*g.vm()?, g.number_of(t, name))
}

fn from_java(g: &Guest, t: &mut Thread) -> Answer {
    // The second argument is the Java object, whose native object is the manager.
    let handle = t.argument(1);
    let found = g.java(t, |java| match java.object(handle).filter(|r| !r.is_null()) {
        Some(object) => java.env.field::<i64>(object, "mObject"),
        None => Ok(0),
    });
    Ok(g.name_of(t.abi().is_wide(), found.unwrap_or(0)))
}

fn open(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(manager), Some(name)) = (manager(g, t, t.argument(0)), text(t.argument(1))) else {
        return Ok(0);
    };
    let name = format!("assets/{}", name.trim_start_matches('/'));
    // The files are read without the lock, because that can take long.
    let apks = manager.0.lock().apks().to_vec();
    let found = apks.iter().rev().find_map(|apk| Some((apk, apk.open_file(&name).ok()?)));
    let Some((apk, asset)) = found else { return Ok(0) };
    let place = asset.mapped_at.zip(apk.path()).filter(|_| apk.archive().is_some());
    let place = place.map(|(at, path)| (path.to_owned(), at));
    Ok(g.assets.lend(Arc::new(Open { data: asset.data, at: Mutex::new(0), place, lent: OnceLock::new() })))
}

fn open_folder(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(manager), Some(name)) = (manager(g, t, t.argument(0)), text(t.argument(1))) else {
        return Ok(0);
    };
    let all = manager.0.lock().list(name.trim_matches('/'));
    let files = all.into_iter().filter(|(_, kind)| matches!(kind, AssetKind::File));
    let names = files.map_while(|(name, _)| t.process().lend_text(&name).ok()).collect();
    Ok(g.folders.lend(Arc::new(Folder { names, next: Mutex::new(0) })))
}

fn next_name(g: &Guest, t: &mut Thread) -> Answer {
    let Some(folder) = g.folders.get(t.argument(0)) else { return Ok(0) };
    let mut next = folder.next.lock();
    let name = folder.names.get(*next);
    *next += 1;
    Ok(name.map_or(0, Loan::address))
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
    // `off_t` has the size of an address.
    let by = t.argument(1);
    move_to(g, t, if t.abi().is_wide() { by as i64 } else { by as i32 as i64 }, t.argument(2))
}

fn seek_far(g: &Guest, t: &mut Thread) -> Answer {
    let mut from = t.arguments();
    let _asset = from.integer();
    let (Ok(by), Ok(whence)) = (from.long(), from.integer()) else { return Ok(FAILED) };
    move_to(g, t, by as i64, whence)
}

fn move_to(g: &Guest, t: &Thread, by: i64, whence: u64) -> Answer {
    let Some(asset) = g.assets.get(t.argument(0)) else { return Ok(FAILED) };
    let mut at = asset.at.lock();
    let base = match whence as i32 {
        SEEK_SET => 0,
        SEEK_CUR => *at as i64,
        SEEK_END => asset.data.len() as i64,
        _ => return Ok(FAILED),
    };
    match base.checked_add(by).filter(|p| (0..=asset.data.len() as i64).contains(p)) {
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
    let Some(asset) = g.assets.get(t.argument(0)) else { return Ok(0) };
    if t.abi().is_wide() {
        // The bytes stay where they are until the asset is closed.
        return Ok(asset.data.as_ptr() as u64);
    }
    if let Some(known) = asset.lent.get() {
        return Ok(known.address());
    }
    let made = pages(t.os(), &asset).or_else(|| Some(Lent::Copy(t.lend(asset.data.to_vec()).ok()?)));
    Ok(made.map_or(0, |made| asset.lent.get_or_init(|| made).address()))
}

/// The part of the file with the asset, in the address space of the guest.
fn pages(os: &Arc<Os>, asset: &Open) -> Option<Lent> {
    let (path, at) = asset.place.as_ref()?;
    let skip = (at % PAGE) as usize;
    let len = asset.data.len() + skip;
    let fd = os.open(path, O_CLOEXEC, 0).ok()?;
    // SAFETY: a new mapping changes nothing that exists.
    let start = unsafe { os.mmap(0, len, PROT_READ, MAP_PRIVATE, fd, (at - skip as u64) as i64) };
    // The mapping does not need the descriptor.
    let _ = os.close(fd);
    Some(Lent::Pages { os: os.clone(), start: start.ok()?, len, skip })
}

fn descriptor(g: &Guest, t: &mut Thread, is_far: bool) -> Answer {
    let asset = g.assets.get(t.argument(0));
    let Some((path, start)) = asset.as_ref().and_then(|a| a.place.clone()) else { return Ok(FAILED) };
    let Ok(fd) = t.os().open(&path, O_CLOEXEC, 0) else { return Ok(FAILED) };
    let len = asset.map_or(0, |a| a.data.len()) as u64;
    let write = |at, v| if is_far { user::write(at, v) } else { t.write_address(at, v) };
    let written = write(t.argument(1), start).and_then(|()| write(t.argument(2), len));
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
        ("AAsset_seek64", seek_far),
        ("AAsset_getLength", length),
        ("AAsset_getLength64", length),
        ("AAsset_getRemainingLength", remaining),
        ("AAsset_getRemainingLength64", remaining),
        ("AAsset_getBuffer", buffer),
        ("AAsset_isAllocated", |g, t| {
            Ok(g.assets.get(t.argument(0)).is_some_and(|a| a.place.is_none()) as u64)
        }),
        ("AAsset_openFileDescriptor", |g, t| descriptor(g, t, false)),
        ("AAsset_openFileDescriptor64", |g, t| descriptor(g, t, true)),
        ("AAsset_close", |g, t| Ok(g.assets.release(t.argument(0)) as u64)),
    ])
}
