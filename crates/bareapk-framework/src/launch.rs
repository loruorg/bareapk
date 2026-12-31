//! Starts a session: the files and properties of the device, the runtime, and the main thread of the app.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

use bareapk_control::{EngineHost, Event, ExitReason, Failure, FailureKind, LogLevel, SessionOptions};
use bareapk_jit::Keeper;
use bareapk_os::{AndroidLayout, HostFolder, Mount, Os, OsConfig};
use bareapk_vm::{Env, Options, Registry, Thrown, Value, Vm};

use crate::app::InstalledApp;
use crate::callback::callback;
use crate::device::Device;
use crate::engine::Settings;
use crate::image::Image;
use crate::session::{Log, Session};

/// Where an app finds the folder of the computer that the user shares with it.
pub(crate) const COMPUTER: &str = "/storage/emulated/0/Computer";
/// As the main thread of a device, with room for deep views.
const MAIN_STACK: usize = 64 << 20;
/// The Java heap of an app that asks for a large one, and that of all others, as on a phone with 8 GB.
const LARGE_HEAP: usize = 512 << 20;
const HEAP: usize = 256 << 20;

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::Internal, error.to_string())
}

/// `name=value` lines of a property file. Lines with `import` or `#` are left out.
fn read_properties(path: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines = text.lines().filter(|l| !l.starts_with('#'));
    lines.filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect()
}

/// The properties of the platform, and what this device says about itself.
pub(crate) fn properties(options: &SessionOptions, image: &Image, device: &Device) -> Vec<(String, String)> {
    let mut out = read_properties(&image.path("etc/build.prop"));
    let state = device.state();
    let list = |wide: Option<bool>| {
        let abis = image.abis.iter().filter_map(|name| bareapk_native::Abi::from_name(name));
        let mut names: Vec<_> =
            abis.filter(|abi| wide.is_none_or(|w| w == abi.is_wide())).map(|abi| abi.name()).collect();
        // Every device with the newer 32-bit type also runs libraries for the older one.
        if names.contains(&"armeabi-v7a") {
            names.push("armeabi");
        }
        names.join(",")
    };
    let zone = options.time_zone.clone().or_else(host_time_zone).unwrap_or_else(|| "UTC".into());
    let product =
        |name: &str| out.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).unwrap_or_default();
    let fingerprint = product("ro.system.build.fingerprint");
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
        ("ro.build.fingerprint", &fingerprint),
        // Developer builds of the platform run slow checks.
        ("ro.build.type", "user"),
        // An app writes its update into files. Without this it goes through a socket and a thread that copies it.
        ("fw.revocable_fd", "true"),
        ("ro.debuggable", "0"),
        ("ro.secure", "1"),
        ("ro.product.cpu.abi", image.abis.first().map_or("", String::as_str)),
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
    for (name, value) in own {
        out.retain(|(k, _)| k != name);
        out.push((name.to_owned(), value.to_owned()));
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
    app: &InstalledApp,
    device: &Device,
    begin: Option<&Begin>,
) -> Result<Arc<Os>, Failure> {
    let layout = AndroidLayout {
        image: options.image.clone(),
        profile: options.profile.clone(),
        package: app.package().to_owned(),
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
    config.properties = properties(options, image, device);
    if let Some(begin) = begin {
        config.identity.pid = begin.pid;
        if let Some(waiting) = &begin.waiting {
            config.process_name.clone_from(&waiting.process);
        }
    }
    for library in &app.libraries {
        // The image has the classes without the JAR around them. The runtime opens both forms.
        if let [file] = &library.files[..] {
            config.mounts.push(Mount::host(library.jar.clone(), HostFolder::read_only(image.path(file))));
        }
    }
    if let Some(folder) = &app.unpacked {
        // An app can have a program among its libraries.
        let folder = HostFolder { file_mode: 0o755, ..HostFolder::read_only(folder) };
        config.mounts.push(Mount::host(app.library_dir(), folder));
    }
    if let Some(folder) = &options.shared_folder {
        let uid = config.identity.uid;
        config.mounts.push(Mount::host(COMPUTER, HostFolder::shared(folder, uid)));
    }
    let os = Os::new(config).map_err(|e| fail("the session", e))?;
    os.use_null_streams().map_err(|e| fail("the standard streams", e))?;
    Ok(os)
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
    /// None on processors that the compiler does not know.
    pub keeper: Option<Keeper>,
}

/// The start of a process other than the first one.
pub(crate) struct Begin {
    pub pid: i32,
    /// The log of the device goes on.
    pub log: Arc<Log>,
    /// None after an update of the app, which starts as from the home screen.
    pub waiting: Option<Waiting>,
}

/// An activity that waits for its process.
#[derive(Clone, Debug)]
pub(crate) struct Waiting {
    /// `android:process` of the activity.
    pub process: String,
    /// The intent that opens it, in the form of a `Parcel`.
    pub intent: Vec<u8>,
}

/// Where the images of the app are, in the folder of its data.
fn app_images(profile: &Path) -> std::path::PathBuf {
    profile.join("app").join("image")
}

pub(crate) fn start(
    options: SessionOptions,
    host: Arc<dyn EngineHost>,
    settings: Settings,
    begin: Option<Begin>,
) -> Result<Started, Failure> {
    if options.trace_memory {
        bareapk_mem::trace_allocations();
    }
    if options.apks.is_empty() {
        return Err(Failure::new(FailureKind::InvalidRequest, "no APK is given"));
    }
    bareapk_vm::bring_program_ahead(&app_images(&options.profile));
    // Thousands of entries, which need nothing of the session. The runtime takes them when all other things are ready.
    let natives = std::thread::Builder::new().name("natives".into()).spawn(registry).ok();
    std::fs::create_dir_all(&options.profile)
        .map_err(|e| internal(format!("cannot make the folder {}: {e}", options.profile.display())))?;
    bareapk_mem::keep_unpacked_files_in(options.profile.join("app").join("unpacked"));
    let image = Image::open(&options.image)?;
    let device = Device::new(&options, image.api);
    let app_locales =
        std::fs::read_to_string(crate::services::locale::file(&options.profile)).unwrap_or_default();
    let app_theme = crate::services::power::kept_theme(&options.profile);
    device.change(|state| (state.app_locales, state.app_theme) = (app_locales, app_theme));
    let config = device.state().config(image.api);
    let app =
        InstalledApp::install(&options.apks, &options.profile, &image, &config, options.grant_permissions)?;
    let network = crate::services::network::policy(&options.network)?;
    let os = kernel(&options, &image, &app, &device, begin.as_ref())?;
    os.set_network_policy(network);
    os.set_open_ports(crate::services::network::open_ports(options.open_ports));
    let session = Session::new(options, host, app, device, os.clone(), begin);
    let hears = Arc::downgrade(&session);
    os.set_port_sink(Box::new(move |ports| {
        if let Some(session) = hears.upgrade() {
            session.host.event(Event::OpenPorts { ports: crate::services::network::shown_ports(ports) });
        }
    }));

    let (tell, told) = sync_channel(1);
    let own = session.clone();
    bareapk_mem::spawn("main", MAIN_STACK, move || main_thread(&own, os, natives, settings, &tell))
        .map_err(|e| internal(format!("no main thread: {e}")))?;
    let (vm, keeper) = told.recv().map_err(|_| internal("the runtime ended while it started"))??;
    Ok(Started { session, vm, keeper })
}

/// A runtime that can run code now, with its compiler.
type Ready = (Arc<Vm>, Option<Keeper>);

fn main_thread(
    session: &Arc<Session>,
    os: Arc<Os>,
    natives: Option<JoinHandle<Registry>>,
    settings: Settings,
    tell: &SyncSender<Result<Ready, Failure>>,
) {
    // Apps ask whether they are on the main thread by comparing its number with that of the process.
    os.become_main_thread();
    let mut options = Options::new(session.options.image.clone(), os);
    options.heap_max = LARGE_HEAP;
    options.heap_growth = HEAP;
    options.unpacked_dex = Some(session.options.profile.join("app").join("dex"));
    options.app_images = Some(app_images(&session.options.profile));
    options.lists_code = settings.lists_code;
    options.start_images = settings.start_image.then(|| crate::start::images(&session.options.image));
    // Without the thread the work is done here.
    let natives = natives.and_then(|thread| thread.join().ok()).unwrap_or_else(registry);
    let env = match Vm::start(options, natives) {
        Ok(env) => env,
        Err(error) => {
            // The caller waits for this answer, so it is there.
            let _ = tell.send(Err(internal(error)));
            return;
        }
    };
    // The interpreter runs everything on processors that the compiler does not know.
    let keeper = bareapk_jit::install(env.vm(), settings.compiler)
        .inspect_err(|error| eprintln!("no compiler for Java code: {error}"))
        .ok();
    let with = if env.vm().has_start_image() { "with the start image" } else { "without a start image" };
    session.log.write(0, LogLevel::Info, "BareAPK".into(), format!("The session begins {with}"));
    session.attach(env.vm());
    crate::linker::connect(env.vm(), session);
    crate::quiet::watch(env.vm());
    let _ = tell.send(Ok((env.vm().clone(), keeper)));
    let ending = session.clone();
    env.vm().on_exit(move |code| ending.end(ExitReason::Finished { code }));
    session.host.event(Event::Started { package: session.app.package().to_owned() });
    let reason = match run(&env, session) {
        // The main looper never ends by itself.
        Ok(()) => ExitReason::Finished { code: 0 },
        // Another process has taken the place of this one, or nobody has the app any more.
        Err(_) if env.vm().is_over() => return,
        Err(thrown) => ExitReason::Crashed { trace: env.describe(env.catch(thrown)) },
    };
    session.end(reason);
}

/// What the zygote does for a new app process, then the main method of every app.
fn run(env: &Env, session: &Session) -> Result<(), Thrown> {
    env.run_steps(crate::start::STEPS)?;
    env.call_static::<()>("com/android/internal/os/RuntimeInit", "commonInit", "()V", ())?;
    let runtime =
        env.call_static("dalvik/system/VMRuntime", "getRuntime", "()Ldalvik/system/VMRuntime;", ())?;
    env.call::<()>(runtime, "setTargetSdkVersion", "(I)V", (session.app.manifest.target_sdk,))?;
    // The full table of file types. Without it the core library knows only six of them.
    let types = callback(env, "java/util/function/Supplier", |env, _| {
        const MAP: &str = "()Llibcore/content/type/MimeMap;";
        env.call_static("android/content/type/DefaultMimeMapFactory", "create", MAP, ()).map(Value::Ref)
    })?;
    let descriptor = "(Ljava/util/function/Supplier;)V";
    env.call_static::<()>("libcore/content/type/MimeMap", "setDefaultSupplier", descriptor, (types,))?;
    if let Some(window) = session.host.window() {
        session.device.change(|state| {
            (state.display.width, state.display.height) = (window.width.max(1), window.height.max(1));
            state.display.density = window.density.max(1);
        });
    }
    let arguments = env.new_string_array::<&str>(&[])?;
    env.call_static("android/app/ActivityThread", "main", "([Ljava/lang/String;)V", (arguments,))
}
