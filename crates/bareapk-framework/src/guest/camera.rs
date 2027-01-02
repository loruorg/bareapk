//! `libcamera2ndk`: the cameras of the phone, what they say about themselves, and who hears that one is free. Java code has the same
//! cameras.

mod device;
mod requests;
mod values;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use bareapk_native::{Loan, Objects, Thread, user};
use bareapk_vm::{Env, Thrown, Vm};
use parking_lot::Mutex;

use super::misc::manager;
use super::worker::Busy;
use super::{Answer, Guest, Library, addresses, text};
use crate::camera::{self, data, request};
use crate::natives::os::looper;
use crate::services::camera::{unwatch, watch};
use crate::session;

/// `ACAMERA_ERROR_*`.
const fn error(number: i64) -> u64 {
    (-10_000 - number) as u64
}
const WRONG: u64 = error(1);
/// Somebody else has the camera.
const GONE: u64 = error(2);
const NO_MEMORY: u64 = error(3);
const NOT_FOUND: u64 = error(4);
const NO_SERVICE: u64 = error(6);
/// The session is closed.
const OVER: u64 = error(7);
const NOT_SHARED: u64 = error(8);
const DENIED: u64 = error(13);

#[derive(Default)]
pub(super) struct Tables {
    /// Lists of names, by the address that the app has.
    lists: Mutex<HashMap<u64, Vec<Loan>>>,
    values: Objects<values::Values>,
    requests: Objects<requests::Request>,
    goals: Objects<requests::Goal>,
    outputs: Objects<requests::Output>,
    containers: Objects<requests::Container>,
    devices: Objects<device::Device>,
    sessions: Objects<device::Session>,
    watches: Mutex<Vec<Arc<Watch>>>,
}

/// An `ACameraManager_AvailabilityCallbacks`: the word, and the functions for a camera that is free and for one that is not.
struct Watch {
    calls: [u64; 3],
    tell: Mutex<Option<Sender<(usize, bool)>>>,
    busy: Busy,
}

impl Tables {
    /// Ends the threads that call functions of the app.
    pub fn close(&self) {
        use crate::services::camera::Owner;
        self.devices.take_all().iter().for_each(|device| device.close());
        for watch in self.watches.lock().drain(..) {
            watch.busy.close();
            *watch.tell.lock() = None;
        }
    }
}

/// Tells the Java side on its main thread. A thread of machine code cannot run Java code without the will of the app.
fn on_main(vm: &Vm, work: impl FnOnce(&Env) -> Result<(), Thrown> + Send + 'static) {
    if let Some(main) = looper::main(vm) {
        main.post(work);
    }
}

/// Gives an `ACameraIdList`: the number of names, and the place of their addresses.
fn list(g: &Guest, t: &mut Thread) -> Answer {
    let session = g.vm().and_then(|vm| session::of(&vm));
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
    let session = g.vm().and_then(|vm| session::of(&vm));
    let lens = session.zip(text(t.argument(1))).and_then(|(session, id)| camera::lens(&session, &id));
    let Some(lens) = lens else { return Ok(WRONG) };
    let (requests, results) = request::keys(&lens);
    let values = values::Values::new(lens.characteristics(&requests, &results));
    let name = g.cameras.values.lend(Arc::new(values));
    Ok(if t.write_address(t.argument(2), name).is_ok() { 0 } else { WRONG })
}

fn tag_of_name(_: &Guest, t: &mut Thread) -> Answer {
    let tag = text(t.argument(2)).and_then(|name| data::tag(&name));
    Ok(tag.map_or(NOT_FOUND, |tag| if user::write(t.argument(3), tag).is_ok() { 0 } else { WRONG }))
}

/// Begins with what is free now, as on a phone.
fn listen(g: &Guest, t: &mut Thread) -> Answer {
    let Ok(calls) = addresses::<3>(t, t.argument(1)) else { return Ok(WRONG) };
    let Some(vm) = g.vm() else { return Ok(NO_SERVICE) };
    if calls[1] == 0 || calls[2] == 0 {
        return Ok(WRONG);
    }
    let (tell, told) = channel::<(usize, bool)>();
    let new = Arc::new(Watch { calls, tell: Mutex::new(Some(tell)), busy: Busy::default() });
    {
        let mut all = g.cameras.watches.lock();
        if all.iter().any(|own| own.calls == calls) {
            return Ok(0);
        }
        all.push(new.clone());
    }
    let own = new.clone();
    let has_started = g.worker(t, "C2N-mgr-looper", move |t| {
        for (number, is_free) in told {
            let Ok(id) = t.process().lend_text(&number.to_string()) else { return };
            let function = own.calls[if is_free { 1 } else { 2 }];
            if own.busy.call(t, function, &[own.calls[0], id.address()]).is_none() {
                return;
            }
        }
    });
    if !has_started {
        g.cameras.watches.lock().retain(|own| !Arc::ptr_eq(own, &new));
        return Ok(NO_SERVICE);
    }
    let key = Arc::as_ptr(&new) as usize;
    watch(&vm, key, move |number, is_free| {
        if let Some(tell) = &*new.tell.lock() {
            // The thread ends only with the app or the watch.
            let _ = tell.send((number, is_free));
        }
    });
    Ok(0)
}

fn forget(g: &Guest, t: &mut Thread) -> Answer {
    let Ok(calls) = addresses::<3>(t, t.argument(1)) else { return Ok(WRONG) };
    let gone: Vec<_> = {
        let mut all = g.cameras.watches.lock();
        all.extract_if(.., |own| own.calls == calls).collect()
    };
    for own in gone {
        if let Some(vm) = g.vm() {
            unwatch(&vm, Arc::as_ptr(&own) as usize);
        }
        *own.tell.lock() = None;
        own.busy.end();
    }
    Ok(0)
}

pub(super) fn register(library: Library) -> Library {
    let library = device::register(requests::register(values::register(library)));
    library.functions(&[
        ("ACameraManager_create", manager),
        ("ACameraManager_delete", |_, _| Ok(0)),
        ("ACameraManager_getCameraIdList", list),
        ("ACameraManager_deleteCameraIdList", delete_list),
        ("ACameraManager_registerAvailabilityCallback", listen),
        ("ACameraManager_unregisterAvailabilityCallback", forget),
        // The functions for free cameras come first, and nobody takes a camera by its priority.
        ("ACameraManager_registerExtendedAvailabilityCallback", listen),
        ("ACameraManager_unregisterExtendedAvailabilityCallback", forget),
        ("ACameraManager_getCameraCharacteristics", characteristics),
        ("ACameraManager_getTagFromName", tag_of_name),
    ])
}
