//! Starts a session: the files and properties of the device, the runtime, and the main thread of the app.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;

use bareapk_control::{EngineHost, Event, ExitReason, Failure, FailureKind, LogLevel, Phone, SessionOptions};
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
use crate::motion::Motion;
use crate::natives::os::{binder, looper};
use crate::processes::{self, First};
use crate::services::package::platform::SHELL_UID;
use crate::session::{Log, Session};
use crate::timeline::{Part, Timeline};
use crate::trial::{Trial, Uses};
use crate::{jars, phone, processor};

/// Where an app finds the folder of the computer that the user shares with it.
pub(crate) const COMPUTER: &str = "/storage/emulated/0/Computer";
/// As the main thread of a device, with room for deep views.
const MAIN_STACK: usize = 64 << 20;

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::Internal, error.to_string())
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
    config.properties = phone::properties(options, image, device, app.abi.as_deref());
    let jars = image.boot_jars();
    config.environment.extend(Image::class_paths(&jars));
    phone::name_kernel(&device.phone(), &mut config.uname);
    config.hardware = phone::of_kernel(&device.store);
    config.clock = phone::of_kernel_clock(&device.phone(), device.start);
    if let Some(begin) = begin {
        config.identity.pid = begin.pid;
        match &begin.cause {
            Cause::Activity(waiting) => config.process_name.clone_from(&waiting.process),
            Cause::Tests(tests) => config.process_name.clone_from(&tests.target),
            Cause::Stopped(_) | Cause::Beside => {
                phone::home_process(&device.phone()).clone_into(&mut config.process_name);
            }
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
    jars::show(&os, image, jars).map_err(|e| fail("the files of the system", e))?;
    phone::give_files(&os, &device.phone(), &options.image)?;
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
    /// How somebody holds the device.
    pub motion: Motion,
    /// When somebody has switched it on. None as long as no process has settled that.
    pub start: Option<phone::Start>,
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
    mut options: SessionOptions,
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
    let has_data = std::fs::read_dir(options.profile.join("data")).is_ok_and(|mut all| all.next().is_some());
    bareapk_mem::keep_unpacked_files_in(made.path.join("unpacked"));
    let mut image = Image::open(&options.image)?;
    let start = begin.as_ref().and_then(|begin| begin.start);
    if let Some(phone) = &options.device {
        // Later somebody can have set the clock, also to a time before the start of the phone.
        if start.is_none() {
            phone::check_start(phone)?;
        }
        image = image.for_phone(phone);
    }
    options.take_screen();
    let mut device = Device::new(&options, image.api);
    device.start = start.unwrap_or(device.start);
    let app_locales = crate::kept::bytes(&crate::services::locale::file(&options.profile));
    let app_locales = String::from_utf8(app_locales).unwrap_or_default();
    let app_theme = crate::services::ui_mode::kept_theme(&options.profile);
    device.change(|state| (state.app_locales, state.app_theme) = (app_locales, app_theme));
    let config = device.state().config(image.api);
    // Nobody else writes into the profile, where an update lies, nor into the files of a page.
    let is_own =
        cfg!(target_family = "wasm") || options.apks.iter().all(|file| file.starts_with(&options.profile));
    let open = if is_own { Chosen::open } else { Chosen::open_foreign };
    let chosen = open(&options.apks, &made.path, &image, &config)?;
    timeline.end(Part::Files);
    let network = crate::services::network::policy(&options.network)?;
    let os = kernel(&options, &image, &chosen, &device, begin.as_ref())?;
    if !has_data {
        os.begin_fresh();
    }
    crate::phone::network::apply(&os, &device.phone(), network);
    crate::services::telephony::write_properties(&os, &Phone::default(), &device.phone());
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
        heap: phone::heap(&device.phone()),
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
    let app =
        InstalledApp::install(chosen, &options.profile, made, &image, &config, options.grant_permissions)?;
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
        heap: phone::heap(&session.device.phone()),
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
    /// Bytes of the Java heap of an app that asks for a large one, and of all others.
    heap: (usize, usize),
    settings: Settings,
    timeline: Arc<Timeline>,
    /// Nothing comes when the app cannot be read.
    given: Receiver<Arc<Session>>,
    tell: SyncSender<Result<Running, Failure>>,
}

/// Threads that Android starts with each process of an app, in this order.
const THREADS: [&str; 7] = [
    "Signal Catcher",
    "perfetto_hprof_listener",
    "Jit thread pool worker thread 0",
    "HeapTaskDaemon",
    "ReferenceQueueDaemon",
    "FinalizerDaemon",
    "FinalizerWatchdogDaemon",
];

/// As many threads for calls from other processes does an app have soon after its start.
const BINDERS: u32 = 3;

fn main_thread(start: Start) {
    let Start {
        image,
        app_folder,
        app_images,
        heap,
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
    os.await_threads(THREADS);
    os.await_threads(binder::names(&os, 1..=BINDERS).iter().map(String::as_str));
    os.await_threads(["Profile Saver"]);
    let mut options = Options::new(image, os);
    (options.heap_max, options.heap_growth) = heap;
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
    phone::settle(env, session)?;
    processor::name_family(env, session)
}
