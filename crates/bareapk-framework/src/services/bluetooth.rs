//! Bluetooth of the phone that the option `device` describes: if it is on, its name, and what is paired with it. Nothing else is
//! near, so a search finds nothing and no connection comes up.

mod low_energy;

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_control::phone::{Change, Paired, PairedKind};
use bareapk_vm::{Env, Global, Invocation, Ref, Service, Thrown, Value};
use parking_lot::Mutex;
use serde_json::json;

use super::activity::broadcasts::{self, broadcasts, put_int};
use super::{Context, Entry, alarm};
use crate::java;
use crate::phone::bluetooth::exists_in;
use crate::session::{Session, session};

/// The service in the list of the phone. All others come from it.
pub(super) const NAME: &str = "bluetooth_manager";
static ADAPTER: Entry =
    Entry { name: "bluetooth_adapter", interface: "android/bluetooth/IBluetooth", make: Some(adapter) };
/// `BluetoothProfile.HEADSET` and the others that an app can ask for, each with the interface behind it.
static PROFILES: [(i32, Entry); 7] = [
    (1, of_profile("bluetooth_headset", "android/bluetooth/IBluetoothHeadset")),
    (2, of_profile("bluetooth_a2dp", "android/bluetooth/IBluetoothA2dp")),
    (4, of_profile("bluetooth_hid_host", "android/bluetooth/IBluetoothHidHost")),
    (5, of_profile("bluetooth_pan", "android/bluetooth/IBluetoothPan")),
    (19, of_profile("bluetooth_hid_device", "android/bluetooth/IBluetoothHidDevice")),
    (21, of_profile("bluetooth_hearing_aid", "android/bluetooth/IBluetoothHearingAid")),
    (22, of_profile("bluetooth_le_audio", "android/bluetooth/IBluetoothLeAudio")),
];

const fn of_profile(name: &'static str, interface: &'static str) -> Entry {
    Entry { name, interface, make: Some(profile) }
}

/// `BluetoothAdapter.STATE_*`.
const OFF: i32 = 10;
const TURNING_ON: i32 = 11;
const ON: i32 = 12;
const TURNING_OFF: i32 = 13;
/// `BluetoothAdapter.SCAN_MODE_*`.
const SCAN_MODE_NONE: i32 = 20;
const SCAN_MODE_CONNECTABLE: i32 = 21;
/// `BluetoothDevice.BOND_*`.
const NOT_PAIRED: i32 = 10;
const PAIRED: i32 = 12;
/// What an app gets in place of the address of the phone.
const HIDDEN: &str = "02:00:00:00:00:00";
/// How long a phone looks for others.
const SEARCH_MS: i64 = 12_000;
/// Since this version an app has to ask a person for what it does with Bluetooth, and cannot switch it after the other one.
const S: i32 = 31;
const TIRAMISU: i32 = 33;

type Own = Arc<Session>;

#[derive(Default)]
struct State {
    /// The number of searches so far, and if one runs.
    searches: u64,
    is_searching: bool,
    /// `IBluetoothStateChangeCallback`.
    watchers: Vec<Arc<Global>>,
}

#[derive(Default)]
struct Hub(Mutex<State>);

fn state_of(phone: &Phone) -> i32 {
    if exists_in(phone) && phone.bluetooth.is_on.unwrap_or(true) { ON } else { OFF }
}

fn state(session: &Session) -> i32 {
    state_of(&session.device.phone())
}

/// Gives a value to the one who waits for it.
fn answer(env: &Env, to: Ref, value: Ref) -> Result<(), Thrown> {
    env.call(to, "send", "(Ljava/lang/Object;)V", (value,))
}

fn answer_int(env: &Env, to: Ref, value: i32) -> Result<(), Thrown> {
    let value = env.call_static("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", (value,))?;
    answer(env, to, value)
}

fn answer_bool(env: &Env, to: Ref, value: bool) -> Result<(), Thrown> {
    let value = env.call_static("java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", (value,))?;
    answer(env, to, value)
}

/// What methods without code of their own answer. Who waits gets null, and the platform has a value for that.
fn nobody(env: &Env, call: &Invocation<'_>) -> Result<Value, Thrown> {
    if !call.method().descriptor().ends_with("SynchronousResultReceiver;)V") {
        return java::empty(env, call);
    }
    let to = call.get::<Ref>(env, call.len() - 1)?;
    answer(env, to, Ref::NULL).map(|()| Value::zero(b'V'))
}

/// The same for methods that a phone with nothing near answers so. They differ in what comes before the one who waits.
mod quiet {
    use super::*;

    pub fn plain(_: &Own, env: &Env, to: Ref) -> Result<(), Thrown> {
        answer(env, to, Ref::NULL)
    }

    pub fn of_app(_: &Own, env: &Env, _app: Ref, to: Ref) -> Result<(), Thrown> {
        answer(env, to, Ref::NULL)
    }

    pub fn of_object(_: &Own, env: &Env, _object: Ref, _app: Ref, to: Ref) -> Result<(), Thrown> {
        answer(env, to, Ref::NULL)
    }

    pub fn of_number(_: &Own, env: &Env, _number: i32, _app: Ref, to: Ref) -> Result<(), Thrown> {
        answer(env, to, Ref::NULL)
    }
}

/// Refuses an app that may not do this with Bluetooth. `name` is the newer permission, and an older app has the older one.
fn check(env: &Env, session: &Session, name: &str, method: &str) -> Result<(), Thrown> {
    let name = if session.app.manifest.target_sdk >= S { name } else { "BLUETOOTH" };
    let permission = format!("android.permission.{name}");
    if session.may(&permission) {
        return Ok(());
    }
    let text = format!("Need {permission} permission for {}: {method}", session.app.package());
    Err(env.throw("java/lang/SecurityException", &text))
}

const CONNECT: &str = "BLUETOOTH_CONNECT";
const SCAN: &str = "BLUETOOTH_SCAN";

fn name(env: &Env, session: &Session) -> String {
    let phone = session.device.phone();
    let given = phone.identity.name.clone().or_else(|| phone.identity.model.clone());
    given.or_else(|| env.vm().os().property("ro.product.model")).unwrap_or_default()
}

/// The platform knows addresses with capital letters only.
fn address(paired: &Paired) -> String {
    paired.address.as_deref().unwrap_or_default().to_ascii_uppercase()
}

fn paired(session: &Session) -> Vec<Paired> {
    session.device.phone().bluetooth.paired.clone().unwrap_or_default()
}

/// What is known of a `BluetoothDevice`.
fn known(env: &Env, session: &Session, device: Ref) -> Result<Option<Paired>, Thrown> {
    let text = java::string(env, env.call(device, "getAddress", "()Ljava/lang/String;", ())?)?;
    Ok(paired(session).into_iter().find(|one| Some(address(one)) == text))
}

fn device(env: &Env, paired: &Paired) -> Result<Ref, Thrown> {
    let address = env.new_string(&address(paired))?;
    env.new_object("android/bluetooth/BluetoothDevice", "(Ljava/lang/String;)V", (address,))
}

/// The number that a device says about itself, as `BluetoothClass` reads it.
fn class_of(kind: PairedKind) -> i32 {
    match kind {
        PairedKind::Headset => 0x24_0404,
        PairedKind::Speaker => 0x24_0414,
        PairedKind::Watch => 0x00_0704,
        PairedKind::Car => 0x24_0420,
        PairedKind::Computer => 0x2a_010c,
        PairedKind::Phone => 0x5a_020c,
        PairedKind::Keyboard => 0x00_2540,
        PairedKind::Other => 0x00_1f00,
    }
}

/// `BluetoothDevice.DEVICE_TYPE_CLASSIC` or `DEVICE_TYPE_DUAL`.
fn type_of(kind: PairedKind) -> i32 {
    if kind == PairedKind::Watch { 3 } else { 1 }
}

fn kind_of(paired: &Paired) -> PairedKind {
    paired.kind.unwrap_or(PairedKind::Other)
}

/// A value of a paired device, or null for a strange one.
fn about(
    env: &Env,
    own: &Own,
    (device, to): (Ref, Ref),
    method: &str,
    value: fn(&Paired) -> i32,
) -> Result<(), Thrown> {
    check(env, own, CONNECT, method)?;
    match known(env, own, device)? {
        Some(paired) => answer_int(env, to, value(&paired)),
        None => answer(env, to, Ref::NULL),
    }
}

fn name_of(env: &Env, own: &Own, device: Ref, to: Ref) -> Result<(), Thrown> {
    check(env, own, CONNECT, "getRemoteName")?;
    let name = known(env, own, device)?.and_then(|paired| paired.name);
    answer(env, to, java::text(env, name.as_deref())?)
}

fn tell_search(env: &Env, word: &str) -> Result<(), Thrown> {
    broadcasts(env).send_system(
        env,
        &format!("android.bluetooth.adapter.action.DISCOVERY_{word}"),
        |_| Ok(()),
    )
}

fn start_search(env: &Env, own: &Own) -> Result<bool, Thrown> {
    check(env, own, SCAN, "startDiscovery")?;
    if state(own) != ON {
        return Ok(false);
    }
    let turn = {
        let hub = env.vm().extension::<Hub>();
        let mut hub = hub.0.lock();
        if std::mem::replace(&mut hub.is_searching, true) {
            return Ok(true);
        }
        hub.searches += 1;
        hub.searches
    };
    tell_search(env, "STARTED")?;
    alarm::after(env, SEARCH_MS, move |env| end_search(env, Some(turn)));
    Ok(true)
}

/// Ends the search with this number, or the one that runs.
fn end_search(env: &Env, turn: Option<u64>) -> Result<(), Thrown> {
    {
        let hub = env.vm().extension::<Hub>();
        let mut hub = hub.0.lock();
        if !hub.is_searching || turn.is_some_and(|turn| turn != hub.searches) {
            return Ok(());
        }
        hub.is_searching = false;
    }
    tell_search(env, "FINISHED")
}

fn adapter(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let mut service = context.service(context.session.clone()).otherwise(nobody);
    for name in [
        "getAdapterConnectionState",
        "getLeMaximumAdvertisingDataLength",
        "isActivityAndEnergyReportingSupported",
        "isLe2MPhySupported",
        "isLeAudioBroadcastAssistantSupported",
        "isLeAudioBroadcastSourceSupported",
        "isLeAudioSupported",
        "isLeCodedPhySupported",
        "isLeExtendedAdvertisingSupported",
        "isLePeriodicAdvertisingSupported",
        "isMultiAdvertisementSupported",
        "isOffloadedFilteringSupported",
        "isOffloadedScanBatchingSupported",
    ] {
        service = service.method(name, quiet::plain);
    }
    for name in [
        "getDiscoveryEndMillis",
        "getMaxConnectedAudioDevices",
        "getMostRecentlyConnectedDevices",
        "getSupportedProfiles",
        "getUuids",
    ] {
        service = service.method(name, quiet::of_app);
    }
    for name in
        ["cancelBondProcess", "getBatteryLevel", "getConnectionState", "getRemoteUuids", "registerCallback"]
    {
        service = service.method(name, quiet::of_object);
    }
    for name in ["getActiveDevices", "getProfileConnectionState"] {
        service = service.method(name, quiet::of_number);
    }
    service
        .method("getState", |s: &Own, env: &Env, to: Ref| answer_int(env, to, state(s)))
        .method("getName", |s: &Own, env: &Env, _app: Ref, to: Ref| {
            check(env, s, CONNECT, "getName")?;
            answer(env, to, env.new_string(&name(env, s))?)
        })
        .method("getAddress", |s: &Own, env: &Env, _app: Ref, to: Ref| {
            check(env, s, CONNECT, "getAddress")?;
            answer(env, to, env.new_string(HIDDEN)?)
        })
        .method("getBondedDevices", |s: &Own, env: &Env, _app: Ref, to: Ref| {
            check(env, s, CONNECT, "getBondedDevices")?;
            answer(env, to, java::list(env, paired(s), |one| device(env, &one))?)
        })
        .method("getBondState", |s: &Own, env: &Env, device: Ref, _app: Ref, to: Ref| {
            check(env, s, CONNECT, "getBondState")?;
            let is_paired = known(env, s, device)?.is_some();
            answer_int(env, to, if is_paired { PAIRED } else { NOT_PAIRED })
        })
        .method("getRemoteName", |s: &Own, env: &Env, device: Ref, _app: Ref, to: Ref| {
            name_of(env, s, device, to)
        })
        .method("getRemoteAlias", |s: &Own, env: &Env, device: Ref, _app: Ref, to: Ref| {
            name_of(env, s, device, to)
        })
        .method("getRemoteClass", |s: &Own, env: &Env, device: Ref, _app: Ref, to: Ref| {
            about(env, s, (device, to), "getRemoteClass", |paired| class_of(kind_of(paired)))
        })
        .method("getRemoteType", |s: &Own, env: &Env, device: Ref, _app: Ref, to: Ref| {
            about(env, s, (device, to), "getRemoteType", |paired| type_of(kind_of(paired)))
        })
        .method("getScanMode", |s: &Own, env: &Env, _app: Ref, to: Ref| {
            check(env, s, SCAN, "getScanMode")?;
            answer_int(env, to, if state(s) == ON { SCAN_MODE_CONNECTABLE } else { SCAN_MODE_NONE })
        })
        .method("isDiscovering", |s: &Own, env: &Env, _app: Ref, to: Ref| {
            check(env, s, SCAN, "isDiscovering")?;
            let is_searching = env.vm().extension::<Hub>().0.lock().is_searching;
            answer_bool(env, to, is_searching)
        })
        .method("startDiscovery", |s: &Own, env: &Env, _app: Ref, to: Ref| {
            let starts = start_search(env, s)?;
            answer_bool(env, to, starts)
        })
        .method("cancelDiscovery", |s: &Own, env: &Env, _app: Ref, to: Ref| {
            check(env, s, SCAN, "cancelDiscovery")?;
            end_search(env, None)?;
            answer_bool(env, to, state(s) == ON)
        })
        .method("fetchRemoteUuids", |_: &Own, env: &Env, _device: Ref, _way: i32, _app: Ref, to: Ref| {
            answer(env, to, Ref::NULL)
        })
        // Without it, a socket says that it cannot connect.
        .method("getSocketManager", |_: &Own, _: &Env| Ref::NULL)
        .method("isLogRedactionEnabled", |_: &Own, _: &Env| true)
        .build(env)
}

/// What an app gets for headsets, speakers and the like. None of them is connected.
fn profile(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let service = context.service(context.session.clone()).otherwise(nobody);
    service
        .method("getConnectedDevices", quiet::of_app)
        .method("getConnectionState", quiet::of_object)
        .method("getDevicesMatchingConnectionStates", quiet::of_object)
        .build(env)
}

fn connect_profile(env: &Env, own: &Own, number: i32, connection: Ref) -> bool {
    let Some((_, entry)) = PROFILES.iter().find(|(own, _)| *own == number).filter(|_| state(own) == ON)
    else {
        return false;
    };
    let connection = Arc::new(env.global(connection));
    // A phone tells it after the method has returned.
    alarm::after(env, 0, move |env| {
        let service = super::of(env, entry)?;
        let (package, class) =
            (env.new_string("com.android.bluetooth")?, env.new_string(&entry.name.replace('_', "."))?);
        let name = env.new_object(
            "android/content/ComponentName",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            (package, class),
        )?;
        let types = "(Landroid/content/ComponentName;Landroid/os/IBinder;)V";
        env.call(connection.get(env), "onServiceConnected", types, (name, service))
    });
    true
}

/// Switches Bluetooth for an app that may still do that.
fn switch(env: &Env, own: &Own, is_on: bool) -> Result<bool, Thrown> {
    check(env, own, CONNECT, if is_on { "enable" } else { "disable" })?;
    Ok(own.app.manifest.target_sdk < TIRAMISU && set(env, own, is_on))
}

pub(crate) fn is_on(session: &Session) -> bool {
    state(session) == ON
}

/// Switches it, and tells everybody in a moment. It gives false when the phone refuses.
pub(crate) fn set(env: &Env, session: &Session, is_on: bool) -> bool {
    let Ok(change) = session.device.change_phone(&json!({ "bluetooth": { "is_on": is_on } })) else {
        return false;
    };
    alarm::after(env, 0, move |env| {
        crate::phone::heard(env, &change)?;
        crate::phone::announce(env, &change)
    });
    true
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let service: Service<Own> = context.service(context.session.clone()).otherwise(nobody);
    service
        .method("registerAdapter", |_: &Own, env: &Env, _callback: Ref| super::of(env, &ADAPTER))
        .method("unregisterAdapter", |_: &Own, _: &Env| {})
        .method("registerStateChangeCallback", |_: &Own, env: &Env, callback: Ref| {
            let callback = Arc::new(env.global(callback));
            env.vm().extension::<Hub>().0.lock().watchers.push(callback);
        })
        .method("unregisterStateChangeCallback", |_: &Own, env: &Env, callback: Ref| {
            env.vm().extension::<Hub>().0.lock().watchers.retain(|one| one.get(env) != callback);
        })
        .method("getState", |s: &Own, _: &Env| state(s))
        .method("getName", |s: &Own, env: &Env, _app: Ref| {
            check(env, s, CONNECT, "getName")?;
            env.new_string(&name(env, s))
        })
        .method("getAddress", |s: &Own, env: &Env, _app: Ref| {
            check(env, s, CONNECT, "getAddress")?;
            env.new_string(HIDDEN)
        })
        .method("enable", |s: &Own, env: &Env, _app: Ref| switch(env, s, true))
        .method("enableNoAutoConnect", |_: &Own, _: &Env| false)
        .method("disable", |s: &Own, env: &Env, _app: Ref, _stays: bool| switch(env, s, false))
        .method("getBluetoothGatt", |s: &Own, env: &Env| {
            if state(s) == ON { super::of(env, &low_energy::GATT) } else { Ok(Ref::NULL) }
        })
        .method(
            "bindBluetoothProfileService",
            |s: &Own, env: &Env, number: i32, _name: Ref, connection: Ref| {
                connect_profile(env, s, number, connection)
            },
        )
        .method("unbindBluetoothProfileService", |_: &Own, _: &Env| {})
        .method("isBleScanAlwaysAvailable", |_: &Own, _: &Env| false)
        .method("isBleAppPresent", |_: &Own, _: &Env| false)
        .method("isHearingAidProfileSupported", |_: &Own, _: &Env| false)
        .build(env)
}

/// Tells those who watch the switch in this runtime.
pub(crate) fn tell_change(env: &Env, change: &Change) -> Result<(), Thrown> {
    let (before, now) = (state_of(&change.before), state_of(&change.phone));
    if before == now {
        return Ok(());
    }
    let watchers = env.vm().extension::<Hub>().0.lock().watchers.clone();
    watchers.iter().try_for_each(|one| env.call(one.get(env), "onBluetoothStateChange", "(Z)V", (now == ON,)))
}

/// Sends the broadcasts about the switch, and about what was paired or is paired no more.
pub(crate) fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    let session = session(env);
    if !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    let all = broadcasts(env);
    let (before, now) = (state_of(&change.before), state_of(&change.phone));
    if before != now {
        let between = if now == ON { TURNING_ON } else { TURNING_OFF };
        for (from, to) in [(before, between), (between, now)] {
            all.send_system(env, "android.bluetooth.adapter.action.STATE_CHANGED", |intent| {
                put_int(env, intent, "android.bluetooth.adapter.extra.STATE", to)?;
                put_int(env, intent, "android.bluetooth.adapter.extra.PREVIOUS_STATE", from)
            })?;
        }
    }
    if !session.may(&format!("android.permission.{CONNECT}")) {
        return Ok(());
    }
    let list = |phone: &Phone| phone.bluetooth.paired.clone().unwrap_or_default();
    let (old, new) = (list(&change.before), list(&change.phone));
    let only_in = |own: &[Paired], other: &[Paired]| -> Vec<Paired> {
        own.iter().filter(|one| other.iter().all(|two| address(one) != address(two))).cloned().collect()
    };
    for (gone_or_new, from, to) in
        [(only_in(&old, &new), PAIRED, NOT_PAIRED), (only_in(&new, &old), NOT_PAIRED, PAIRED)]
    {
        for one in gone_or_new {
            all.send_system(env, "android.bluetooth.device.action.BOND_STATE_CHANGED", |intent| {
                let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
                let key = env.new_string("android.bluetooth.device.extra.DEVICE")?;
                env.call::<Ref>(intent, "putExtra", types, (key, device(env, &one)?))?;
                put_int(env, intent, "android.bluetooth.device.extra.BOND_STATE", to)?;
                put_int(env, intent, "android.bluetooth.device.extra.PREVIOUS_BOND_STATE", from)
            })?;
        }
    }
    Ok(())
}
