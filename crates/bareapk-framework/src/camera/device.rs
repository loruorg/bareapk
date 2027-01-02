//! An open camera: `ICameraDeviceUser`. A thread of its own takes the pictures that the app has asked for, one after the other, and
//! tells the app of each one through `ICameraDeviceCallbacks`.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_vm::{Env, Global, Kind, Peer, Ref, This, Thrown};
use parking_lot::{Condvar, Mutex};

use super::data::Data;
use super::of_phone::{FRAME, Lens};
use super::request::{Automatic, default_request, keys, result};
use super::view::View;
use super::work::{NO_FRAME, Work};
use crate::natives::os::binder;
use crate::natives::view::surface::{self, Target};
use crate::services::{self, camera::Owner};
use crate::session::{Session, session};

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

/// Which picture it is: its request, its place there, and its number.
#[derive(Clone, Copy, Debug)]
struct About {
    request: i32,
    place: i32,
    number: i64,
}

impl About {
    /// `CaptureResultExtras`. All pictures before this one are done.
    fn extras(self, env: &Env) -> Result<Ref, Thrown> {
        const NONE: i32 = -1;
        /// The result comes in one part.
        const PARTS: i32 = 1;
        let class = "android/hardware/camera2/impl/CaptureResultExtras";
        let Self { request, place, number } = self;
        let before = (number - 1, NO_FRAME, NO_FRAME);
        let arguments =
            (request, place, 0, 0, number, PARTS, NONE, Ref::NULL, before.0, before.1, before.2, false, 0i64);
        env.new_object(class, "(IIIIJIILjava/lang/String;JJJZJ)V", arguments)
    }
}

/// What the app hears about its pictures.
enum News {
    /// A picture begins, at this time.
    Started(About, i64),
    /// It is there, and was made like this.
    Done(About, Data),
    /// There is nothing to do any more.
    Idle,
    /// One of `ICameraDeviceCallbacks.ERROR_*`.
    Failed(i32),
}

/// News that wait for the app. A camera takes no more pictures when nobody hears of them, as in an app that is paused.
const MOST_NEWS: usize = 64;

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
    lens: Lens,
    /// Itself, for the service.
    own: Weak<Camera>,
    callbacks: Global,
    tasks: Mutex<Tasks>,
    changed: Condvar,
    streams: Mutex<BTreeMap<i32, Stream>>,
    /// The way to the app. None when the camera is closed.
    news: Mutex<Option<SyncSender<News>>>,
}

type C = Arc<Camera>;

impl Camera {
    fn closed(env: &Env) -> Thrown {
        env.throw_state("the camera is closed")
    }

    fn owner(&self) -> Weak<dyn Owner> {
        self.own.clone()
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

    /// Takes pictures until the camera is closed. `news` go to the app on another thread, so this one waits for no lock of the app:
    /// the app waits here for the last picture and holds its locks.
    fn run(&self, session: &Session, mut view: View, news: &SyncSender<News>) {
        let os = &session.os;
        let mut auto = Automatic::default();
        let (mut begin, mut was_busy) = (0, false);
        while let Some(next) = self.next(was_busy) {
            let Some((shot, number)) = next else {
                was_busy = false;
                // Nobody hears it after the end of the app.
                let _ = news.send(News::Idle);
                continue;
            };
            was_busy = true;
            // One picture after the other, at the rate of the camera.
            let wait = begin + FRAME - os.monotonic_nanos();
            if wait > 0 {
                std::thread::sleep(Duration::from_nanos(wait as u64));
            }
            begin = os.monotonic_nanos();
            view.look(session, self.lens.number, begin);
            let about = About { request: shot.request, place: shot.place, number };
            let _ = news.send(News::Started(about, begin));
            let targets: Vec<Target> = {
                let streams = self.streams.lock();
                let of = |(stream, surface): &(i32, i32)| {
                    streams.get(stream)?.surfaces.get(*surface as usize).cloned()
                };
                shot.targets.iter().filter_map(of).collect()
            };
            for target in targets {
                view.show(session, &self.lens, &target, &shot.data, begin);
            }
            let _ = news.send(News::Done(about, result(&shot.data, &mut auto, begin)));
        }
    }

    /// Calls `ICameraDeviceCallbacks` for each of the news, until the last one who could send some is gone.
    fn tell(&self, env: &Env, news: &Receiver<News>) {
        // Java code can collect its garbage while this thread waits.
        while let Ok(one) = env.blocking(|| news.recv()) {
            env.round(|| env.ignore(self.tell_one(env, one)));
        }
    }

    fn tell_one(&self, env: &Env, news: News) -> Result<(), Thrown> {
        let callbacks = self.callbacks.get(env);
        match news {
            News::Idle => env.call(callbacks, "onDeviceIdle", "()V", ()),
            News::Failed(error) => {
                let types = "(ILandroid/hardware/camera2/impl/CaptureResultExtras;)V";
                let about = About { request: 0, place: 0, number: 0 };
                env.call(callbacks, "onDeviceError", types, (error, about.extras(env)?))
            }
            News::Started(about, time) => {
                let types = "(Landroid/hardware/camera2/impl/CaptureResultExtras;J)V";
                env.call(callbacks, "onCaptureStarted", types, (about.extras(env)?, time))
            }
            News::Done(about, result) => {
                let (result, about) = (object_of(env, result)?, about.extras(env)?);
                let class = env.find_class("android/hardware/camera2/impl/PhysicalCaptureResultInfo")?;
                let nobody = env.new_object_array(class, 0)?;
                let types = "(Landroid/hardware/camera2/impl/CameraMetadataNative;\
                             Landroid/hardware/camera2/impl/CaptureResultExtras;\
                             [Landroid/hardware/camera2/impl/PhysicalCaptureResultInfo;)V";
                env.call(callbacks, "onResultReceived", types, (result, about, nobody))
            }
        }
    }

    /// Says that the camera works no more, as the last of the news.
    fn fail(&self, error: i32) {
        if let Some(news) = self.news.lock().take() {
            // A full line means that the app hears nothing for a long time. Then it does not miss this either.
            let _ = news.try_send(News::Failed(error));
        }
    }
}

impl Owner for Camera {
    fn take_away(&self, _: &Env) {
        self.fail(DISCONNECTED);
        self.close();
    }

    fn close(&self) {
        self.tasks.lock().is_closed = true;
        self.changed.notify_all();
        *self.news.lock() = None;
        self.streams.lock().clear();
    }
}

/// Opens a camera for `ICameraDeviceCallbacks`. Gives its `ICameraDeviceUser`.
pub(crate) fn open(env: &Env, lens: Lens, callbacks: Ref) -> Result<Ref, Thrown> {
    let session = session(env);
    let view = env.blocking(|| View::of_camera(&session, lens.number));
    let (tell, news) = sync_channel(MOST_NEWS);
    let camera = Arc::new_cyclic(|own| Camera {
        own: own.clone(),
        lens,
        callbacks: env.global(callbacks),
        tasks: Mutex::default(),
        changed: Condvar::new(),
        streams: Mutex::default(),
        news: Mutex::new(Some(tell.clone())),
    });
    let (own, vm) = (camera.clone(), Arc::downgrade(env.vm()));
    let hears = bareapk_mem::spawn("Camera news", bareapk_mem::STACK, move || {
        let Some(vm) = vm.upgrade() else { return };
        if let Ok(env) = binder::attach(&vm) {
            own.tell(&env, &news);
        }
    });
    let own = camera.clone();
    let works = bareapk_mem::spawn("Camera", bareapk_mem::STACK, move || match view {
        Some(view) => own.run(&session, view, &tell),
        None => {
            own.fail(BROKEN);
            own.close();
        }
    });
    if let Err(error) = hears.and(works) {
        camera.close();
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
