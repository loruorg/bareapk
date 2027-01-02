//! `ACameraMetadata`, and the values in an `ACaptureRequest`: numbers of a camera with copies in the memory of the guest.

use std::collections::HashMap;

use bareapk_native::{Loan, Thread, user};
use bareapk_vm::Ref;
use parking_lot::Mutex;

use super::{Library, NO_MEMORY, NOT_FOUND, WRONG};
use crate::camera::data::{Data, kind_of};
use crate::camera::device;
use crate::guest::{Answer, Guest};

/// The place of the list of numbers among the arrays. No value has this number.
const LIST: u32 = u32::MAX;

#[derive(Default)]
pub(super) struct Values {
    data: Mutex<Data>,
    arrays: Mutex<HashMap<u32, Loan>>,
}

impl Values {
    pub fn new(data: Data) -> Self {
        Self { data: Mutex::new(data), arrays: Mutex::default() }
    }

    pub fn data(&self) -> Data {
        self.data.lock().clone()
    }

    /// Changes a value or removes it. Arrays that the app has of it are gone, as on a phone.
    pub fn put(&self, tag: u32, bytes: Option<Vec<u8>>) {
        self.data.lock().put(tag, bytes);
        let mut arrays = self.arrays.lock();
        arrays.remove(&tag);
        arrays.remove(&LIST);
    }

    /// The address of an array, which stays as long as the value.
    fn array(&self, t: &Thread, tag: u32, bytes: &[u8]) -> Option<u64> {
        let mut all = self.arrays.lock();
        if let Some(known) = all.get(&tag) {
            return Some(known.address());
        }
        let made = t.lend(bytes.to_vec()).ok()?;
        Some(all.entry(tag).or_insert(made).address())
    }

    /// Fills in an `ACameraMetadata_const_entry`: the number, the type, how many there are, and where they are.
    pub fn entry(&self, t: &Thread, tag: u32, out: u64) -> u64 {
        let data = self.data.lock();
        let Some((bytes, kind)) = data.bytes(tag).zip(kind_of(tag)) else { return NOT_FOUND };
        let Some(place) = self.array(t, tag, bytes) else { return NO_MEMORY };
        let count = (bytes.len() / kind.size()) as u32;
        let at = if t.abi().is_wide() { 16 } else { 12 };
        let written =
            user::write(out, [tag, kind as u32, count]).and_then(|()| t.write_address(out + at, place));
        if written.is_ok() { 0 } else { WRONG }
    }

    /// Writes how many values there are and where the list of their numbers is.
    pub fn tags(&self, t: &Thread, count: u64, list: u64) -> u64 {
        let all = self.data.lock().tags();
        let Some(place) = self.array(t, LIST, bytemuck::cast_slice(&all)) else { return NO_MEMORY };
        let written = user::write(count, all.len() as i32).and_then(|()| t.write_address(list, place));
        if written.is_ok() { 0 } else { WRONG }
    }
}

/// The values behind a `CameraCharacteristics` or a `CaptureResult` of Java code.
fn from_java(g: &Guest, t: &mut Thread) -> Answer {
    let handle = t.argument(1);
    let data = g.java(t, |java| {
        let Some(object) = java.object(handle).filter(|object| !object.is_null()) else { return Ok(None) };
        let field = ["mProperties", "mResults"].into_iter().find(|name| java.env.has_field(object, name));
        match field {
            Some(field) => device::data_of(java.env, java.env.field::<Ref>(object, field)?),
            None => Ok(None),
        }
    });
    Ok(data.flatten().map_or(0, |data| g.cameras.values.lend(Values::new(data).into())))
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ACameraMetadata_getConstEntry", |g, t| {
            let values = g.cameras.values.get(t.argument(0));
            Ok(values.map_or(WRONG, |values| values.entry(t, t.argument(1) as u32, t.argument(2))))
        }),
        ("ACameraMetadata_getAllTags", |g, t| {
            let values = g.cameras.values.get(t.argument(0));
            Ok(values.map_or(WRONG, |values| values.tags(t, t.argument(1), t.argument(2))))
        }),
        ("ACameraMetadata_copy", |g, t| {
            let copy = |values: &Values| g.cameras.values.lend(Values::new(values.data()).into());
            Ok(g.cameras.values.get(t.argument(0)).map_or(0, |values| copy(&values)))
        }),
        ("ACameraMetadata_free", |g, t| Ok(g.cameras.values.release(t.argument(0)) as u64)),
        ("ACameraMetadata_fromCameraMetadata", from_java),
        // No camera is made of others.
        ("ACameraMetadata_isLogicalMultiCamera", |_, _| Ok(0)),
    ])
}
