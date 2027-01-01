//! An open camera: `ICameraDeviceUser`. A thread of its own takes the pictures that the app has asked for, one after the other, and
//! tells the app of each one through `ICameraDeviceCallbacks`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_control::phone::Facing;
use bareapk_vm::{Env, Global, Peer, Ref, Service, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use super::data::Data;
use super::of_phone::{FRAME, JPEG, Lens, YUV};
use super::view::{View, Way};
use crate::natives::view::surface::{self, Target};
use crate::services::{self, camera::Owner};
use crate::session::session;

const USER: &str = "android/hardware/camera2/ICameraDeviceUser";
pub(crate) const METADATA: &str = "android/hardware/camera2/impl/CameraMetadataNative";
/// `ICameraDeviceCallbacks.ERROR_CAMERA_DISCONNECTED` and `ERROR_CAMERA_DEVICE`.
const DISCONNECTED: i32 = 0;
const BROKEN: i32 = 1;
/// `ICameraDeviceUser.NO_IN_FLIGHT_REPEATING_FRAMES`.
const NO_FRAME: i64 = -1;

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

/// What an app gets from `createDefaultRequest` for a template, which is one of `CameraDevice.TEMPLATE_*`.
pub(crate) fn default_request(lens: &Lens, template: i32) -> Data {
    /// `TEMPLATE_RECORD` and `TEMPLATE_VIDEO_SNAPSHOT`.
    const FILMS: [i32; 2] = [3, 4];
    let (focal, aperture) = lens.usual_lens();
    let (w, h) = lens.size;
    // A lens that can move follows what is in front of it, for films more slowly.
    let focus = match lens.facing {
        Facing::Back if FILMS.contains(&template) => 3u8,
        Facing::Back => 4,
        _ => 0,
    };
    let mut d = Data::default();
    d.set("blackLevel.lock", &[0u8])
        .set("colorCorrection.aberrationMode", &[1u8])
        .set("colorCorrection.mode", &[1u8])
        .set("control.aeAntibandingMode", &[3u8])
        .set("control.aeExposureCompensation", &[0])
        .set("control.aeLock", &[0u8])
        .set("control.aeMode", &[1u8])
        .set("control.aePrecaptureTrigger", &[0u8])
        .set("control.aeTargetFpsRange", &[if FILMS.contains(&template) { 30 } else { 15 }, 30])
        .set("control.afMode", &[focus])
        .set("control.afTrigger", &[0u8])
        .set("control.awbLock", &[0u8])
        .set("control.awbMode", &[1u8])
        .set("control.captureIntent", &[template.clamp(1, 6) as u8])
        .set("control.effectMode", &[0u8])
        .set("control.mode", &[1u8])
        .set("control.sceneMode", &[0u8])
        .set("control.videoStabilizationMode", &[0u8])
        .set("control.zoomRatio", &[1.0f32])
        .set("distortionCorrection.mode", &[0u8])
        .set("edge.mode", &[1u8])
        .set("flash.mode", &[0u8])
        .set("hotPixel.mode", &[1u8])
        .set("jpeg.orientation", &[0])
        .set("jpeg.quality", &[95u8])
        .set("jpeg.thumbnailQuality", &[85u8])
        .set("jpeg.thumbnailSize", &[320, 240])
        .set("lens.aperture", &[aperture])
        .set("lens.filterDensity", &[0.0f32])
        .set("lens.focalLength", &[focal])
        .set("lens.focusDistance", &[0.0f32])
        .set("lens.opticalStabilizationMode", &[0u8])
        .set("noiseReduction.mode", &[1u8])
        .set("scaler.cropRegion", &[0, 0, w, h])
        .set("scaler.rotateAndCrop", &[0u8])
        .set("sensor.exposureTime", &[10_000_000i64])
        .set("sensor.frameDuration", &[FRAME])
        .set("sensor.sensitivity", &[100])
        .set("sensor.testPatternMode", &[0])
        .set("shading.mode", &[1u8])
        .set("statistics.faceDetectMode", &[0u8])
        .set("statistics.hotPixelMapMode", &[0u8])
        .set("statistics.lensShadingMapMode", &[0u8])
        .set("tonemap.mode", &[1u8]);
    d
}

/// What the automatic parts of a camera do, from picture to picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Automatic {
    /// The app has started the focus and has not taken that back.
    is_focused: bool,
}

/// How a picture was made, for a request and the time at which it began.
fn result(request: &Data, auto: &mut Automatic, time: i64) -> Data {
    /// Values of `afTrigger` and `aePrecaptureTrigger`.
    const START: u8 = 1;
    const CANCEL: u8 = 2;
    let mut d = request.clone();
    match request.get::<u8>("control.afTrigger") {
        Some(START) => auto.is_focused = true,
        Some(CANCEL) => auto.is_focused = false,
        _ => {}
    }
    // `INACTIVE`, `PASSIVE_FOCUSED` and `FOCUSED_LOCKED`. What the camera sees is always sharp.
    let focus = match request.get::<u8>("control.afMode") {
        None | Some(0 | 5) => 0u8,
        Some(_) if auto.is_focused => 4,
        Some(3 | 4) => 2,
        Some(_) => 0,
    };
    // `PRECAPTURE` for the picture that asks for it, then `CONVERGED`, or `LOCKED`.
    let light = match (request.get::<u8>("control.aePrecaptureTrigger"), request.get::<u8>("control.aeLock"))
    {
        _ if request.get::<u8>("control.aeMode") == Some(0) => 0u8,
        (Some(START), _) => 5,
        (_, Some(1)) => 3,
        _ => 2,
    };
    let white = if request.get::<u8>("control.awbLock") == Some(1) { 3u8 } else { 2 };
    // `READY`, or `FIRED` when the app wants it for this picture, or the lamp is on.
    let has_fired = matches!(request.get::<u8>("flash.mode"), Some(1 | 2))
        || request.get::<u8>("control.aeMode") == Some(3);
    d.set("control.afState", &[focus])
        .set("control.aeState", &[light])
        .set("control.awbState", &[white])
        .set("flash.state", &[if has_fired { 3u8 } else { 2 }])
        .set("lens.state", &[0u8])
        .set("lens.focusRange", &[10.0f32, 0.0])
        .set("request.pipelineDepth", &[2u8])
        .set("sensor.timestamp", &[time])
        .set("sensor.rollingShutterSkew", &[20_000_000i64])
        .set("statistics.sceneFlicker", &[0u8]);
    d
}

/// The numbers of what an app can want, and of what it hears.
pub(crate) fn keys(lens: &Lens) -> (Vec<u32>, Vec<u32>) {
    let request = default_request(lens, 1);
    let result = result(&request, &mut Automatic::default(), 0);
    (request.tags(), result.tags())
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

#[derive(Default)]
struct Work {
    queue: VecDeque<Shot>,
    /// Pictures that come again and again, and the next one of them.
    repeating: Vec<Shot>,
    turn: usize,
    /// The number of the last picture of the repeated request.
    last_repeated: i64,
    /// The number of the next picture.
    next: i64,
    requests: i32,
    streams: i32,
    /// A picture is being made.
    is_busy: bool,
    is_closed: bool,
}

impl Work {
    /// The next picture with its number.
    fn take(&mut self) -> Option<(Shot, i64)> {
        let (shot, is_repeated) = match self.queue.pop_front() {
            Some(shot) => (shot, false),
            None => {
                let shot = self.repeating.get(self.turn)?.clone();
                self.turn = (self.turn + 1) % self.repeating.len();
                (shot, true)
            }
        };
        let number = self.next;
        self.next += 1;
        if is_repeated {
            self.last_repeated = number;
        }
        Some((shot, number))
    }

    /// Ends the repeated request, and gives the number of its last picture.
    fn stop_repeating(&mut self) -> i64 {
        self.repeating.clear();
        self.turn = 0;
        std::mem::replace(&mut self.last_repeated, NO_FRAME)
    }
}

/// An open camera.
pub(crate) struct Camera {
    vm: Weak<Vm>,
    lens: Lens,
    /// Itself, for the service.
    own: Weak<Camera>,
    callbacks: Global,
    work: Mutex<Work>,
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
            let mut work = self.work.lock();
            work.streams += 1;
            work.streams - 1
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
            let mut work = self.work.lock();
            if work.is_closed {
                return Err(Self::closed(env));
            }
            let id = work.requests;
            work.requests += 1;
            all.iter_mut().for_each(|shot| shot.request = id);
            let last = if is_repeated {
                let last = work.stop_repeating();
                work.repeating = all;
                last
            } else {
                work.queue.extend(all);
                work.next + work.queue.len() as i64 - 1
            };
            (id, last)
        };
        self.changed.notify_all();
        env.new_object("android/hardware/camera2/utils/SubmitInfo", "(IJ)V", (id, last))
    }

    fn cancel(&self, id: i32) -> i64 {
        let mut work = self.work.lock();
        if work.repeating.first().is_some_and(|shot| shot.request == id) {
            work.stop_repeating()
        } else {
            NO_FRAME
        }
    }

    /// Drops what waits. Gives the number of the last picture that still came.
    fn flush(&self) -> i64 {
        let mut work = self.work.lock();
        work.queue.clear();
        work.stop_repeating()
    }

    fn wait_until_idle(&self) {
        let mut work = self.work.lock();
        while !work.is_closed && (work.is_busy || !work.queue.is_empty()) {
            self.changed.wait(&mut work);
        }
    }

    /// Waits for the next picture and gives it with its number. Inside is None when there is none after a busy time, and outside
    /// when the camera is closed.
    fn next(&self, was_busy: bool) -> Option<Option<(Shot, i64)>> {
        let mut work = self.work.lock();
        loop {
            if work.is_closed {
                return None;
            }
            let next = work.take();
            work.is_busy = next.is_some();
            self.changed.notify_all();
            if next.is_some() || was_busy {
                return Some(next);
            }
            self.changed.wait(&mut work);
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
            env.blocking(|| self.show(&target, turned, time, view));
        }
        let result = object_of(env, result(&shot.data, auto, time))?;
        let class = env.find_class("android/hardware/camera2/impl/PhysicalCaptureResultInfo")?;
        let nobody = env.new_object_array(class, 0)?;
        let types = "(Landroid/hardware/camera2/impl/CameraMetadataNative;\
                     Landroid/hardware/camera2/impl/CaptureResultExtras;\
                     [Landroid/hardware/camera2/impl/PhysicalCaptureResultInfo;)V";
        env.call(callbacks, "onResultReceived", types, (result, about, nobody))
    }

    /// Gives a surface the picture in its size and position.
    fn show(&self, target: &Target, turned: i32, time: i64, view: &mut View) {
        let (w, h) = target.size();
        let size = (w.max(1) as u32, h.max(1) as u32);
        let (size, way) = match target.layer.format.load(std::sync::atomic::Ordering::Relaxed) {
            // The size is that of the sensor, and a turned file has its sides the other way round.
            JPEG if turned % 180 != 0 => ((size.1, size.0), Way::turned(turned)),
            JPEG => (size, Way::turned(turned)),
            YUV => (size, Way::SENSOR),
            // The system turns it, so that it is upright on a phone that is held upright.
            _ => {
                let mirrored = self.lens.facing == Facing::Front;
                let right = self.lens.orientation;
                let right = if mirrored { 360 - right } else { right };
                (size, Way { right, mirrored, stretched: true })
            }
        };
        if let Some(picture) = view.for_surface(size, self.lens.orientation, way) {
            target.at(Some(time)).present_shared(picture);
        }
    }
}

impl Owner for Camera {
    fn take_away(&self, env: &Env) {
        self.close();
        env.ignore(self.fail(env, DISCONNECTED));
    }

    fn close(&self) {
        self.work.lock().is_closed = true;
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
        work: Mutex::new(Work { last_repeated: NO_FRAME, ..Work::default() }),
        changed: Condvar::new(),
        streams: Mutex::default(),
    });
    let own = camera.clone();
    let run = move || {
        let Some(vm) = own.vm.upgrade() else { return };
        if let Ok(env) = vm.attach_java("Camera", true) {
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
    Service::new("com/android/internal/service/camera_device", "android/os/Binder", &[USER], camera.clone())
        .method("disconnect", |c: &C, env: &Env| {
            c.close();
            services::camera::freed(env, &c.lens, &c.owner())
        })
        .method("submitRequest", |c: &C, env: &Env, request: Ref, again: bool| {
            c.submit(env, &[request], again)
        })
        .method("submitRequestList", |c: &C, env: &Env, requests: Ref, again: bool| {
            let all: Vec<Ref> = env.elements::<Ref>(requests)?.iter().collect();
            c.submit(env, &all, again)
        })
        .method("cancelRequest", |c: &C, _: &Env, id: i32| c.cancel(id))
        .method("beginConfigure", |_: &C, _: &Env| {})
        // No stream works without the others.
        .method("endConfigure", |_: &C, env: &Env| env.new_array::<i32>(0))
        .method("isSessionConfigurationSupported", |_: &C, _: &Env, _config: Ref| true)
        .method("createStream", |c: &C, env: &Env, config: Ref| c.create_stream(env, config))
        .method("deleteStream", |c: &C, _: &Env, id: i32| {
            c.streams.lock().remove(&id);
        })
        .method("updateOutputConfiguration", |c: &C, env: &Env, id: i32, config: Ref| {
            c.change_stream(env, id, config)
        })
        .method("finalizeOutputConfigurations", |c: &C, env: &Env, id: i32, config: Ref| {
            c.change_stream(env, id, config)
        })
        .method("createDefaultRequest", |c: &C, env: &Env, template: i32| {
            object_of(env, default_request(&c.lens, template))
        })
        .method("getCameraInfo", |c: &C, env: &Env| {
            let (requests, results) = keys(&c.lens);
            object_of(env, c.lens.characteristics(&requests, &results))
        })
        .method("waitUntilIdle", |c: &C, env: &Env| env.blocking(|| c.wait_until_idle()))
        .method("flush", |c: &C, _: &Env| c.flush())
        // Buffers are made when a picture comes.
        .method("prepare", |c: &C, env: &Env, id: i32| {
            env.call::<()>(c.callbacks.get(env), "onPrepared", "(I)V", (id,))
        })
        .method("prepare2", |c: &C, env: &Env, _most: i32, id: i32| {
            env.call::<()>(c.callbacks.get(env), "onPrepared", "(I)V", (id,))
        })
        .method("tearDown", |_: &C, _: &Env, _id: i32| {})
        .method("setCameraAudioRestriction", |_: &C, _: &Env, _mode: i32| {})
        .method("getGlobalAudioRestriction", |_: &C, _: &Env| 0)
        .build(env)
        .and_then(|service| services::publish(env, service, USER))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(request: i32, place: i32) -> Shot {
        Shot { request, place, data: Arc::default(), targets: Arc::new([]) }
    }

    #[test]
    fn single_pictures_come_before_repeated_ones() {
        let mut work = Work { last_repeated: NO_FRAME, ..Work::default() };
        work.repeating = vec![shot(0, 0), shot(0, 1)];
        let next = |work: &mut Work| work.take().map(|(shot, number)| (shot.request, shot.place, number));
        assert_eq!(
            [next(&mut work), next(&mut work), next(&mut work)],
            [Some((0, 0, 0)), Some((0, 1, 1)), Some((0, 0, 2))]
        );
        work.queue.extend([shot(1, 0), shot(1, 1)]);
        assert_eq!(
            [next(&mut work), next(&mut work), next(&mut work)],
            [Some((1, 0, 3)), Some((1, 1, 4)), Some((0, 1, 5))]
        );
        // The app hears the number of the last repeated picture once.
        assert_eq!((work.stop_repeating(), work.stop_repeating()), (5, NO_FRAME));
        assert!(next(&mut work).is_none());
    }

    #[test]
    fn a_camera_finds_its_focus() {
        let (mut auto, mut request) = (Automatic::default(), Data::default());
        request.set("control.afMode", &[4u8]).set("control.aeMode", &[1u8]);
        let mut states = |request: &Data| {
            let d = result(request, &mut auto, 7);
            (d.get::<u8>("control.afState").unwrap(), d.get::<u8>("control.aeState").unwrap())
        };
        assert_eq!(states(&request), (2, 2));
        request.set("control.afTrigger", &[1u8]).set("control.aePrecaptureTrigger", &[1u8]);
        assert_eq!(states(&request), (4, 5));
        // It stays so without a new wish.
        request.set("control.afTrigger", &[0u8]).set("control.aePrecaptureTrigger", &[0u8]);
        assert_eq!(states(&request), (4, 2));
        request.set("control.afTrigger", &[2u8]);
        assert_eq!(states(&request), (2, 2));
    }
}
