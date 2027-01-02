//! Libraries of the platform that the machine code of apps links with, over the same parts as the Java side.
//!
//! Guest code names objects such as a looper or a window with an address. Those are keys of tables here, so a wrong one is
//! no danger: the function does nothing, or gives the answer for an error.
//!
//! A guest can have 32 bits. So it gets addresses from [`Thread::lend`], writes of addresses go through
//! [`Thread::write_address`], and a function with an argument of 64 bits reads all of them in their order from
//! [`Thread::arguments`].

mod absent;
mod activity;
mod assets;
pub(crate) mod buffer;
mod camera;
mod configuration;
mod fonts;
mod graphics;
mod input;
mod layers;
mod lent;
mod looper;
mod media;
mod misc;
mod network;
mod sensors;
mod sound;
mod vulkan;
pub(crate) use vulkan::{
    is_required as requires_vulkan, note_missing as note_no_vulkan, version as vulkan_version,
};
pub(crate) mod window;
mod worker;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};

use bareapk_native::{Exit, HostLibrary, Loan, Objects, Thread, user};
use bareapk_vm::{Env, Registry, Vm};
use lent::{addresses, long, signed};
pub(crate) use looper::rate_changed;
use parking_lot::Mutex;

/// The place of the tables in the extensions of a runtime.
#[derive(Default)]
struct Slot(OnceLock<Arc<Guest>>);

/// The tables of a runtime, once a library of the app was loaded.
pub(crate) fn of(vm: &Vm) -> Option<Arc<Guest>> {
    vm.extension::<Slot>().0.get().cloned()
}

/// Ends what the app has left open, after its process has ended: threads that call functions of the app, and objects of the host.
/// The threads wait for news from such objects, not for the process, and each one keeps the process.
pub(crate) fn end(vm: &Vm) {
    let Some(guest) = of(vm) else { return };
    guest.codecs.take_all().iter().for_each(|c| c.close());
    guest.readers.take_all().iter().for_each(|r| r.close());
    guest.audio_streams.take_all().iter().for_each(|s| s.close());
    guest.opensl.close();
    guest.layers.close();
    guest.cameras.close();
    // The threads that read files of the app end with the files.
    drop((guest.extractors.take_all(), guest.sources.take_all()));
    vulkan::end(&guest.vulkan);
    // The session keeps the machine code, and the kernel keeps the libraries that the app has not opened. Both keep these tables, so
    // nothing here may keep one of the two.
    drop((
        guest.windows.take_all(),
        guest.loopers.take_all(),
        guest.assets.take_all(),
        guest.muxers.take_all(),
    ));
    guest.sensors.close();
}

/// The sound of the app goes to another loudspeaker, or comes from another microphone.
pub(crate) fn sound_moved(vm: &Vm) {
    if let Some(guest) = of(vm) {
        sound::aaudio::moved(&guest);
    }
}

/// Natives of platform classes that only exist for guest code.
pub(crate) fn register(reg: &mut Registry) {
    activity::register_natives(reg);
    input::register_natives(reg);
}

/// Everything that guest code has names for.
pub(crate) struct Guest {
    me: Weak<Guest>,
    vm: Weak<Vm>,
    assets: Objects<assets::Open>,
    folders: Objects<assets::Folder>,
    configurations: Objects<configuration::Configuration>,
    fonts: Objects<fonts::Font>,
    walks: Objects<fonts::Walk>,
    matchers: Objects<fonts::Matcher>,
    loopers: Objects<crate::natives::os::looper::Looper>,
    windows: Objects<window::Window>,
    surfaces: window::Windows,
    buffers: buffer::Buffers,
    input: input::Tables,
    layers: layers::Tables,
    numbers: lent::Numbers,
    pixels: lent::Pixels,
    texts: lent::Texts,
    /// Something to point at for managers without any state.
    manager: OnceLock<Loan>,
    /// By the address of what the app knows.
    activities: Mutex<HashMap<u64, Arc<activity::Activity>>>,
    audio_builders: Objects<Mutex<sound::aaudio::Builder>>,
    audio_streams: Objects<sound::aaudio::Stream>,
    opensl: sound::opensl::State,
    codecs: Objects<media::Coding>,
    extractors: Objects<media::Reading>,
    formats: Objects<media::SharedFormat>,
    images: Objects<media::Taken>,
    readers: Objects<media::ImageReader>,
    muxers: Objects<media::Writing>,
    sources: Objects<media::Custom>,
    sensors: sensors::Tables,
    cameras: camera::Tables,
    vulkan: vulkan::Known,
}

/// The result of a function: what it returns, or the end of the thread.
type Answer = Result<u64, Exit>;
type Function = fn(&Guest, &mut Thread) -> Answer;
type FloatFunction = fn(&Guest, &mut Thread) -> f32;

/// Puts functions and variables into a library.
struct Library {
    library: HostLibrary,
    guest: Arc<Guest>,
}

impl Library {
    fn function(
        mut self,
        name: &str,
        f: impl Fn(&Guest, &mut Thread) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let guest = self.guest.clone();
        self.library = self.library.function(name, move |t| {
            let result = f(&guest, t)?;
            t.give(result);
            Ok(())
        });
        self
    }

    fn functions(self, all: &[(&str, Function)]) -> Self {
        all.iter().fold(self, |library, (name, f)| library.function(name, *f))
    }

    /// Functions without code. A call is reported. `start` stands before each name.
    fn names(mut self, start: &str, names: &[&str]) -> Self {
        self.library = self.library.names(names.iter().map(|name| format!("{start}{name}")));
        self
    }

    /// A variable that points at these bytes.
    fn pointer(mut self, name: &str, bytes: &[u8]) -> Self {
        self.library = self.library.pointer(name, bytes);
        self
    }

    /// Functions that return a `float`.
    fn floats(mut self, all: &[(&str, FloatFunction)]) -> Self {
        for (name, f) in all {
            let (guest, f) = (self.guest.clone(), *f);
            self.library = self.library.function(name, move |t| {
                let result = f(&guest, t);
                t.give_float(result);
                Ok(())
            });
        }
        self
    }
}

/// New tables, without any object.
fn tables(vm: &Arc<Vm>) -> Arc<Guest> {
    Arc::new_cyclic(|me| Guest {
        me: me.clone(),
        vm: Arc::downgrade(vm),
        assets: Objects::default(),
        folders: Objects::default(),
        configurations: Objects::default(),
        fonts: Objects::default(),
        walks: Objects::default(),
        matchers: Objects::default(),
        loopers: Objects::default(),
        windows: Objects::default(),
        surfaces: window::Windows::default(),
        buffers: buffer::Buffers::default(),
        input: input::Tables::default(),
        layers: layers::Tables::default(),
        numbers: lent::Numbers::default(),
        pixels: lent::Pixels::default(),
        texts: lent::Texts::default(),
        manager: OnceLock::new(),
        activities: Mutex::default(),
        audio_builders: Objects::default(),
        audio_streams: Objects::default(),
        opensl: sound::opensl::State::default(),
        codecs: Objects::default(),
        extractors: Objects::default(),
        formats: Objects::default(),
        images: Objects::default(),
        readers: Objects::default(),
        muxers: Objects::default(),
        sources: Objects::default(),
        sensors: sensors::Tables::default(),
        cameras: camera::Tables::default(),
        vulkan: vulkan::Known::default(),
    })
}

/// What a program of the app gets, which runs in a process of its own. The names that it has for objects are its own too, and
/// functions that need Java are not there.
pub(crate) fn libraries_of_program(vm: &Arc<Vm>) -> Vec<HostLibrary> {
    let guest = tables(vm);
    let library = |name: &str| Library { library: HostLibrary::new(name), guest: guest.clone() };
    let android =
        misc::register(looper::register(fonts::register(buffer::register(library("libandroid.so")))));
    let android = sensors::register(network::register(android));
    [android, buffer::register(library("libnativewindow.so"))].map(|l| l.library).into()
}

pub(crate) fn libraries(vm: &Arc<Vm>) -> Vec<HostLibrary> {
    let guest = tables(vm);
    let _ = vm.extension::<Slot>().0.set(guest.clone());
    let library = |name: &str| Library { library: HostLibrary::new(name), guest: guest.clone() };
    let android = library("libandroid.so");
    let android = activity::register(android);
    let android = assets::register(android);
    let android = buffer::register(android);
    let android = configuration::register(android);
    let android = fonts::register(android);
    let android = input::register(android);
    let android = layers::register(android);
    let android = looper::register(android);
    let android = misc::register(android);
    let android = sensors::register(network::register(android));
    let android = window::register(android);
    let native_window = buffer::register(window::register(library("libnativewindow.so")));
    let graphics = graphics::register(library("libjnigraphics.so"));
    let streams = sound::aaudio::register(library("libaaudio.so"));
    let objects = sound::opensl::register(library("libOpenSLES.so"));
    let media = media::register(library("libmediandk.so"));
    let camera = camera::register(library("libcamera2ndk.so"));
    let all = [
        android,
        native_window,
        graphics,
        streams,
        objects,
        media,
        camera,
        absent::midi(library("libamidi.so")),
        absent::neural(library("libneuralnetworks.so")),
        absent::binder(library("libbinder_ndk.so")),
        absent::fences(library("libsync.so")),
        absent::helper(library("libnativehelper.so")),
        absent::objects(library("libOpenMAXAL.so")),
    ];
    let vulkan = vulkan::library(vm, &guest);
    let egl = HostLibrary::new("libEGL.so").rest(crate::gl::egl_function(vm));
    let gl = ["libGLESv1_CM.so", "libGLESv2.so", "libGLESv3.so"];
    let gl = gl.map(|name| HostLibrary::new(name).rest(crate::gl::gl_function(vm)));
    all.into_iter().map(|l| l.library).chain([egl, vulkan]).chain(gl).collect()
}

/// `-1` as C code has it.
const FAILED: u64 = -1i64 as u64;

fn text(at: u64) -> Option<String> {
    Some(String::from_utf8_lossy(&user::text(at).ok()?).into_owned())
}

impl Guest {
    fn vm(&self) -> Option<Arc<Vm>> {
        self.vm.upgrade()
    }

    /// Works with the Java side on an attached thread. `None` on another thread, or when a method throws.
    fn java<R>(
        &self,
        t: &mut Thread,
        f: impl FnOnce(bareapk_native::Java<'_>) -> Result<R, bareapk_vm::Thrown>,
    ) -> Option<R> {
        t.java(|java| f(java).map_err(|thrown| drop_exception(java.env, thrown)).ok())?
    }
}

/// Functions of the NDK do not throw. They report an error by their result.
fn drop_exception(env: &Env, thrown: bareapk_vm::Thrown) {
    env.catch(thrown);
}
