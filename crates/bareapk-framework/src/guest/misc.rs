//! Small parts of `libandroid`: traces, shared memory, sensors, heat.

use bareapk_native::Thread;
use bareapk_os::abi::MFD_CLOEXEC;

use super::{Answer, FAILED, Guest, Library, text};

const INVALID: u64 = -22i64 as u64;

/// Something to point at that is empty.
pub(super) fn manager(g: &Guest, t: &mut Thread) -> Answer {
    if let Some(known) = g.manager.get() {
        return Ok(known.address());
    }
    Ok(t.lend(vec![0; 16]).map_or(0, |made| g.manager.get_or_init(|| made).address()))
}

fn create_memory(_: &Guest, t: &mut Thread) -> Answer {
    let name = text(t.argument(0)).unwrap_or_else(|| "none".to_owned());
    let os = t.os();
    let made = os.memfd_create(&name, MFD_CLOEXEC).and_then(|fd| {
        os.ftruncate(fd, t.argument(1) as i64).map(|()| fd).inspect_err(|_| {
            // Nobody knows the descriptor yet.
            let _ = os.close(fd);
        })
    });
    Ok(made.map_or(FAILED, |fd| fd as u64))
}

fn memory_size(_: &Guest, t: &mut Thread) -> Answer {
    Ok(t.os().fstat(t.argument(0) as i32).map_or(0, |s| s.size as u64))
}

fn duplicate_memory(g: &Guest, t: &mut Thread) -> Answer {
    let handle = t.argument(1);
    let fd = g.java(t, |java| {
        let object = java.object(handle).unwrap_or_default();
        java.env.call::<i32>(object, "getFd", "()I", ())
    });
    let copy = fd.and_then(|fd| t.os().dup_from(fd, 0, true).ok());
    Ok(copy.map_or(FAILED, |fd| fd as u64))
}

/// The list of sensors is empty: a computer has none of those that a phone has.
fn sensor_list(g: &Guest, t: &mut Thread) -> Answer {
    if t.argument(1) != 0 {
        let list = manager(g, t)?;
        let _ = t.write_address(t.argument(1), list);
    }
    Ok(0)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ATrace_isEnabled", |_, _| Ok(0)),
        ("ATrace_beginSection", |_, _| Ok(0)),
        ("ATrace_endSection", |_, _| Ok(0)),
        ("ATrace_beginAsyncSection", |_, _| Ok(0)),
        ("ATrace_endAsyncSection", |_, _| Ok(0)),
        ("ATrace_setCounter", |_, _| Ok(0)),
        ("ASharedMemory_create", create_memory),
        ("ASharedMemory_getSize", memory_size),
        // The mappings decide what is allowed. Nobody else gets the descriptor.
        ("ASharedMemory_setProt", |_, _| Ok(0)),
        ("ASharedMemory_dupFromJava", duplicate_memory),
        ("ASensorManager_getInstance", manager),
        ("ASensorManager_getInstanceForPackage", manager),
        ("ASensorManager_getSensorList", sensor_list),
        ("ASensorManager_getDynamicSensorList", sensor_list),
        ("ASensorManager_getDefaultSensor", |_, _| Ok(0)),
        ("ASensorManager_getDefaultSensorEx", |_, _| Ok(0)),
        ("ASensorManager_createEventQueue", manager),
        ("ASensorManager_destroyEventQueue", |_, _| Ok(0)),
        ("ASensorEventQueue_registerSensor", |_, _| Ok(INVALID)),
        ("ASensorEventQueue_enableSensor", |_, _| Ok(INVALID)),
        ("ASensorEventQueue_disableSensor", |_, _| Ok(INVALID)),
        ("ASensorEventQueue_setEventRate", |_, _| Ok(INVALID)),
        ("ASensorEventQueue_hasEvents", |_, _| Ok(0)),
        ("ASensorEventQueue_getEvents", |_, _| Ok(0)),
        // The computer does not tell how warm it is, and `0` means "not warm".
        ("AThermal_acquireManager", manager),
        ("AThermal_releaseManager", |_, _| Ok(0)),
        ("AThermal_getCurrentThermalStatus", |_, _| Ok(0)),
        ("AThermal_registerThermalStatusListener", |_, _| Ok(0)),
        ("AThermal_unregisterThermalStatusListener", |_, _| Ok(0)),
        // Without a manager, apps give no hints about their threads.
        ("APerformanceHint_getManager", |_, _| Ok(0)),
        // The network has no accounts, and all sockets use the same way out.
        ("android_tag_socket", |_, _| Ok(0)),
        ("android_tag_socket_with_uid", |_, _| Ok(0)),
        ("android_untag_socket", |_, _| Ok(0)),
        ("android_setsocknetwork", |_, _| Ok(0)),
        ("android_setprocnetwork", |_, _| Ok(0)),
    ])
}
