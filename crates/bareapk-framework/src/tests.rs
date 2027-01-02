//! Compares the Rust side with the classes of the platform in `BAREAPK_IMAGE`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_control::{EngineHost, Event, ExitReason, FrameView, Phone, SessionOptions};
use bareapk_os::{HostFolder, Mount, Remote, abi};
use bareapk_vm::{Attached, Env, Options, Ref, Registry, Thrown, Vm};

use crate::app::{Chosen, InstalledApp};
use crate::device::Device;
use crate::image::Image;
use crate::java;
use crate::made::Made;
use crate::session::Session;
use crate::trial::Trial;

struct Silent;

impl EngineHost for Silent {
    fn event(&self, _: Event) {}
    fn present(&self, _: FrameView<'_>) {}
}

/// A runtime with a session for the signed test package, without a running app. `None` when there is no image.
pub(crate) fn runtime() -> Option<Attached> {
    runtime_for(Arc::new(Silent), None)
}

fn runtime_for(host: Arc<dyn EngineHost>, phone: Option<Phone>) -> Option<Attached> {
    let Ok(image) = std::env::var("BAREAPK_IMAGE") else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let apk =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bareapk-apk/src/sign/fixtures/v3-verity.zip");
    let profile = std::env::temp_dir().join(format!("bareapk-test-{}", std::process::id()));
    let options =
        SessionOptions { device: phone.map(Box::new), ..SessionOptions::new(&image, apk, &profile) };
    let folder = Image::open(&options.image).unwrap();
    let device = Device::new(&options, folder.api);
    let config = device.state().config(folder.api);
    let made = Made::in_profile(&profile);
    let chosen = Chosen::open(&options.apks, &made.path, &folder, &config).unwrap();
    let app = InstalledApp::install(chosen, &options.apks, &profile, made, &folder, &config, true).unwrap();
    let fonts = HostFolder::read_only(PathBuf::from(&image).join("fonts"));
    let os = bareapk_vm::plain_os(image.as_ref(), vec![Mount::host("/system/fonts", fonts)]).unwrap();
    let session = Session::new(
        options,
        host,
        app,
        Vec::new(),
        device,
        os.clone(),
        None,
        Arc::new(crate::timeline::Timeline::new(None)),
    );
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    crate::register(&mut registry);
    let env = Vm::start(Options::new(image, os), registry).unwrap();
    session.attach(env.vm());
    Some(env)
}

/// Tells the test what the host hears.
struct Ear(Mutex<Sender<Event>>);

impl EngineHost for Ear {
    fn event(&self, event: Event) {
        self.0.lock().unwrap().send(event).unwrap();
    }

    fn present(&self, _: FrameView<'_>) {}
}

#[test]
fn the_end_does_not_wait_for_the_disk() {
    let (tell, told) = channel();
    let Some(env) = runtime_for(Arc::new(Ear(Mutex::new(tell))), None) else { return };
    let app = std::env::temp_dir().join(format!("bareapk-end-{}", std::process::id()));
    let session = crate::session::of(env.vm()).unwrap();
    session.set_trial(Trial::begin(&app, &app.join("image"), &app.join("start")));
    let file = app.join("trial/0.run");
    assert!(file.exists());
    let (release, released) = channel::<()>();
    bareapk_os::work_behind(move || _ = released.recv_timeout(Duration::from_secs(5)));
    let begin = Instant::now();
    session.end(ExitReason::Stopped);
    let heard = told.recv_timeout(Duration::from_secs(1));
    assert_eq!(heard, Ok(Event::Ended(ExitReason::Stopped)), "after {:?}", begin.elapsed());
    assert!(file.exists(), "the disk has not answered yet");
    release.send(()).unwrap();
    bareapk_os::wait_for_saves(Duration::from_secs(20));
    assert!(!file.exists());
    std::fs::remove_dir_all(&app).unwrap();
}

/// A disk that other programs keep busy: it answers after three seconds, or when the test is over.
pub(crate) struct Slow(Mutex<(Sender<()>, Receiver<()>)>);

impl Slow {
    const TIME: Duration = Duration::from_secs(3);

    pub fn wait(&self) {
        let own = self.0.lock().unwrap();
        own.0.send(()).unwrap();
        let _ = own.1.recv_timeout(Self::TIME);
    }
}

/// Runs `work` on another thread of the app until it waits for the slow disk. A collection has to end meanwhile.
pub(crate) fn others_go_on(env: &Env, work: impl FnOnce(&Env, Arc<Slow>) + Send + 'static) {
    let ((enter, entered), (release, released)) = (channel(), channel());
    let (vm, slow) = (env.vm().clone(), Arc::new(Slow(Mutex::new((enter, released)))));
    let thread = std::thread::spawn(move || {
        let env = vm.attach_java("slow", true).unwrap_or_else(|_| panic!("no thread for Java"));
        work(&env, slow);
    });
    env.blocking(|| entered.recv_timeout(Duration::from_secs(60))).expect("the work waits for the disk");
    let start = Instant::now();
    env.collect_garbage();
    let took = start.elapsed();
    let _ = release.send(());
    env.blocking(|| thread.join()).unwrap();
    assert!(took < Slow::TIME / 2, "a collection waited {took:?} for the disk");
}

struct SlowFile(Arc<Slow>);

impl Remote for SlowFile {
    fn size(&self) -> bareapk_os::Result<u64> {
        Ok(0)
    }

    fn read(&self, _: &mut [u8], _: u64) -> bareapk_os::Result<usize> {
        self.0.wait();
        Ok(0)
    }

    fn write(&self, buf: &[u8], _: u64) -> bareapk_os::Result<usize> {
        self.0.wait();
        Ok(buf.len())
    }

    fn sync(&self) -> bareapk_os::Result<()> {
        self.0.wait();
        Ok(())
    }

    fn close(&self) {}
}

/// Builds without these checks have nothing to test here.
#[cfg(debug_assertions)]
#[test]
fn a_wait_in_the_running_state_is_found() {
    let Some(env) = runtime() else { return };
    let look = || env.vm().os().stat("/system/fonts").map(drop);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(look)).is_err());
    assert_eq!(env.disk(|os| os.stat("/system/fonts").map(drop)), Ok(()));
    assert_eq!(bareapk_vm::outside(look), Ok(()));
}

#[test]
fn a_slow_disk_stops_only_its_caller() {
    let Some(env) = runtime() else { return };
    type Call = fn(&Env, Ref) -> Result<(), Thrown>;
    let calls: [Call; 3] = [
        |env, fd| env.call::<()>(fd, "sync", "()V", ()),
        |env, fd| {
            let out = env.new_object("java/io/FileOutputStream", "(Ljava/io/FileDescriptor;)V", (fd,))?;
            env.call::<()>(out, "write", "(I)V", (7,))
        },
        |env, fd| {
            let input = env.new_object("java/io/FileInputStream", "(Ljava/io/FileDescriptor;)V", (fd,))?;
            env.call::<i32>(input, "read", "()I", ()).map(drop)
        },
    ];
    for call in calls {
        others_go_on(&env, move |env, slow| {
            let number = env.vm().os().open_remote(Box::new(SlowFile(slow)), abi::O_RDWR).unwrap();
            let done = env.new_object("java/io/FileDescriptor", "()V", ()).and_then(|fd| {
                env.set_field(fd, "descriptor", number)?;
                call(env, fd)
            });
            done.unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))));
        });
    }
}

#[test]
fn native_methods_fit_the_platform() {
    let Some(env) = runtime() else { return };
    let wrong: Vec<String> =
        Registry::check(&env).into_iter().filter(|line| line.contains("android")).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Machine code asks for the constants of a class, also when it never uses the class itself.
#[test]
fn classes_with_a_native_beginning_can_be_used() {
    let Some(env) = runtime() else { return };
    let classes = [
        "android/hardware/camera2/DngCreator",
        "android/media/AudioTrack",
        "android/media/FaceDetector",
        "android/media/MediaCodec",
        "android/media/MediaCrypto",
        "android/media/MediaDescrambler",
        "android/media/MediaDrm",
        "android/media/MediaExtractor",
        "android/media/MediaMetadataRetriever",
        "android/media/MediaPlayer",
        "android/media/MediaRecorder",
        "android/media/MediaSync",
    ];
    for name in classes {
        let begun = env.find_class(name).and_then(|class| env.initialize_class(class));
        begun.unwrap_or_else(|thrown| panic!("{name}: {}", env.describe(env.catch(thrown))));
    }
    assert_eq!(
        env.static_field::<i32>("android/media/MediaSync", "MEDIASYNC_ERROR_SURFACE_FAIL").unwrap(),
        2
    );
}

#[test]
fn every_service_can_be_made() {
    // Without a word about it, the phone has none of this.
    let features = ["consumerir", "nfc", "wifi.aware", "wifi.direct", "wifi.rtt"];
    let features = features.map(|name| (format!("android.hardware.{name}"), true));
    let more = ("android.software.companion_device_setup".to_owned(), true);
    let features: BTreeMap<_, _> = features.into_iter().chain([more]).collect();
    let phone = serde_json::json!({ "bluetooth": { "is_on": true }, "features": features });
    let Some(env) = runtime_for(Arc::new(Silent), Some(Phone::read(&phone).unwrap())) else { return };
    let mut wrong = Vec::new();
    for name in crate::services::names() {
        match crate::services::find(&env, name) {
            Ok(service) if service.is_null() => wrong.push(format!("{name}: no such interface")),
            Ok(_) => {}
            Err(thrown) => wrong.push(format!("{name}: {}", env.describe(env.catch(thrown)))),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What the platform says about a typeface.
#[derive(Debug, PartialEq)]
struct Face {
    style: i32,
    weight: i32,
    axes: Vec<i32>,
}

/// The typefaces in a map by name.
fn faces(env: &Env, map: Ref) -> Result<BTreeMap<String, Face>, Thrown> {
    let mut out = BTreeMap::new();
    java::for_each_entry(env, map, |name, face| {
        let axes: Ref = env.call_static(
            "android/graphics/Typeface",
            "nativeGetSupportedAxes",
            "(J)[I",
            (env.field::<i64>(face, "native_instance")?,),
        )?;
        let axes = if axes.is_null() { Vec::new() } else { env.read_array::<i32>(axes)?.to_vec() };
        let number = |name: &str| env.call::<i32>(face, name, "()I", ());
        out.insert(
            env.string(name)?,
            Face { style: number("getStyle")?, weight: number("getWeight")?, axes },
        );
        Ok(())
    })?;
    Ok(out)
}

/// The list of typefaces that this crate gives to each app is the one that the platform's own code makes.
#[test]
fn typefaces_are_those_of_the_platform() {
    let Some(env) = runtime() else { return };
    let compare = || -> Result<_, Thrown> {
        const FONTS: &str = "android/graphics/fonts/SystemFonts";
        let types = "()Landroid/text/FontConfig;";
        let config: Ref = env.call_static(FONTS, "getSystemPreinstalledFontConfig", types, ())?;
        let types = "(Landroid/text/FontConfig;)Ljava/util/Map;";
        let families: Ref = env.call_static(FONTS, "buildSystemFallback", types, (config,))?;
        let types = "(Landroid/text/FontConfig;Ljava/util/Map;)Ljava/util/Map;";
        let expected: Ref = env.call_static(FONTS, "buildSystemTypefaces", types, (config, families))?;

        let memory = crate::natives::text::system_map(&env)?;
        let buffer: Ref = env.call(memory, "mapReadOnly", "()Ljava/nio/ByteBuffer;", ())?;
        let map = env.new_object("android/util/ArrayMap", "()V", ())?;
        let types = "(Ljava/nio/ByteBuffer;Ljava/util/Map;)[J";
        env.call_static::<Ref>("android/graphics/Typeface", "deserializeFontMap", types, (buffer, map))?;
        Ok((faces(&env, expected)?, faces(&env, map)?))
    };
    let (expected, found) = compare().unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))));
    assert!(expected.len() > 20, "{expected:?}");
    assert_eq!(expected, found);
}
