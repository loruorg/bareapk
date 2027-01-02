//! `android.hardware.Camera`, the interface before Android 5. Its settings are one text, and its pictures come as messages.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_control::phone::Facing;
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use crate::camera;
use crate::camera::data::Data;
use crate::camera::of_phone::{FRAME, JPEG, Lens, PRIVATE};
use crate::camera::request::default_request;
use crate::camera::view::{View, Way};
use crate::natives::graphics::texture;
use crate::natives::os::binder;
use crate::natives::view::surface::{self, Target};
use crate::raw::nothing;
use crate::screen::Picture;
use crate::services::{self, camera::Owner};
use crate::session::session;

const CLASS: &str = "android/hardware/Camera";
const CONTEXT: &str = "mNativeContext";
const PERMISSION: &str = "android.permission.CAMERA";
/// `Camera.CAMERA_MSG_*`.
const ERROR: i32 = 0x001;
const SHUTTER: i32 = 0x002;
const FOCUS: i32 = 0x004;
const PREVIEW: i32 = 0x010;
const SMALL: i32 = 0x040;
const RAW: i32 = 0x080;
const FILE: i32 = 0x100;
/// `Camera.CAMERA_ERROR_EVICTED`: another part of the app has the camera now.
const EVICTED: i32 = 2;
/// Errors of `native_setup`: no permission or no such camera, and a camera that does not work.
const DENIED: i32 = -13;
const BROKEN: i32 = -19;

/// The settings of a camera by their names, as `Camera.Parameters` has them.
type Settings = BTreeMap<String, String>;

/// Who wants the bytes of the preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Wish {
    #[default]
    Nobody,
    /// The next picture, in new memory.
    Next,
    /// Each one for which the app has given memory.
    Buffers,
}

#[derive(Default)]
struct State {
    settings: Settings,
    target: Option<Target>,
    /// The surface of a `MediaRecorder` that makes a film.
    film: Option<Target>,
    /// The recorder has begun the preview, and ends it too.
    is_of_film: bool,
    /// How much the preview is turned to the right.
    turned: i32,
    is_on: bool,
    wish: Wish,
    buffers: VecDeque<Global>,
    /// Kinds of messages for a picture that the app takes.
    taking: Option<i32>,
    is_closed: bool,
}

struct Old {
    vm: Weak<Vm>,
    lens: Lens,
    /// Itself, for the service.
    own: Weak<Old>,
    /// A weak reference of Java to the camera.
    camera: Global,
    state: Mutex<State>,
    changed: Condvar,
}

fn text_of(sizes: &[(i32, i32)]) -> String {
    sizes.iter().map(|(w, h)| format!("{w}x{h}")).collect::<Vec<_>>().join(",")
}

fn size_of(settings: &Settings, name: &str) -> Option<(u32, u32)> {
    let (w, h) = settings.get(name)?.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?)).filter(|(w, h)| *w > 0 && *h > 0)
}

/// What a camera can do and what it does at the start.
fn usual(lens: &Lens) -> Settings {
    // The screen of a phone shows no more than this.
    let small = |(w, h): &(i32, i32)| *w <= 1920 && *h <= 1440;
    let previews: Vec<_> = lens.sizes(PRIVATE).into_iter().filter(small).collect();
    let pictures = lens.sizes(JPEG);
    let first = |all: &[(i32, i32)]| text_of(&all[..all.len().min(1)]);
    let (focal, _) = lens.usual_lens();
    let (focus, all_focus) = match lens.facing {
        Facing::Back => ("auto", "auto,infinity,macro,continuous-video,continuous-picture"),
        _ => ("fixed", "fixed"),
    };
    let mut all: Vec<(&str, String)> = vec![
        ("preview-size", first(&previews)),
        ("preview-size-values", text_of(&previews)),
        ("video-size", first(&previews)),
        ("video-size-values", text_of(&previews)),
        ("preferred-preview-size-for-video", first(&previews)),
        ("picture-size", first(&pictures)),
        ("picture-size-values", text_of(&pictures)),
        ("focal-length", format!("{focal}")),
        ("focus-mode", focus.into()),
        ("focus-mode-values", all_focus.into()),
    ];
    let same = [
        ("preview-format", "yuv420sp"),
        ("preview-format-values", "yuv420sp"),
        ("preview-frame-rate", "30"),
        ("preview-frame-rate-values", "30"),
        ("preview-fps-range", "30000,30000"),
        ("preview-fps-range-values", "(15000,30000),(30000,30000)"),
        ("picture-format", "jpeg"),
        ("picture-format-values", "jpeg"),
        ("jpeg-quality", "95"),
        ("jpeg-thumbnail-width", "320"),
        ("jpeg-thumbnail-height", "240"),
        ("jpeg-thumbnail-quality", "85"),
        ("jpeg-thumbnail-size-values", "320x240,0x0"),
        ("rotation", "0"),
        ("whitebalance", "auto"),
        ("whitebalance-values", "auto,incandescent,fluorescent,daylight,cloudy-daylight"),
        ("effect", "none"),
        ("effect-values", "none"),
        ("antibanding", "auto"),
        ("antibanding-values", "off,50hz,60hz,auto"),
        ("scene-mode", "auto"),
        ("scene-mode-values", "auto"),
        ("exposure-compensation", "0"),
        ("min-exposure-compensation", "-12"),
        ("max-exposure-compensation", "12"),
        ("exposure-compensation-step", "0.166667"),
        ("auto-exposure-lock-supported", "false"),
        ("auto-whitebalance-lock-supported", "false"),
        ("max-num-focus-areas", "0"),
        ("max-num-metering-areas", "0"),
        ("max-num-detected-faces-hw", "0"),
        ("max-num-detected-faces-sw", "0"),
        ("focus-distances", "0.1,1.2,Infinity"),
        ("horizontal-view-angle", "70"),
        ("vertical-view-angle", "55"),
        ("zoom-supported", "false"),
        ("smooth-zoom-supported", "false"),
        ("video-snapshot-supported", "true"),
        ("video-stabilization-supported", "false"),
    ];
    all.extend(same.map(|(name, value)| (name, value.into())));
    if lens.has_flash {
        all.extend([("flash-mode", "off".into()), ("flash-mode-values", "off,auto,on,torch".into())]);
    }
    all.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
}

/// The settings of a photo as the new interface names them.
fn request_of(lens: &Lens, settings: &Settings) -> Data {
    /// `CameraDevice.TEMPLATE_STILL_CAPTURE`, and `CONTROL_AE_MODE_ON_ALWAYS_FLASH`.
    const PHOTO: i32 = 2;
    const WITH_FLASH: u8 = 3;
    let mut d = default_request(lens, PHOTO);
    let whole = |name: &str| settings.get(name).and_then(|text| text.parse::<i32>().ok());
    let small = |name: &str, usual: i32| whole(name).unwrap_or(usual).clamp(1, 100) as u8;
    d.set("jpeg.orientation", &[whole("rotation").unwrap_or(0)])
        .set("jpeg.quality", &[small("jpeg-quality", 95)])
        .set("jpeg.thumbnailQuality", &[small("jpeg-thumbnail-quality", 85)]);
    if let Some(size) = whole("jpeg-thumbnail-width").zip(whole("jpeg-thumbnail-height")) {
        d.set("jpeg.thumbnailSize", &[size.0, size.1]);
    }
    if settings.get("flash-mode").is_some_and(|mode| mode == "on") {
        d.set("control.aeMode", &[WITH_FLASH]);
    }
    let number = |name: &str| settings.get(name).and_then(|text| text.parse::<f64>().ok());
    if let Some((north, east)) = number("gps-latitude").zip(number("gps-longitude")) {
        d.set("jpeg.gpsCoordinates", &[north, east, number("gps-altitude").unwrap_or(0.0)]);
    }
    if let Some(time) = number("gps-timestamp") {
        d.set("jpeg.gpsTimestamp", &[time as i64]);
    }
    if let Some(way) = settings.get("gps-processing-method") {
        d.set("jpeg.gpsProcessingMethod", way.as_bytes());
    }
    d
}

/// Brightness, then red and blue in turn for four pixels together: `ImageFormat.NV21`.
fn to_nv21(p: &Picture) -> Vec<u8> {
    let (w, h) = (p.width as usize, p.height as usize);
    let pixels = p.pixels.as_chunks::<4>().0;
    let sum = |p: &[u8; 4], weights: [i32; 3], plus: i32| {
        let all: i32 = weights.iter().zip(p).map(|(weight, v)| weight * i32::from(*v)).sum();
        ((all + (plus << 8) + 128) >> 8).clamp(0, 255) as u8
    };
    let mut out: Vec<u8> = pixels.iter().map(|p| sum(p, [66, 129, 25], 16)).collect();
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let pixel = &pixels[y * w + x];
            out.extend([sum(pixel, [112, -94, -18], 128), sum(pixel, [-38, -74, 112], 128)]);
        }
    }
    out
}

impl Old {
    /// Sends a message to the thread that has opened the camera.
    fn tell(&self, env: &Env, what: i32, first: i32, object: Ref) -> Result<(), Thrown> {
        let types = "(Ljava/lang/Object;IIILjava/lang/Object;)V";
        let camera = self.camera.get(env);
        env.call_static(CLASS, "postEventFromNative", types, (camera, what, first, 0, object))
    }

    fn run(&self, env: &Env, mut view: View) {
        let (os, session) = (env.vm().os().clone(), session(env));
        let mut begin = 0;
        loop {
            // The lock is free again before this thread could have to wait for the garbage collector, because others need it.
            let next = env.blocking(|| {
                let mut state = self.state.lock();
                while !state.is_closed && !state.is_on && state.film.is_none() && state.taking.is_none() {
                    self.changed.wait(&mut state);
                }
                let taking = state.taking.take();
                // The preview stands still for the picture, until the app starts it again.
                state.is_on &= taking.is_none();
                (!state.is_closed).then(|| {
                    let target = state.target.clone().filter(|_| state.is_on);
                    (target, state.film.clone(), state.turned, state.settings.clone(), taking)
                })
            });
            let Some((target, film, turned, settings, taking)) = next else { return };
            let wait = begin + FRAME - os.monotonic_nanos();
            if wait > 0 {
                env.blocking(|| std::thread::sleep(Duration::from_nanos(wait as u64)));
            }
            begin = os.monotonic_nanos();
            env.blocking(|| {
                view.look(&session, self.lens.number, begin);
                if let Some(film) = film {
                    view.show(&session, &self.lens, &film, &Data::default(), begin);
                }
            });
            env.round(|| {
                env.ignore(match taking {
                    Some(kinds) => self.take(env, &mut view, &settings, kinds),
                    None => self.preview(env, &mut view, &settings, target, turned, begin),
                });
            });
        }
    }

    fn preview(
        &self,
        env: &Env,
        view: &mut View,
        settings: &Settings,
        target: Option<Target>,
        turned: i32,
        time: i64,
    ) -> Result<(), Thrown> {
        let size = size_of(settings, "preview-size").unwrap_or((640, 480));
        if let Some(target) = target {
            let mirrored = self.lens.facing == Facing::Front;
            let way = Way { right: turned, mirrored, stretched: true, ..Way::SENSOR };
            let shown = env.blocking(|| view.for_surface(size, self.lens.orientation, way));
            if let Some(picture) = shown {
                env.blocking(|| target.at(Some(time)).present_shared(picture));
            }
        }
        let buffer = {
            let mut state = self.state.lock();
            match state.wish {
                Wish::Nobody => return Ok(()),
                Wish::Next => {
                    state.wish = Wish::Nobody;
                    None
                }
                Wish::Buffers => match state.buffers.pop_front() {
                    Some(buffer) => Some(buffer),
                    None => return Ok(()),
                },
            }
        };
        let Some(picture) = env.blocking(|| view.for_surface(size, self.lens.orientation, Way::SENSOR))
        else {
            return Ok(());
        };
        let bytes = env.blocking(|| to_nv21(&picture));
        let array = match &buffer {
            Some(buffer) => buffer.get(env),
            None => env.new_array::<i8>(bytes.len())?,
        };
        let elements = env.elements::<i8>(array)?;
        // Memory that is too small gets no picture, as on a phone.
        if elements.len() < bytes.len() {
            return Ok(());
        }
        elements.write(0, bytemuck::cast_slice(&bytes));
        self.tell(env, PREVIEW, 0, array)
    }

    fn take(&self, env: &Env, view: &mut View, settings: &Settings, kinds: i32) -> Result<(), Thrown> {
        if kinds & SHUTTER != 0 {
            self.tell(env, SHUTTER, 0, Ref::NULL)?;
        }
        // Nobody gets the bytes of the sensor, and an app hears that there are none.
        for kind in [RAW, SMALL] {
            if kinds & kind != 0 {
                self.tell(env, kind, 0, Ref::NULL)?;
            }
        }
        if kinds & FILE == 0 {
            return Ok(());
        }
        let size = size_of(settings, "picture-size").unwrap_or((640, 480));
        let session = session(env);
        let request = request_of(&self.lens, settings);
        let file = env.blocking(|| view.file(&session, &self.lens, size, &request));
        let Some(file) = file else {
            return Err(
                env.throw("java/lang/OutOfMemoryError", "there is no memory for a picture of the camera")
            );
        };
        let array = env.new_array::<i8>(file.len())?;
        env.elements::<i8>(array)?.write(0, bytemuck::cast_slice(&file));
        self.tell(env, FILE, 0, array)
    }

    fn owner(&self) -> Weak<dyn Owner> {
        self.own.clone()
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock());
        self.changed.notify_all();
    }
}

impl Owner for Old {
    fn take_away(&self, env: &Env) {
        self.close();
        env.ignore(self.tell(env, ERROR, EVICTED, Ref::NULL));
    }

    fn close(&self) {
        let closed = State { is_closed: true, ..State::default() };
        let mut before = None;
        self.change(|state| before = Some(std::mem::replace(state, closed)));
        // What it held goes without its lock.
        drop(before);
    }
}

/// A `MediaRecorder` makes a film of a camera. Without a preview it begins one, on its own surface if the app has given it one.
pub(in crate::natives) fn begin_film(
    env: &Env,
    camera: Ref,
    film: Target,
    preview: Option<Target>,
) -> Result<(), Thrown> {
    of(env, camera)?.change(|state| {
        state.film = Some(film);
        if !state.is_on {
            (state.is_on, state.is_of_film) = (true, true);
            state.target = preview.or(state.target.take());
        }
    });
    Ok(())
}

pub(in crate::natives) fn end_film(env: &Env, camera: Ref) -> Result<(), Thrown> {
    of(env, camera)?.change(|state| {
        state.film = None;
        state.is_on &= !std::mem::take(&mut state.is_of_film);
    });
    Ok(())
}

/// The camera behind an object. An app that uses it after `release` hears of that.
fn of(env: &Env, this: Ref) -> Result<Arc<Old>, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    let gone =
        || env.throw("java/lang/RuntimeException", "Camera is being used after Camera.release() was called");
    Peer::<Arc<Old>>::from_raw(env, raw).map(|own| (*own).clone()).ok_or_else(gone)
}

fn set_up(
    env: &Env,
    this: Ref,
    weak: Ref,
    id: i32,
    _package: Ref,
    _portrait: bool,
    _slow: bool,
) -> Result<i32, Thrown> {
    let session = session(env);
    let Some(lens) = camera::lens(&session, &id.to_string()) else { return Ok(DENIED) };
    if !session.may(PERMISSION) {
        return Ok(DENIED);
    }
    let Some(view) = env.blocking(|| View::of_camera(&session, lens.number)) else { return Ok(BROKEN) };
    let state = State { settings: usual(&lens), ..State::default() };
    let own = Arc::new_cyclic(|own| Old {
        own: own.clone(),
        vm: Arc::downgrade(env.vm()),
        lens,
        camera: env.global(weak),
        state: Mutex::new(state),
        changed: Condvar::new(),
    });
    let worker = own.clone();
    let run = move || {
        let Some(vm) = worker.vm.upgrade() else { return };
        if let Ok(env) = binder::attach(&vm) {
            worker.run(&env, view);
        }
    };
    if bareapk_mem::spawn("Camera", bareapk_mem::STACK, run).is_err() {
        return Ok(BROKEN);
    }
    env.set_field(this, CONTEXT, Peer::new(env, own.clone()).raw())?;
    services::camera::taken(env, &own.lens, own.owner())?;
    Ok(0)
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(own) = Peer::<Arc<Old>>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        own.close();
        let (lens, owner) = (own.lens.clone(), own.owner());
        own.free();
        services::camera::freed(env, &lens, &owner)?;
    }
    Ok(())
}

fn surface(env: &Env, this: Ref, surface: Ref) -> Result<(), Thrown> {
    let target = match surface.non_null() {
        Some(surface) => Some((*surface::target_of(env, surface)?).clone()),
        None => None,
    };
    of(env, this)?.change(|state| state.target = target);
    Ok(())
}

fn set_texture(env: &Env, this: Ref, object: Ref) -> Result<(), Thrown> {
    let target = match object.non_null() {
        Some(object) => Target::new(env.vm(), &texture::texture_of(env, object)?.layer),
        None => None,
    };
    of(env, this)?.change(|state| state.target = target);
    Ok(())
}

fn set_parameters(env: &Env, this: Ref, text: String) -> Result<(), Thrown> {
    let own = of(env, this)?;
    let new: Settings = text
        .split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let known = usual(&own.lens);
    // A size that the camera does not have is a fault of the app, as on a phone.
    for (name, all) in [("preview-size", "preview-size-values"), ("picture-size", "picture-size-values")] {
        let is_known = |size: &String| known[all].split(',').any(|known| known == size);
        if new.get(name).is_some_and(|size| !is_known(size)) {
            return Err(env.throw("java/lang/RuntimeException", "setParameters failed"));
        }
    }
    own.change(|state| state.settings.extend(new));
    Ok(())
}

fn parameters(env: &Env, this: Ref) -> Result<String, Thrown> {
    let own = of(env, this)?;
    let state = own.state.lock();
    Ok(state.settings.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join(";"))
}

pub(super) fn register(reg: &mut Registry) {
    nothing(
        reg,
        CLASS,
        &[
            // One process has the camera, so nobody takes it from another one.
            ("unlock", "()V"),
            ("lock", "()V"),
            ("reconnect", "()V"),
            ("native_cancelAutoFocus", "()V"),
            ("enableFocusMoveCallback", "(I)V"),
            ("startSmoothZoom", "(I)V"),
            ("stopSmoothZoom", "()V"),
            ("_stopFaceDetection", "()V"),
            ("setAudioRestriction", "(I)V"),
            ("getAudioRestriction", "()I"),
        ],
    );
    reg.class(CLASS)
        .method("native_setup", "(Ljava/lang/Object;ILjava/lang/String;ZZ)I", set_up)
        .method("native_release", "()V", release)
        .method("setPreviewSurface", "(Landroid/view/Surface;)V", surface)
        .method("setPreviewTexture", "(Landroid/graphics/SurfaceTexture;)V", set_texture)
        .method("startPreview", "()V", |env: &Env, this: Ref| {
            of(env, this).map(|own| own.change(|state| state.is_on = true))
        })
        .method("_stopPreview", "()V", |env: &Env, this: Ref| {
            of(env, this).map(|own| own.change(|state| state.is_on = false))
        })
        .method("previewEnabled", "()Z", |env: &Env, this: Ref| {
            of(env, this).map(|own| own.state.lock().is_on)
        })
        .method("setHasPreviewCallback", "(ZZ)V", |env: &Env, this: Ref, on: bool, with_buffers: bool| {
            let wish = match (on, with_buffers) {
                (false, _) => Wish::Nobody,
                (true, false) => Wish::Next,
                (true, true) => Wish::Buffers,
            };
            of(env, this).map(|own| own.change(|state| state.wish = wish))
        })
        .method("_addCallbackBuffer", "([BI)V", |env: &Env, this: Ref, buffer: Ref, kind: i32| {
            let own = of(env, this)?;
            if kind == PREVIEW {
                let buffer = env.global(buffer);
                own.change(|state| state.buffers.push_back(buffer));
            }
            Ok::<(), Thrown>(())
        })
        .method("setPreviewCallbackSurface", "(Landroid/view/Surface;)V", surface)
        .method("native_autoFocus", "()V", |env: &Env, this: Ref| {
            // What the camera sees is always sharp.
            of(env, this)?.tell(env, FOCUS, 1, Ref::NULL)
        })
        .method("native_takePicture", "(I)V", |env: &Env, this: Ref, kinds: i32| {
            of(env, this).map(|own| own.change(|state| state.taking = Some(kinds)))
        })
        .method("setDisplayOrientation", "(I)V", |env: &Env, this: Ref, degrees: i32| {
            if degrees.rem_euclid(90) != 0 {
                return Err(env.throw("java/lang/RuntimeException", "set display orientation failed"));
            }
            of(env, this).map(|own| own.change(|state| state.turned = degrees.rem_euclid(360)))
        })
        .method("_enableShutterSound", "(Z)Z", |_: &Env, _this: Ref, _on: bool| true)
        .method("_startFaceDetection", "(I)V", |env: &Env, _this: Ref, _kind: i32| {
            Err::<(), _>(env.throw_argument("the camera finds no faces"))
        })
        .method("native_setParameters", "(Ljava/lang/String;)V", set_parameters)
        .method("native_getParameters", "()Ljava/lang/String;", parameters);
}

#[cfg(test)]
mod tests {
    use bareapk_control::Phone;
    use serde_json::json;

    use super::*;

    #[test]
    fn settings_have_each_value_in_their_lists() {
        let phone =
            Phone::read(&json!({ "cameras": [{ "facing": "back" }, { "facing": "front" }] })).unwrap();
        for camera in phone.cameras.unwrap() {
            let all = usual(&Lens::new(0, &camera));
            for (name, values) in
                all.iter().filter_map(|(name, values)| Some((name.strip_suffix("-values")?, values)))
            {
                if let Some(value) = all.get(name) {
                    assert!(values.contains(value.as_str()), "{name}: {value} is not in {values}");
                }
            }
            assert!(size_of(&all, "preview-size").is_some_and(|(w, _)| w <= 1920));
            assert_eq!(all.contains_key("flash-mode"), all["focus-mode"] == "auto");
        }
    }

    #[test]
    fn a_photo_has_the_settings_of_the_app() {
        let lens = Lens::new(
            0,
            &Phone::read(&json!({ "cameras": [{ "facing": "back" }] })).unwrap().cameras.unwrap()[0],
        );
        let mut settings = usual(&lens);
        for (name, value) in
            [("rotation", "90"), ("gps-latitude", "52.5"), ("gps-longitude", "13.4"), ("flash-mode", "on")]
        {
            settings.insert(name.into(), value.into());
        }
        let d = request_of(&lens, &settings);
        assert_eq!((d.get::<i32>("jpeg.orientation"), d.get::<u8>("control.aeMode")), (Some(90), Some(3)));
        assert_eq!(
            (d.all::<i32>("jpeg.thumbnailSize"), d.all::<f64>("jpeg.gpsCoordinates")),
            (vec![320, 240], vec![52.5, 13.4, 0.0])
        );
    }

    #[test]
    fn colors_come_in_pairs() {
        // White, black, red and blue, and each color for four pixels.
        let pixels = [[255, 255, 255, 255], [0, 0, 0, 255], [255, 0, 0, 255], [0, 0, 255, 255]].concat();
        assert_eq!(to_nv21(&Picture { width: 2, height: 2, pixels }), [235, 16, 82, 41, 128, 128]);
    }
}
