//! An open camera: `ICameraDeviceUser`. A thread of its own takes the pictures that the app has asked for, one after the other, and
//! tells the app of each one through `ICameraDeviceCallbacks`.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_vm::{Env, Global, Kind, Peer, Ref, This, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use super::data::Data;
use super::of_phone::{FRAME, Lens};
use super::request::{Automatic, default_request, keys, result, zoom};
use super::view::View;
use super::work::{NO_FRAME, Work};
use crate::natives::os::binder;
use crate::natives::view::surface::{self, Target};
use crate::services::{self, camera::Owner};
use crate::session::session;

const USER: &str = "android/hardware/camera2/ICameraDeviceUser";
pub(crate) const METADATA: &str = "android/hardware/camera2/impl/CameraMetadataNative";
/// `ICameraDeviceCallbacks.ERROR_CAMERA_DISCONNECTED` and `ERROR_CAMERA_DEVICE`.
const DISCONNECTED: i32 = 0;
const BROKEN: i32 = 1;

/// A camera value behind an object of Java.
pub(crate) type Metadata = Mutex<Data>;

/// The values behind a `CameraMetadataNative`. None for null.
pub(crate) fn data_of(env: &Env, object: Ref) -> Result<Option<Data>, Thrown> {
    if object.is_null() {
        return Ok(None);
    }
    let raw = env.field::<i64>(object, "mMetadataPtr")?;
    Ok(Peer::<Metadata>::from_raw(env, raw).map(|data| data.lock().clone()))
}

/// A new `CameraMetadataNative` with these values.
pub(crate) fn object_of(env: &Env, data: Data) -> Result<Ref, Thrown> {
    let object = env.new_object(METADATA, "()V", ())?;
    let raw = env.field::<i64>(object, "mMetadataPtr")?;
    if let Some(own) = Peer::<Metadata>::from_raw(env, raw) {
        *own.lock() = data;
    }
    Ok(object)
}

/// One picture of a request.
#[derive(Clone)]
struct Shot {
    request: i32,
    /// Its place in a list of pictures that were asked for together.
    place: i32,
    data: Arc<Data>,
    /// Streams, and a surface of each.
    targets: Arc<[(i32, i32)]>,
}

struct Stream {
    surfaces: Vec<Target>,
}

/// What the thread of a camera does next.
#[derive(Default)]
struct Tasks {
    work: Work<Shot>,
    requests: i32,
    streams: i32,
    /// A picture is being made.
    is_busy: bool,
    is_closed: bool,
}

/// An open camera.
pub(crate) struct Camera {
    vm: Weak<Vm>,
    lens: Lens,
    /// Itself, for the service.
    own: Weak<Camera>,
    callbacks: Global,
    tasks: Mutex<Tasks>,
    changed: Condvar,
    streams: Mutex<BTreeMap<i32, Stream>>,
}

type C = Arc<Camera>;

impl Camera {
    fn closed(env: &Env) -> Thrown {
        env.throw_state("the camera is closed")
    }

    fn owner(&self) -> Weak<dyn Owner> {
        self.own.clone()
    }

    fn fail(&self, env: &Env, error: i32) -> Result<(), Thrown> {
        let extras = extras(env, 0, 0, 0)?;
        let types = "(ILandroid/hardware/camera2/impl/CaptureResultExtras;)V";
        env.call(self.callbacks.get(env), "onDeviceError", types, (error, extras))
    }

    fn surfaces(env: &Env, config: Ref) -> Result<Vec<Target>, Thrown> {
        let list: Ref = env.call(config, "getSurfaces", "()Ljava/util/List;", ())?;
        let all: Ref = env.call(list, "toArray", "()[Ljava/lang/Object;", ())?;
        env.elements::<Ref>(all)?
            .iter()
            .map(|surface| Ok((*surface::target_of(env, surface)?).clone()))
            .collect()
    }

    fn create_stream(&self, env: &Env, config: Ref) -> Result<i32, Thrown> {
        let surfaces = Self::surfaces(env, config)?;
        let id = {
            let mut tasks = self.tasks.lock();
            tasks.streams += 1;
            tasks.streams - 1
        };
        self.streams.lock().insert(id, Stream { surfaces });
        Ok(id)
    }

    /// The app gives a stream surfaces that it did not have before, or other ones.
    fn change_stream(&self, env: &Env, id: i32, config: Ref) -> Result<(), Thrown> {
        let surfaces = Self::surfaces(env, config)?;
        self.streams.lock().insert(id, Stream { surfaces });
        Ok(())
    }

    fn submit(&self, env: &Env, requests: &[Ref], is_repeated: bool) -> Result<Ref, Thrown> {
        let mut all = Vec::new();
        for (place, request) in (0..).zip(requests) {
            let settings: Ref = env.field(*request, "mLogicalCameraSettings")?;
            let numbers = |name: &str| env.read_array::<i32>(env.field(*request, name)?);
            let (streams, surfaces) = (numbers("mStreamIdxArray")?, numbers("mSurfaceIdxArray")?);
            all.push(Shot {
                request: 0,
                place,
                data: Arc::new(data_of(env, settings)?.unwrap_or_default()),
                targets: streams.into_iter().zip(surfaces).collect(),
            });
        }
        let (id, last) = {
            let mut tasks = self.tasks.lock();
            if tasks.is_closed {
                return Err(Self::closed(env));
            }
            let id = tasks.requests;
            tasks.requests += 1;
            all.iter_mut().for_each(|shot| shot.request = id);
            let last = if is_repeated { tasks.work.repeat(all) } else { tasks.work.add(all) };
            (id, last)
        };
        self.changed.notify_all();
        env.new_object("android/hardware/camera2/utils/SubmitInfo", "(IJ)V", (id, last))
    }

    fn cancel(&self, id: i32) -> i64 {
        let work = &mut self.tasks.lock().work;
        if work.repeating().first().is_some_and(|shot| shot.request == id) {
            work.stop_repeating()
        } else {
            NO_FRAME
        }
    }

    /// Drops what waits. Gives the number of the last picture that still came.
    fn flush(&self) -> i64 {
        let work = &mut self.tasks.lock().work;
        work.queue.clear();
        work.stop_repeating()
    }

    fn wait_until_idle(&self) {
        let mut tasks = self.tasks.lock();
        while !tasks.is_closed && (tasks.is_busy || !tasks.work.queue.is_empty()) {
            self.changed.wait(&mut tasks);
        }
    }

    /// Waits for the next picture and gives it with its number. Inside is None when there is none after a busy time, and outside
    /// when the camera is closed.
    fn next(&self, was_busy: bool) -> Option<Option<(Shot, i64)>> {
        let mut tasks = self.tasks.lock();
        loop {
            if tasks.is_closed {
                return None;
            }
            let next = tasks.work.take();
            tasks.is_busy = next.is_some();
            self.changed.notify_all();
            if next.is_some() || was_busy {
                return Some(next);
            }
            self.changed.wait(&mut tasks);
        }
    }

    /// Takes pictures until the camera is closed.
    fn run(&self, env: &Env, view: Option<View>) {
        let (os, session) = (env.vm().os().clone(), session(env));
        let Some(mut view) = view else {
            env.ignore(self.fail(env, BROKEN));
            return;
        };
        let mut auto = Automatic::default();
        let (mut begin, mut was_busy) = (0, false);
        loop {
            // Java code can collect its garbage while this thread waits. The lock is free again before this thread could have to
            // wait for that, because others need it.
            let Some(next) = env.blocking(|| self.next(was_busy)) else { return };
            let Some((shot, number)) = next else {
                was_busy = false;
                env.ignore(env.call::<()>(self.callbacks.get(env), "onDeviceIdle", "()V", ()));
                continue;
            };
            was_busy = true;
            // One picture after the other, at the rate of the camera.
            let now = os.monotonic_nanos();
            let wait = begin + FRAME - now;
            if wait > 0 {
                env.blocking(|| std::thread::sleep(Duration::from_nanos(wait as u64)));
            }
            begin = os.monotonic_nanos();
            env.blocking(|| view.look(&session, self.lens.number, begin));
            env.round(|| {
                env.ignore(self.make(env, &shot, number, begin, &mut auto, &mut view));
            });
        }
    }

    fn make(
        &self,
        env: &Env,
        shot: &Shot,
        number: i64,
        time: i64,
        auto: &mut Automatic,
        view: &mut View,
    ) -> Result<(), Thrown> {
        let callbacks = self.callbacks.get(env);
        let about = extras(env, shot.request, shot.place, number)?;
        let types = "(Landroid/hardware/camera2/impl/CaptureResultExtras;J)V";
        env.call::<()>(callbacks, "onCaptureStarted", types, (about, time))?;
        let turned = shot.data.get::<i32>("jpeg.orientation").unwrap_or_default();
        let targets: Vec<Target> = {
            let streams = self.streams.lock();
            let of = |(stream, surface): &(i32, i32)| {
                streams.get(stream)?.surfaces.get(*surface as usize).cloned()
            };
            shot.targets.iter().filter_map(of).collect()
        };
        for target in targets {
            env.blocking(|| view.show(&self.lens, &target, turned, zoom(&self.lens, &shot.data), time));
        }
        let result = object_of(env, result(&shot.data, auto, time))?;
        let class = env.find_class("android/hardware/camera2/impl/PhysicalCaptureResultInfo")?;
        let nobody = env.new_object_array(class, 0)?;
        let types = "(Landroid/hardware/camera2/impl/CameraMetadataNative;\
                     Landroid/hardware/camera2/impl/CaptureResultExtras;\
                     [Landroid/hardware/camera2/impl/PhysicalCaptureResultInfo;)V";
        env.call(callbacks, "onResultReceived", types, (result, about, nobody))
    }
}

impl Owner for Camera {
    fn take_away(&self, env: &Env) {
        self.close();
        env.ignore(self.fail(env, DISCONNECTED));
    }

    fn close(&self) {
        self.tasks.lock().is_closed = true;
        self.changed.notify_all();
        self.streams.lock().clear();
    }
}

/// `CaptureResultExtras` of a picture. All pictures before it are done.
fn extras(env: &Env, request: i32, place: i32, number: i64) -> Result<Ref, Thrown> {
    const NONE: i32 = -1;
    /// The result comes in one part.
    const PARTS: i32 = 1;
    let class = "android/hardware/camera2/impl/CaptureResultExtras";
    let before = (number - 1, NO_FRAME, NO_FRAME);
    let arguments =
        (request, place, 0, 0, number, PARTS, NONE, Ref::NULL, before.0, before.1, before.2, false, 0i64);
    env.new_object(class, "(IIIIJIILjava/lang/String;JJJZJ)V", arguments)
}

/// Opens a camera for `ICameraDeviceCallbacks`. Gives its `ICameraDeviceUser`.
pub(crate) fn open(env: &Env, lens: Lens, callbacks: Ref) -> Result<Ref, Thrown> {
    let view = env.blocking(|| View::of_camera(&session(env), lens.number));
    let camera = Arc::new_cyclic(|own| Camera {
        own: own.clone(),
        vm: Arc::downgrade(env.vm()),
        lens,
        callbacks: env.global(callbacks),
        tasks: Mutex::default(),
        changed: Condvar::new(),
        streams: Mutex::default(),
    });
    let own = camera.clone();
    let run = move || {
        let Some(vm) = own.vm.upgrade() else { return };
        if let Ok(env) = binder::attach(&vm) {
            own.run(&env, view);
        }
    };
    if let Err(error) = bareapk_mem::spawn("Camera", bareapk_mem::STACK, run) {
        return Err(env.throw_state(&format!("the camera has no thread: {error}")));
    }
    let user = user(env, &camera)?;
    services::camera::taken(env, &camera.lens, camera.owner())?;
    Ok(user)
}

fn user(env: &Env, camera: &C) -> Result<Ref, Thrown> {
    /// An app opens cameras again and again, and a class can be made only once.
    const CLASS: &str = "com/android/internal/service/camera_device";
    let describe = || {
        Kind::new(CLASS, "android/os/Binder", &[USER])
            .method("disconnect", |c: &This<C>, env: &Env| {
                c.close();
                services::camera::freed(env, &c.lens, &c.owner())
            })
            .method("submitRequest", |c: &This<C>, env: &Env, request: Ref, again: bool| {
                c.submit(env, &[request], again)
            })
            .method("submitRequestList", |c: &This<C>, env: &Env, requests: Ref, again: bool| {
                let all: Vec<Ref> = env.elements::<Ref>(requests)?.iter().collect();
                c.submit(env, &all, again)
            })
            .method("cancelRequest", |c: &This<C>, _: &Env, id: i32| c.cancel(id))
            .method("beginConfigure", |_: &This<C>, _: &Env| {})
            // No stream works without the others.
            .method("endConfigure", |_: &This<C>, env: &Env| env.new_array::<i32>(0))
            .method("isSessionConfigurationSupported", |_: &This<C>, _: &Env, _config: Ref| true)
            .method("createStream", |c: &This<C>, env: &Env, config: Ref| c.create_stream(env, config))
            .method("deleteStream", |c: &This<C>, _: &Env, id: i32| {
                c.streams.lock().remove(&id);
            })
            .method("updateOutputConfiguration", |c: &This<C>, env: &Env, id: i32, config: Ref| {
                c.change_stream(env, id, config)
            })
            .method("finalizeOutputConfigurations", |c: &This<C>, env: &Env, id: i32, config: Ref| {
                c.change_stream(env, id, config)
            })
            .method("createDefaultRequest", |c: &This<C>, env: &Env, template: i32| {
                object_of(env, default_request(&c.lens, template))
            })
            .method("getCameraInfo", |c: &This<C>, env: &Env| {
                let (requests, results) = keys(&c.lens);
                object_of(env, c.lens.characteristics(&requests, &results))
            })
            .method("waitUntilIdle", |c: &This<C>, env: &Env| env.blocking(|| c.wait_until_idle()))
            .method("flush", |c: &This<C>, _: &Env| c.flush())
            // Buffers are made when a picture comes.
            .method("prepare", |c: &This<C>, env: &Env, id: i32| {
                env.call::<()>(c.callbacks.get(env), "onPrepared", "(I)V", (id,))
            })
            .method("prepare2", |c: &This<C>, env: &Env, _most: i32, id: i32| {
                env.call::<()>(c.callbacks.get(env), "onPrepared", "(I)V", (id,))
            })
            .method("tearDown", |_: &This<C>, _: &Env, _id: i32| {})
            .method("setCameraAudioRestriction", |_: &This<C>, _: &Env, _mode: i32| {})
            .method("getGlobalAudioRestriction", |_: &This<C>, _: &Env| 0)
    };
    Kind::ensure(env, CLASS, describe)?;
    services::publish(env, env.new_of_kind(CLASS, "()V", (), camera.clone())?, USER)
}
