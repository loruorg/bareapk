//! `ICameraService`: lists the cameras of the phone, opens them, and tells the app which of them is free.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use bareapk_control::phone::{Change, Phone};
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::{Context, provider};
use crate::camera::{self, device, of_phone::Lens, request};
use crate::java;
use crate::session::{Session, session};

const PERMISSION: &str = "android.permission.CAMERA";
/// `ICameraService.ERROR_PERMISSION_DENIED`, `ERROR_ILLEGAL_ARGUMENT` and `ERROR_CAMERA_IN_USE`.
const DENIED: i32 = 1;
const WRONG: i32 = 3;
const IN_USE: i32 = 7;

/// `ICameraServiceListener.STATUS_*`: what an app hears about a camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Gone = 0,
    Free = 1,
    InUse = -2,
}

/// `ICameraServiceListener.TORCH_STATUS_*`. An open camera needs its lamp for itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lamp {
    Taken = 0,
    Dark = 1,
    Lit = 2,
}

/// Somebody who has a camera open, by either interface.
pub(crate) trait Owner: Send + Sync {
    /// Somebody else has the camera now, or the phone has lost it.
    fn take_away(&self, env: &Env);
    /// The app is over. No thread of the camera may stay.
    fn close(&self);
}

/// What all users of cameras share.
#[derive(Default)]
struct Hub {
    open: Mutex<BTreeMap<usize, Weak<dyn Owner>>>,
    /// `ICameraServiceListener` objects.
    listeners: Mutex<Vec<Arc<Global>>>,
    /// Lamps that are on without a camera.
    lit: Mutex<Vec<usize>>,
    /// Those in machine code, each with a number of its own.
    watchers: Mutex<Vec<(usize, Arc<Watcher>)>>,
}

/// A runtime can go without a word, as after a crash of the app. Its cameras must not go on.
impl Drop for Hub {
    fn drop(&mut self) {
        close_all(self.open.get_mut());
    }
}

fn close_all(open: &mut BTreeMap<usize, Weak<dyn Owner>>) {
    std::mem::take(open).values().filter_map(Weak::upgrade).for_each(|owner| owner.close());
}

/// Hears the number of a camera, and if it is free now.
type Watcher = dyn Fn(usize, bool) + Send + Sync;

impl Hub {
    fn of(env: &Env) -> Arc<Self> {
        env.vm().extension::<Self>()
    }

    fn status(&self, number: usize) -> Status {
        let is_open = self.open.lock().get(&number).is_some_and(|owner| owner.strong_count() > 0);
        if is_open { Status::InUse } else { Status::Free }
    }

    fn lamp(&self, number: usize) -> Lamp {
        match self.status(number) {
            Status::InUse => Lamp::Taken,
            _ if self.lit.lock().contains(&number) => Lamp::Lit,
            _ => Lamp::Dark,
        }
    }

    fn tell(&self, env: &Env, name: &str, status: i32, number: usize) -> Result<(), Thrown> {
        let all = self.listeners.lock().clone();
        let id = env.new_string(&number.to_string())?;
        all.iter().try_for_each(|listener| {
            env.call(listener.get(env), name, "(ILjava/lang/String;)V", (status, id))
        })
    }

    fn tell_status(&self, env: &Env, status: Status, number: usize) -> Result<(), Thrown> {
        let all = self.watchers.lock().clone();
        all.iter().for_each(|(_, watcher)| watcher(number, status == Status::Free));
        self.tell(env, "onStatusChanged", status as i32, number)
    }

    fn tell_lamp(&self, env: &Env, lens: &Lens) -> Result<(), Thrown> {
        if !lens.has_flash {
            return Ok(());
        }
        self.tell(env, "onTorchStatusChanged", self.lamp(lens.number) as i32, lens.number)
    }
}

/// Makes the sounds that an app with a camera plays, when it has met the first one.
fn make_sounds(env: &Env) {
    let os = env.vm().os().clone();
    if let Err(why) = env.blocking(|| provider::make_camera_sounds(&os)) {
        session(env).log_error("CameraService", &format!("the sounds of a camera: {}", why.message()));
    }
}

/// The app has opened a camera. The newest one wins, as on a phone.
pub(crate) fn taken(env: &Env, lens: &Lens, owner: Weak<dyn Owner>) -> Result<(), Thrown> {
    make_sounds(env);
    let hub = Hub::of(env);
    let before = hub.open.lock().insert(lens.number, owner).and_then(|before| before.upgrade());
    if let Some(before) = before {
        before.take_away(env);
    }
    hub.lit.lock().retain(|lit| *lit != lens.number);
    hub.tell_status(env, Status::InUse, lens.number)?;
    hub.tell_lamp(env, lens)
}

/// The app has closed a camera. Nobody hears of that when somebody else has it now.
pub(crate) fn freed(env: &Env, lens: &Lens, owner: &Weak<dyn Owner>) -> Result<(), Thrown> {
    let hub = Hub::of(env);
    {
        let mut open = hub.open.lock();
        if !open.get(&lens.number).is_some_and(|own| std::ptr::addr_eq(own.as_ptr(), owner.as_ptr())) {
            return Ok(());
        }
        open.remove(&lens.number);
    }
    hub.tell_status(env, Status::Free, lens.number)?;
    hub.tell_lamp(env, lens)
}

/// Tells somebody in machine code which cameras are free, now and at each change. `key` is for [`unwatch`].
pub(crate) fn watch(vm: &Vm, key: usize, watcher: impl Fn(usize, bool) + Send + Sync + 'static) {
    let hub = vm.extension::<Hub>();
    let cameras = crate::session::of(vm).map(|session| camera::lenses(&session)).unwrap_or_default();
    for lens in cameras {
        watcher(lens.number, hub.status(lens.number) == Status::Free);
    }
    hub.watchers.lock().push((key, Arc::new(watcher)));
}

pub(crate) fn unwatch(vm: &Vm, key: usize) {
    vm.extension::<Hub>().watchers.lock().retain(|(own, _)| *own != key);
}

/// Closes all cameras at the end of the app, and forgets who wants to hear of them. Its runtime can go on for other processes, and its
/// machine code is not there any more then.
pub(crate) fn end(vm: &Vm) {
    let hub = vm.extension::<Hub>();
    let mut open = std::mem::take(&mut *hub.open.lock());
    close_all(&mut open);
    hub.lit.lock().clear();
    // What they hold goes without the locks.
    let listeners = std::mem::take(&mut *hub.listeners.lock());
    let watchers = std::mem::take(&mut *hub.watchers.lock());
    drop((listeners, watchers));
}

/// The phone has other cameras than before. What an app has open stays open while there is a camera in its place.
pub(crate) fn tell_change(env: &Env, change: &Change) -> Result<(), Thrown> {
    let count = |phone: &Phone| phone.cameras.as_ref().map_or(0, Vec::len);
    let (before, now) = (count(&change.before), count(&change.phone));
    let hub = Hub::of(env);
    for number in now..before {
        let owner = hub.open.lock().remove(&number).and_then(|owner| owner.upgrade());
        if let Some(owner) = owner {
            owner.take_away(env);
        }
        hub.lit.lock().retain(|lit| *lit != number);
        hub.tell_status(env, Status::Gone, number)?;
    }
    for lens in camera::lenses(&session(env)).iter().skip(before) {
        hub.tell_status(env, Status::Free, lens.number)?;
        hub.tell_lamp(env, lens)?;
    }
    Ok(())
}

struct Cameras {
    session: Arc<Session>,
}

fn refuse(env: &Env, code: i32, why: &str) -> Thrown {
    let made = env.new_string(why).and_then(|why| {
        env.new_object("android/os/ServiceSpecificException", "(ILjava/lang/String;)V", (code, why))
    });
    made.map_or_else(|thrown| thrown, |exception| env.throw_object(exception))
}

impl Cameras {
    fn lens(&self, env: &Env, id: &str) -> Result<Lens, Thrown> {
        let found = camera::lens(&self.session, id);
        found.ok_or_else(|| refuse(env, WRONG, &format!("no camera has the ID \"{id}\"")))
    }

    fn listen(&self, env: &Env, listener: Ref) -> Result<Ref, Thrown> {
        make_sounds(env);
        let hub = Hub::of(env);
        let own = Arc::new(env.global(listener));
        hub.listeners.lock().push(own);
        let all = camera::lenses(&self.session);
        // The answer has the cameras, and the lamps come as news.
        for lens in all.iter().filter(|lens| lens.has_flash) {
            let id = env.new_string(&lens.number.to_string())?;
            let lamp = hub.lamp(lens.number) as i32;
            env.call::<()>(listener, "onTorchStatusChanged", "(ILjava/lang/String;)V", (lamp, id))?;
        }
        let class = "android/hardware/CameraStatus";
        java::array(env, class, all.iter(), |lens| {
            let status = env.new_object(class, "()V", ())?;
            java::set_text(env, status, "cameraId", Some(&lens.number.to_string()))?;
            java::set_text(env, status, "clientPackage", Some(""))?;
            env.set_field(status, "status", hub.status(lens.number) as i32)?;
            env.set_field(status, "unavailablePhysicalCameras", env.new_string_array::<&str>(&[])?)?;
            Ok(status)
        })
    }

    fn forget(&self, env: &Env, listener: Ref) {
        Hub::of(env).listeners.lock().retain(|own| own.get(env) != listener);
    }

    fn characteristics(&self, env: &Env, id: String, _target: i32, _portrait: bool) -> Result<Ref, Thrown> {
        let lens = self.lens(env, &id)?;
        let (requests, results) = request::keys(&lens);
        device::object_of(env, lens.characteristics(&requests, &results))
    }

    /// `CameraInfo` of the old interface.
    fn info(&self, env: &Env, id: i32, _portrait: bool) -> Result<Ref, Thrown> {
        let lens = self.lens(env, &id.to_string())?;
        let info = env.new_object("android/hardware/CameraInfo", "()V", ())?;
        let inner: Ref = env.field(info, "info")?;
        env.set_field(inner, "facing", lens.old_facing())?;
        env.set_field(inner, "orientation", lens.orientation)?;
        Ok(info)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn open(
        &self,
        env: &Env,
        callbacks: Ref,
        id: String,
        _package: Ref,
        _feature: Ref,
        _user: i32,
        _offset: i32,
        _target: i32,
        _portrait: bool,
    ) -> Result<Ref, Thrown> {
        let lens = self.lens(env, &id)?;
        if !self.session.may(PERMISSION) {
            let text = format!("the app has no permission to open camera \"{id}\"");
            return Err(refuse(env, DENIED, &text));
        }
        device::open(env, lens, callbacks)
    }

    fn torch(&self, env: &Env, id: String, on: bool, _token: Ref) -> Result<(), Thrown> {
        let lens = self.lens(env, &id)?;
        if !lens.has_flash {
            return Err(refuse(env, WRONG, &format!("camera \"{id}\" has no flash unit")));
        }
        let hub = Hub::of(env);
        let before = hub.lamp(lens.number);
        if before == Lamp::Taken {
            return Err(refuse(env, IN_USE, &format!("camera \"{id}\" is in use")));
        }
        if on == (before == Lamp::Lit) {
            return Ok(());
        }
        let mut lit = hub.lit.lock();
        if on {
            lit.push(lens.number)
        } else {
            lit.retain(|lit| *lit != lens.number)
        }
        drop(lit);
        hub.tell_lamp(env, &lens)
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let value = Cameras { session: context.session.clone() };
    context
        .service(value)
        .method("getNumberOfCameras", |c: &Cameras, _: &Env, _kind: i32| {
            camera::lenses(&c.session).len() as i32
        })
        .method("getCameraInfo", Cameras::info)
        .method("getCameraCharacteristics", Cameras::characteristics)
        .method("connectDevice", Cameras::open)
        .method("addListener", Cameras::listen)
        .method("removeListener", Cameras::forget)
        .method("setTorchMode", Cameras::torch)
        // Each camera works for both interfaces.
        .method("supportsCameraApi", |c: &Cameras, env: &Env, id: String, _version: i32| {
            c.lens(env, &id).map(|_| true)
        })
        .method("isHiddenPhysicalCamera", |_: &Cameras, _: &Env, _id: Ref| false)
        // Two of them are never open together.
        .method("getConcurrentCameraIds", |_: &Cameras, env: &Env| {
            let class = "android/hardware/camera2/utils/ConcurrentCameraIdCombination";
            env.new_object_array(env.find_class(class)?, 0)
        })
        .method(
            "isConcurrentSessionConfigurationSupported",
            |_: &Cameras, _: &Env, _all: Ref, _target: i32| false,
        )
        // No driver has values of its own.
        .method("getCameraVendorTagDescriptor", |_: &Cameras, _: &Env| Ref::NULL)
        .method("getCameraVendorTagCache", |_: &Cameras, _: &Env| Ref::NULL)
        .method("notifyDisplayConfigurationChange", |_: &Cameras, _: &Env| {})
        .method("notifySystemEvent", |_: &Cameras, _: &Env, _event: i32, _args: Ref| {})
        .method("notifyDeviceStateChange", |_: &Cameras, _: &Env, _state: i64| {})
        .build(env)
}
