//! `libcamera2ndk`: the cameras of the phone and what they say about themselves. Java code has the same values.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_native::{Loan, Objects, Thread, user};
use parking_lot::Mutex;

use super::misc::manager;
use super::{Answer, Guest, Library, text};
use crate::camera::data::{Data, kind_of};
use crate::camera::{self, device};

/// `ACAMERA_ERROR_INVALID_PARAMETER`, `ACAMERA_ERROR_NOT_ENOUGH_MEMORY`, `ACAMERA_ERROR_METADATA_NOT_FOUND` and
/// `ACAMERA_ERROR_CAMERA_SERVICE`.
const WRONG: u64 = -10_001i64 as u64;
const NO_MEMORY: u64 = -10_003i64 as u64;
const NOT_FOUND: u64 = -10_004i64 as u64;
const NO_SERVICE: u64 = -10_006i64 as u64;

#[derive(Default)]
pub(super) struct Tables {
    /// Lists of names, by the address that the app has.
    lists: Mutex<HashMap<u64, Vec<Loan>>>,
    values: Objects<Values>,
}

/// An `ACameraMetadata`, with copies of its arrays in the memory of the guest.
struct Values {
    data: Data,
    arrays: Mutex<HashMap<u32, Loan>>,
}

/// Gives an `ACameraIdList`: the number of names, and the place of their addresses.
fn list(g: &Guest, t: &mut Thread) -> Answer {
    let session = g.vm().and_then(|vm| crate::session::of(&vm));
    let count = session.map_or(0, |session| camera::lenses(&session).len());
    let mut loans = Vec::new();
    let mut names = Vec::new();
    for id in 0..count {
        let Ok(name) = t.process().lend_text(&id.to_string()) else { return Ok(NO_MEMORY) };
        names.push(name.address());
        loans.push(name);
    }
    let Ok(all) = t.lend(t.abi().words(&names)) else { return Ok(NO_MEMORY) };
    // The number has the size of an address, because the address behind it begins at a multiple of that.
    let Ok(list) = t.lend(t.abi().words(&[count as u64, all.address()])) else { return Ok(NO_MEMORY) };
    let address = list.address();
    if t.write_address(t.argument(1), address).is_err() {
        return Ok(WRONG);
    }
    loans.extend([all, list]);
    g.cameras.lists.lock().insert(address, loans);
    Ok(0)
}

fn delete_list(g: &Guest, t: &mut Thread) -> Answer {
    g.cameras.lists.lock().remove(&t.argument(0));
    Ok(0)
}

fn characteristics(g: &Guest, t: &mut Thread) -> Answer {
    let session = g.vm().and_then(|vm| crate::session::of(&vm));
    let lens = session.zip(text(t.argument(1))).and_then(|(session, id)| camera::lens(&session, &id));
    let Some(lens) = lens else { return Ok(WRONG) };
    let (requests, results) = device::keys(&lens);
    let data = lens.characteristics(&requests, &results);
    let name = g.cameras.values.lend(Arc::new(Values { data, arrays: Mutex::default() }));
    Ok(if t.write_address(t.argument(2), name).is_ok() { 0 } else { WRONG })
}

/// The address of an array of a value, which stays as long as the value.
fn array(t: &Thread, values: &Values, tag: u32, bytes: &[u8]) -> Option<u64> {
    let mut all = values.arrays.lock();
    if let Some(known) = all.get(&tag) {
        return Some(known.address());
    }
    let made = t.lend(bytes.to_vec()).ok()?;
    Some(all.entry(tag).or_insert(made).address())
}

/// Fills in an `ACameraMetadata_const_entry`: the number, the type, how many there are, and where they are.
fn entry(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(values), tag, out) = (g.cameras.values.get(t.argument(0)), t.argument(1) as u32, t.argument(2))
    else {
        return Ok(WRONG);
    };
    let Some((bytes, kind)) = values.data.bytes(tag).zip(kind_of(tag)) else { return Ok(NOT_FOUND) };
    let Some(place) = array(t, &values, tag, bytes) else { return Ok(NO_MEMORY) };
    let count = (bytes.len() / kind.size()) as u32;
    let data = if t.abi().is_wide() { 16 } else { 12 };
    let written =
        user::write(out, [tag, kind as u32, count]).and_then(|()| t.write_address(out + data, place));
    Ok(if written.is_ok() { 0 } else { WRONG })
}

fn tags(g: &Guest, t: &mut Thread) -> Answer {
    /// No value has this number.
    const LIST: u32 = u32::MAX;
    let Some(values) = g.cameras.values.get(t.argument(0)) else { return Ok(WRONG) };
    let all = values.data.tags();
    let Some(place) = array(t, &values, LIST, bytemuck::cast_slice(&all)) else { return Ok(NO_MEMORY) };
    let written =
        user::write(t.argument(1), all.len() as i32).and_then(|()| t.write_address(t.argument(2), place));
    Ok(if written.is_ok() { 0 } else { WRONG })
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ACameraManager_create", manager),
        ("ACameraManager_delete", |_, _| Ok(0)),
        ("ACameraManager_getCameraIdList", list),
        ("ACameraManager_deleteCameraIdList", delete_list),
        // No camera comes or goes.
        ("ACameraManager_registerAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_unregisterAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_registerExtendedAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_unregisterExtendedAvailabilityCallback", |_, _| Ok(0)),
        ("ACameraManager_getCameraCharacteristics", characteristics),
        ("ACameraMetadata_getConstEntry", entry),
        ("ACameraMetadata_getAllTags", tags),
        ("ACameraMetadata_copy", |g, t| {
            let copy = |values: Arc<Values>| {
                let data = values.data.clone();
                g.cameras.values.lend(Arc::new(Values { data, arrays: Mutex::default() }))
            };
            Ok(g.cameras.values.get(t.argument(0)).map_or(0, copy))
        }),
        ("ACameraMetadata_free", |g, t| Ok(g.cameras.values.release(t.argument(0)) as u64)),
        ("ACameraManager_openCamera", |_, t| {
            t.process().note_missing("ACameraManager_openCamera".to_owned());
            Ok(NO_SERVICE)
        }),
    ])
}
