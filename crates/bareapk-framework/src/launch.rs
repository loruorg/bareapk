//! Starts a session: the files and properties of the device, the runtime, and the main thread of the app.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;

use bareapk_control::{EngineHost, Event, ExitReason, Failure, FailureKind, LogLevel, SessionOptions};
use bareapk_os::{AndroidLayout, HostFolder, Mount, MountSource, Os, OsConfig};
use bareapk_vm::{Env, Natives, Options, Ready, Registry, Thrown, Vm};

use crate::app::{Chosen, InstalledApp};
use crate::beside;
use crate::compiler::{self, Keeper};
use crate::device::Device;
use crate::engine::Settings;
use crate::image::Image;
use crate::instrument::Tests;
use crate::made::Made;
use crate::natives::os::looper;
use crate::processes::{self, First};
use crate::processor;
use crate::services::package::platform::SHELL_UID;
use crate::session::{Log, Session};
use crate::timeline::{Part, Timeline};
use crate::trial::{Trial, Uses};

/// Where an app finds the folder of the computer that the user shares with it.
pub(crate) const COMPUTER: &str = "/storage/emulated/0/Computer";
/// As the main thread of a device, with room for deep views.
const MAIN_STACK: usize = 64 << 20;
/// The Java heap of an app that asks for a large one, and that of all others, as on a phone with 8 GB.
const LARGE_HEAP: usize = 512 << 20;
const HEAP: usize = 256 << 20;

/// `Build.TAGS` of a device that is sold. Apps take the keys for tests as a sign of a changed device.
const TAGS: &str = "release-keys";

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::Internal, error.to_string())
}

/// `name=value` lines of a property file. Lines with `import` or `#` are left out.
fn read_properties(path: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines = text.lines().filter(|l| !l.starts_with('#'));
    lines.filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect()
}

/// The properties of the platform, and what this device says about itself. `own` is the processor type of the app.
pub(crate) fn properties(
    options: &SessionOptions,
    image: &Image,
    device: &Device,
    own: Option<&str>,
) -> Vec<(String, String)> {
    let mut out = read_properties(&image.path("etc/build.prop"));
    let state = device.state();
    let abis = processor::family(&image.abis, own);
    let list = |wide: Option<bool>| {
        let abis = abis.iter().map(String::as_str);
        let mut names: Vec<_> =
            abis.filter(|abi| wide.is_none_or(|w| w == processor::is_wide(abi))).collect();
        // Every device with the newer 32-bit type also runs libraries for the older one.
        if names.contains(&"armeabi-v7a") {
            names.push("armeabi");
        }
        names.join(",")
    };
    let zone = options.time_zone.clone().or_else(host_time_zone).unwrap_or_else(|| "UTC".into());
    let product =
        |name: &str| out.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).unwrap_or_default();
    // The parts of the fingerprint are those that the other names say.
    let [id, count, release] =
        ["id", "version.incremental", "version.release"].map(|name| product(&format!("ro.build.{name}")));
    let fingerprint = format!("BareAPK/bareapk/bareapk:{release}/{id}/{count}:user/{TAGS}");
    let description = format!("bareapk-user {release} {id} {count} {TAGS}");
    let first_api = device.api.to_string();
    let own = [
        ("ro.product.brand", "BareAPK"),
        ("ro.product.manufacturer", "BareAPK"),
        ("ro.product.model", "BareAPK"),
        ("ro.product.name", "bareapk"),
        ("ro.product.device", "bareapk"),
        ("ro.product.board", "bareapk"),
        ("ro.board.platform", "bareapk"),
        ("ro.hardware", "bareapk"),
        ("ro.bootloader", "unknown"),
        ("ro.serialno", "unknown"),
        ("ro.product.first_api_level", &first_api),
        ("ro.build.fingerprint", &fingerprint),
        ("ro.build.description", &description),
        ("ro.build.display.id", &id),
        ("ro.build.flavor", "bareapk-user"),
        ("ro.build.product", "bareapk"),
        // Developer builds of the platform run slow checks.
        ("ro.build.type", "user"),
        ("ro.build.tags", TAGS),
        ("ro.build.user", "bareapk"),
        ("ro.build.host", "bareapk"),
        // An app writes its update into files. Without this it goes through a socket and a thread that copies it.
        ("fw.revocable_fd", "true"),
        ("ro.debuggable", "0"),
        ("ro.secure", "1"),
        ("ro.product.cpu.abi", abis.first().map_or("", String::as_str)),
        ("ro.product.cpu.abilist", &list(None)),
        ("ro.product.cpu.abilist64", &list(Some(true))),
        ("ro.product.cpu.abilist32", &list(Some(false))),
        ("ro.sf.lcd_density", &state.display.density.to_string()),
        ("ro.boot.hardware", "bareapk"),
        ("ro.crypto.state", "encrypted"),
        ("ro.crypto.type", "file"),
        ("ro.opengles.version", "196610"),
        ("ro.zygote", "zygote64"),
        ("sys.boot_completed", "1"),
        ("dev.bootcomplete", "1"),
        ("init.svc.zygote", "running"),
        ("persist.sys.locale", &state.locale),
        ("persist.sys.timezone", &zone),
        ("persist.sys.dalvik.vm.lib.2", "libart.so"),
        ("dalvik.vm.heapsize", "512m"),
        ("dalvik.vm.heapgrowthlimit", "256m"),
    ];
    let mut set = |name: &str, value: &str| {
        out.retain(|(k, _)| k != name);
        out.push((name.to_owned(), value.to_owned()));
    };
    own.into_iter().for_each(|(name, value)| set(name, value));
    // Each part of the system says the same. An app that finds two makers takes the device for a changed one.
    for part in ["bootimage", "odm", "product", "system", "system_ext", "vendor"] {
        for (name, value) in [("fingerprint", fingerprint.as_str()), ("type", "user"), ("tags", TAGS)] {
            set(&format!("ro.{part}.build.{name}"), value);
        }
        for name in ["brand", "manufacturer", "model"] {
            set(&format!("ro.product.{part}.{name}"), "BareAPK");
        }
        for name in ["device", "name"] {
            set(&format!("ro.product.{part}.{name}"), "bareapk");
        }
    }
    out
}

/// The time zone of the host, by its name in the database of time zones.
fn host_time_zone() -> Option<String> {
    if let Ok(name) = std::env::var("TZ")
        && name.contains('/')
    {
        return Some(name);
    }
    let target = std::fs::read_link("/etc/localtime").ok()?;
    let target = target.to_str()?;
    target.split_once("zoneinfo/").map(|(_, name)| name.to_owned())
}

/// The kernel of the session, with the files of the platform and of the app.
fn kernel(
    options: &SessionOptions,
    image: &Image,
    app: &Chosen,
    device: &Device,
    begin: Option<&Begin>,
) -> Result<Arc<Os>, Failure> {
    let layout = AndroidLayout {
        image: options.image.clone(),
        profile: options.profile.clone(),
        package: app.package.clone(),
        app_dir: app.dir.clone(),
        apks: app
            .apks
            .iter()
            .map(|a| (a.path.rsplit('/').next().unwrap_or_default().to_owned(), a.file.clone()))
            .collect(),
        abi: app.abi.clone().or_else(|| image.abis.first().cloned()).unwrap_or_default(),
    };
    let fail = |what: &str, e: bareapk_os::Errno| internal(format!("cannot prepare {what}: {}", e.message()));
    let mut config = OsConfig::android(&layout).map_err(|e| fail("the files of the session", e))?;
    config.properties = properties(options, image, device, app.abi.as_deref());
    if let Some(begin) = begin {
        config.identity.pid = begin.pid;
        match &begin.cause {
            Cause::Activity(waiting) => config.process_name.clone_from(&waiting.process),
            Cause::Tests(tests) => config.process_name.clone_from(&tests.target),
            Cause::Stopped(_) | Cause::Beside => HOME_PROCESS.clone_into(&mut config.process_name),
            Cause::Update | Cause::Restart | Cause::Kept => {}
        }
    }
    // Apps cannot write there. It belongs to the command line.
    let shell = MountSource::Memory { mode: 0o775, uid: 0, gid: SHELL_UID as u32 };
    config.mounts.push(Mount { at: "/tmp".into(), source: shell });
    if let Some(folder) = &options.shared_folder {
        let uid = config.identity.uid;
        config.mounts.push(Mount::host(COMPUTER, HostFolder::shared(folder, uid)));
    }
    let os = Os::new(config).map_err(|e| fail("the session", e))?;
    os.use_null_streams().map_err(|e| fail("the standard streams", e))?;
    if is_heard(options) {
        os.put_sound_first();
    }
    Ok(os)
}

/// The sound of the app goes to the loudspeaker of the computer. An app without a window is silent unless somebody asks for it.
pub(crate) fn is_heard(options: &SessionOptions) -> bool {
    options.sound.unwrap_or(options.window)
}

/// All native methods of a session.
pub(crate) fn registry() -> Registry {
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    crate::register(&mut registry);
    registry
}

pub(crate) struct Started {
    pub session: Arc<Session>,
    pub vm: Arc<Vm>,
    /// None without a compiler.
    pub keeper: Option<Keeper>,
}

/// The start of a process other than the first one.
pub(crate) struct Begin {
    pub pid: i32,
    /// The log of the device goes on.
    pub log: Log,
    pub cause: Cause,
    /// Activities of apps that a phone would leave alone, the lowest first.
    pub open: Vec<Open>,
}

/// An activity that comes back in the next process as it was.
pub(crate) struct Open {
    /// Its intent, in the form of a `Parcel`.
    pub intent: Vec<u8>,
    /// The `Bundle` with its state, in the same form.
    pub saved: Option<Vec<u8>>,
    /// Which activity of the list waits for its result.
    pub result_to: Option<OpenResult>,
    /// Results that it has not got yet.
    pub results: Vec<OpenOutcome>,
    /// `ReferrerIntent`s that came for it while it waited.
    pub new_intents: Vec<Vec<u8>>,
}

/// A result, whose sender is gone.
pub(crate) struct OpenOutcome {
    pub who: Option<String>,
    pub request: i32,
    pub code: i32,
    /// An intent.
    pub data: Option<Vec<u8>>,
}

pub(crate) struct OpenResult {
    pub at: usize,
    pub who: Option<String>,
    pub code: i32,
}

/// Why a process starts.
pub(crate) enum Cause {
    /// An activity waits for it.
    Activity(Waiting),
    /// The app has another version now. It starts as from the home screen, like all that follow.
    Update,
    Restart,
    /// Activities wait for it that the first process had when it ended, or that came later.
    Kept,
    /// Tests run in it. No activity opens by itself.
    Tests(Tests),
    /// Somebody has stopped the app. The home screen has the process, and the app gets another one when it opens again.
    Stopped(Option<Eraser>),
    /// The first process only serves. The app starts at once in one beside it, see [`Settings::only_serves`].
    Beside,
}

/// Hears whether the data of the app is erased, which happens between the two processes.
pub(crate) type Eraser = SyncSender<Result<(), String>>;

/// The process of the home screen while the app is stopped.
pub(crate) const HOME_PROCESS: &str = "com.bareapk.home";

/// An activity that waits for its process.
#[derive(Clone, Debug)]
pub(crate) struct Waiting {
    /// `android:process` of the activity.
    pub process: String,
    /// The intent that opens it, in the form of a `Parcel`.
    pub intent: Vec<u8>,
}

/// Where the images of the app are, in the folder of what sessions make out of it.
fn app_images(app_folder: &Path) -> PathBuf {
    app_folder.join("image")
}

pub(crate) fn start(
    options: SessionOptions,
    host: Arc<dyn EngineHost>,
    settings: Settings,
    begin: Option<Begin>,
) -> Result<Started, Failure> {
    // The next process of an app begins when the one before it ends, not when somebody asked for the first one.
    let timeline = Arc::new(Timeline::new(options.asked_at.filter(|_| begin.is_none())));
    if options.trace_memory {
        bareapk_mem::trace_allocations();
    }
    if options.apks.is_empty() {
        return Err(Failure::new(FailureKind::InvalidRequest, "no APK is given"));
    }
    let made = Made::of(&options);
    let images = app_images(&made.path);
    let trial = settings
        .start_image
        .then(|| Trial::begin(&made.path, &images, &crate::start::images(&options.image).folder));
    let uses = trial.as_ref().map_or(Uses::Nothing, |trial| trial.uses);
    let settings = Settings { start_image: uses >= Uses::Platform, ..settings };
    // A profiler wants to read the machine code, and then the runtime has to map it in another way.
    let ready = (settings.start_image && !settings.lists_code)
        .then(|| {
            let starts = crate::start::images(&options.image);
            Ready::begin(starts, options.image.clone(), images.clone())
        })
        .flatten();
    // Thousands of entries, which need nothing of the session. The runtime takes them when all other things are ready.
    let natives = std::thread::Builder::new().name("natives".into()).spawn(|| Natives::from(registry())).ok();
    std::fs::create_dir_all(&options.profile)
        .map_err(|e| internal(format!("cannot make the folder {}: {e}", options.profile.display())))?;
    bareapk_mem::keep_unpacked_files_in(made.path.join("unpacked"));
    let image = Image::open(&options.image)?;
    let device = Device::new(&options, image.api);
    let app_locales = crate::kept::bytes(&crate::services::locale::file(&options.profile));
    let app_locales = String::from_utf8(app_locales).unwrap_or_default();
    let app_theme = crate::services::ui_mode::kept_theme(&options.profile);
    device.change(|state| (state.app_locales, state.app_theme) = (app_locales, app_theme));
    let config = device.state().config(image.api);
    let chosen = Chosen::open(&options.apks, &made.path, &image, &config)?;
    timeline.end(Part::Files);
    let network = crate::services::network::policy(&options.network)?;
    let os = kernel(&options, &image, &chosen, &device, begin.as_ref())?;
    os.set_network_policy(network);
    os.set_open_ports(crate::services::network::open_ports(options.open_ports));
    timeline.end(Part::Kernel);

    // The runtime starts while this thread reads the app.
    let (tell, told) = sync_channel(1);
    let (give, given) = sync_channel(1);
    let app_images = (uses == Uses::All).then_some(images);
    let start = Start {
        image: options.image.clone(),
        app_folder: made.path.clone(),
        app_images,
        os: os.clone(),
        class_path: None,
        ready,
        natives,
        settings,
        timeline: timeline.clone(),
        given,
        tell,
    };
    bareapk_mem::spawn("main", MAIN_STACK, move || main_thread(start))
        .map_err(|e| internal(format!("no main thread: {e}")))?;
    let app = InstalledApp::install(
        chosen,
        &options.apks,
        &options.profile,
        made,
        &image,
        &config,
        options.grant_permissions,
    )?;
    beside::mount_libraries(&os, &image, &app)
        .map_err(|e| internal(format!("cannot prepare the libraries of the app: {}", e.message())))?;
    let (packages, errors) = beside::read_all(&options.profile, &image, &config, &os);
    timeline.end(Part::App);
    let session = Session::new(options, host, app, packages, device, os, begin, timeline);
    for error in errors {
        session.log_error("PackageManager", &error);
    }
    if let Some(trial) = trial {
        session.set_trial(trial);
    }
    session.follow_internet();
    let hears = Arc::downgrade(&session);
    session.os.set_port_sink(Box::new(move |ports| {
        if let Some(session) = hears.upgrade() {
            session.host.event(Event::OpenPorts { ports: crate::services::network::shown_ports(ports) });
        }
    }));
    // A runtime that could not start has ended its thread, and says why below.
    let _ = give.send(session.clone());
    // This thread has time until the runtime is ready.
    session.disabled_changes();
    let running = told.recv().map_err(|_| internal("the runtime ended while it started")).flatten();
    // A broken image can be the reason.
    let (vm, keeper) = running.inspect_err(|_| session.end_trial(true))?;
    // The first text needs this, and this thread has nothing else to do.
    crate::natives::text::prepare(&vm);
    Ok(Started { session, vm, keeper })
}

/// A runtime that can run code now, with its compiler.
pub(crate) type Running = (Arc<Vm>, Option<Keeper>);

/// Starts the runtime of a process beside the first one. Its files are in the memory of the computer already.
pub(crate) fn start_beside(
    session: &Arc<Session>,
    settings: Settings,
    app_images: Option<PathBuf>,
) -> Result<Running, Failure> {
    let (tell, told) = sync_channel(1);
    let (give, given) = sync_channel(1);
    // The channel has room for it.
    let _ = give.send(session.clone());
    let start = Start {
        image: session.options.image.clone(),
        os: session.os.clone(),
        class_path: session.program().and_then(|program| program.class_path.clone()),
        ready: None,
        natives: None,
        app_folder: session.app.made.path.clone(),
        app_images,
        settings,
        timeline: session.timeline.clone(),
        given,
        tell,
    };
    bareapk_mem::spawn("main", MAIN_STACK, move || main_thread(start))
        .map_err(|e| internal(format!("no main thread: {e}")))?;
    told.recv().map_err(|_| internal("the runtime ended while it started")).flatten()
}

/// What the main thread needs, before the session is complete.
struct Start {
    image: PathBuf,
    os: Arc<Os>,
    /// For a program of Java. An app gets its classes from its package.
    class_path: Option<String>,
    ready: Option<Ready>,
    /// None if there is no thread for them.
    natives: Option<JoinHandle<Natives>>,
    /// Files that the runtime makes out of the app.
    app_folder: PathBuf,
    /// None for a session that makes no image of the app and uses none.
    app_images: Option<PathBuf>,
    settings: Settings,
    timeline: Arc<Timeline>,
    /// Nothing comes when the app cannot be read.
    given: Receiver<Arc<Session>>,
    tell: SyncSender<Result<Running, Failure>>,
}

fn main_thread(start: Start) {
    let Start {
        image,
        app_folder,
        app_images,
        os,
        class_path,
        ready,
        natives,
        settings,
        timeline,
        given,
        tell,
    } = start;
    // Apps ask whether they are on the main thread by comparing its number with that of the process.
    os.become_main_thread();
    let mut options = Options::new(image, os);
    options.heap_max = LARGE_HEAP;
    options.heap_growth = HEAP;
    options.unpacked_dex = Some(app_folder.join("dex"));
    options.app_images = app_images.clone();
    options.class_path = class_path.unwrap_or(options.class_path);
    options.lists_code = settings.lists_code;
    options.start_images = settings.start_image.then(|| crate::start::images(&options.image));
    let natives = natives.and_then(|thread| thread.join().ok()).unwrap_or_else(|| registry().into());
    timeline.end(Part::Natives);
    let env = match Vm::start_ready(options, natives, ready) {
        Ok(env) => env,
        Err(error) => {
            // The caller waits for this answer, so it is there.
            let _ = tell.send(Err(internal(error)));
            return;
        }
    };
    let keeper = compiler::install(env.vm(), settings.compiler.clone());
    timeline.end(Part::Runtime);
    let Ok(session) = given.recv() else { return };
    let what = if session.other().is_some() { "process" } else { "session" };
    let with = if env.vm().has_start_image() { "with the start image" } else { "without a start image" };
    session.log.write(0, LogLevel::Info, "BareAPK".into(), format!("The {what} begins {with}"));
    session.attach(env.vm());
    if session.other().is_none() {
        // The first code of the app can ask for the others already.
        session.processes.begin(First {
            session: Arc::downgrade(&session),
            vm: Arc::downgrade(env.vm()),
            settings,
            app_images,
        });
    }
    if !crate::natives::os::remote::open(env.vm()) {
        session.log_error("BareAPK", "this process cannot call the others");
    }
    crate::linker::connect(env.vm(), &session);
    crate::quiet::watch(env.vm());
    let _ = tell.send(Ok((env.vm().clone(), keeper)));
    let ending = session.clone();
    env.vm().on_exit(move |code| ending.end(ExitReason::Finished { code }));
    env.vm().after_exit(crate::natives::os::process::stay);
    if session.other().is_none() && !session.is_stopped {
        session.host.event(Event::Started { package: session.app.package().to_owned() });
    }
    let reason = match run(&env, &session) {
        // The main looper never ends by itself.
        Ok(()) => ExitReason::Finished { code: 0 },
        // Another process has taken the place of this one, or nobody has the app any more.
        Err(_) if env.vm().is_over() => return,
        // The app has ended, and the thread has left it.
        Err(_) if env.is_leaving() => ExitReason::Finished { code: 0 },
        Err(thrown) => {
            let error = env.catch(thrown);
            let trace = env.describe(error);
            let told = crate::java::dispatch_uncaught(&env, error);
            if env.vm().is_over() {
                return;
            }
            env.ignore(told);
            ExitReason::Crashed { trace }
        }
    };
    session.end(reason);
    let only_serves = session.number() == processes::FIRST && session.processes.only_serves();
    if let Some(main) = looper::main(env.vm()).filter(|_| only_serves) {
        // The other processes still need the services here. First all threads of the app get the order to end, and this is one of them.
        env.wait_for_end();
        if let Some(env) = env.begin_again() {
            session.code.leave_thread();
            main.serve(&env);
        }
    }
}

/// What the zygote does for a new app process, then the main method of every app.
fn run(env: &Env, session: &Session) -> Result<(), Thrown> {
    if let Some(program) = session.program() {
        return crate::tool::run(env, session, program);
    }
    env.round(|| prepare(env, session))?;
    if let Some(window) = session.host.window() {
        session.device.change(|state| {
            (state.display.width, state.display.height) = (window.width.max(1), window.height.max(1));
            state.display.density = window.density.max(1);
        });
    }
    session.timeline.end(Part::Zygote);
    let arguments = env.new_string_array::<&str>(&[])?;
    env.call_static("android/app/ActivityThread", "main", "([Ljava/lang/String;)V", (arguments,))
}

/// The first part, in a scope of its own: the main method never returns, and would keep all objects of this.
fn prepare(env: &Env, session: &Session) -> Result<(), Thrown> {
    crate::engine::samples::note_main_thread(env)?;
    env.run_steps(crate::start::STEPS)?;
    // What an app writes to `System.out` and `System.err` goes to its log, such as the stack of an exception. It is no step,
    // because each session makes the class `System` with its streams anew, also with a start image.
    env.call_static::<()>("com/android/internal/os/RuntimeInit", "redirectLogStreams", "()V", ())?;
    let runtime =
        env.call_static("dalvik/system/VMRuntime", "getRuntime", "()Ldalvik/system/VMRuntime;", ())?;
    env.call::<()>(runtime, "setTargetSdkVersion", "(I)V", (session.first_package().manifest.target_sdk,))?;
    processor::name_family(env, session)
}
