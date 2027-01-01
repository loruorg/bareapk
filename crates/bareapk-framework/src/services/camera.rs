//! `ICameraService`: lists the cameras of the phone and opens them.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use crate::camera::{self, device, of_phone::Lens};
use crate::java;
use crate::session::Session;

const PERMISSION: &str = "android.permission.CAMERA";
/// `ICameraService.ERROR_PERMISSION_DENIED` and `ERROR_ILLEGAL_ARGUMENT`.
const DENIED: i32 = 1;
const WRONG: i32 = 3;
/// `ICameraServiceListener.STATUS_PRESENT`: nobody uses it.
const FREE: i32 = 1;
/// `TORCH_STATUS_AVAILABLE_OFF` and `TORCH_STATUS_AVAILABLE_ON`.
const DARK: i32 = 1;
const LIT: i32 = 2;

struct Cameras {
    session: Arc<Session>,
    /// Those that the app has open.
    open: Mutex<HashMap<String, Weak<device::Camera>>>,
    /// `ICameraServiceListener` objects.
    listeners: Mutex<Vec<Arc<Global>>>,
    torches: Mutex<HashMap<String, bool>>,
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
        self.listeners.lock().push(Arc::new(env.global(listener)));
        let all = camera::lenses(&self.session);
        let class = "android/hardware/CameraStatus";
        java::array(env, class, all.iter().enumerate(), |(at, _)| {
            let status = env.new_object(class, "()V", ())?;
            java::set_text(env, status, "cameraId", Some(&at.to_string()))?;
            java::set_text(env, status, "clientPackage", Some(""))?;
            env.set_field(status, "status", FREE)?;
            env.set_field(status, "unavailablePhysicalCameras", env.new_string_array::<&str>(&[])?)?;
            Ok(status)
        })
    }

    fn forget(&self, env: &Env, listener: Ref) {
        self.listeners.lock().retain(|own| own.get(env) != listener);
    }

    fn characteristics(&self, env: &Env, id: String, _target: i32, _portrait: bool) -> Result<Ref, Thrown> {
        let lens = self.lens(env, &id)?;
        let (requests, results) = device::keys(&lens);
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
        // The newest one wins, as on a phone.
        let old = self.open.lock().remove(&id).and_then(|old| old.upgrade());
        if let Some(old) = old {
            old.take_away(env);
        }
        let (camera, user) = device::open(env, lens, callbacks)?;
        self.open.lock().insert(id, Arc::downgrade(&camera));
        Ok(user)
    }

    fn torch(&self, env: &Env, id: String, on: bool, _token: Ref) -> Result<(), Thrown> {
        if !self.lens(env, &id)?.has_flash {
            return Err(refuse(env, WRONG, &format!("camera \"{id}\" has no flash unit")));
        }
        if self.torches.lock().insert(id.clone(), on) == Some(on) {
            return Ok(());
        }
        let (status, name) = (if on { LIT } else { DARK }, env.new_string(&id)?);
        let all = self.listeners.lock().clone();
        all.iter().try_for_each(|listener| {
            env.call(listener.get(env), "onTorchStatusChanged", "(ILjava/lang/String;)V", (status, name))
        })
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let value = Cameras {
        session: context.session.clone(),
        open: Mutex::default(),
        listeners: Mutex::default(),
        torches: Mutex::default(),
    };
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
