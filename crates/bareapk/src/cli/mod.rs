#[cfg(test)]
mod manual;
mod memory;
mod setup;
mod timing;

use std::{
    path::{Path, PathBuf},
    process::{ExitCode, Stdio},
    sync::{Arc, Mutex, PoisonError},
};

use bareapk::{
    AppPackage, Event, ExitReason, Failure, FailureKind, LogLevel, Network, OpenPort, OpenPorts, Orientation,
    Phone, Reply, Request, Result, Runtime, SessionInfo, SessionOptions, Theme, actions, engine, links,
    prepare, server, session, setup::Setup,
};
use bareapk_control::{Engine, EngineHost};
use clap::{Args, Parser, Subcommand};

use self::setup::Show;

/// Runs Android apps on this computer without an emulator.
#[derive(Parser)]
#[command(
    name = "bareapk",
    version,
    arg_required_else_help = true,
    after_help = "Documentation: https://bareapk.com/docs"
)]
struct Cli {
    /// Folder for platform files, profiles and the API token, in place of the one of the user.
    #[arg(long, global = true, value_name = "FOLDER")]
    data: Option<PathBuf>,
    /// Program that runs the sessions, in place of this one.
    #[arg(long, global = true, hide = true, value_name = "FILE")]
    session_program: Option<PathBuf>,
    /// Platform folder to use, in place of an installed one.
    #[arg(long, global = true, value_name = "FOLDER")]
    image: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Get the Android platform files from Google, and a browser if there is none. Apps need them. Once is enough.
    Setup {
        /// Android API level. Without it, that of the installed platform, else 34.
        #[arg(long)]
        api: Option<u32>,
        /// Add the libraries for another processor type to the installed platform: x86_64 or armeabi-v7a.
        #[arg(long, value_name = "TYPE", conflicts_with = "package")]
        abi: Option<bareapk_image::Abi>,
        /// Use a package that you downloaded yourself.
        #[arg(long, value_name = "ZIP")]
        package: Vec<PathBuf>,
        /// Get only Vulkan for games on a Mac, 5 MB from Khronos.
        #[arg(long, conflicts_with_all = ["api", "abi", "package", "browser"])]
        vulkan: bool,
        /// Get only what is missing, such as a browser for the web pages of apps on a computer that has none.
        #[arg(long, conflicts_with_all = ["no_browser", "package"])]
        browser: bool,
        /// Get no browser. Without this, a computer that has none gets one.
        #[arg(long)]
        no_browser: bool,
        /// Say that you have read Google's license and accept it.
        #[arg(long)]
        accept_license: bool,
        /// Print each step as a line of JSON, for a program that shows them.
        #[arg(long)]
        json: bool,
    },
    /// Show what an APK is, without starting it.
    Info {
        /// An APK and its splits, or an archive with split APKs.
        #[arg(required = true)]
        apk: Vec<PathBuf>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// Put the icon into the JSON, as a PNG in Base64 with this width and height in pixels.
        #[arg(long, value_name = "SIZE", requires = "json")]
        icon: Option<u32>,
    },
    /// Open an app in a window.
    Run(Box<Run>),
    /// Give a link to the app that waits for it, such as the last address of a page for signing in. The browser of this computer does
    /// this by itself for the schemes of an app with a window.
    Open {
        /// The link, for example org.example.mail:/signed-in?code=5.
        link: String,
    },
    /// Open an app without a window and show what its memory is used for.
    Memory(memory::Arguments),
    /// Start the HTTP API and the MCP server on this computer.
    Serve {
        /// Port on 127.0.0.1.
        #[arg(long, default_value_t = 47400)]
        port: u16,
    },
    /// Serve MCP over standard input and output, for AI clients that start their servers.
    Mcp,
    /// Answer JSON lines on standard input, for the packages of other languages.
    #[command(hide = true)]
    Driver,
    /// Print every action with the JSON schema of its arguments.
    #[command(hide = true)]
    Actions,
    /// Print the token that clients of the HTTP API need.
    Token,
    /// Make the first start of an app as fast as the later ones. It runs for some seconds without a window and a network.
    Prepare {
        /// An APK and its splits, or an archive with split APKs. For a platform folder this makes its start image, as `setup`
        /// does.
        #[arg(required = true)]
        apk: Vec<PathBuf>,
        /// Make the image of an app, from the plan that a session has written.
        #[arg(long, value_name = "PLAN", hide = true)]
        app: Option<PathBuf>,
        /// For apps with 32-bit machine code.
        #[arg(long, hide = true)]
        small: bool,
    },
    /// The process of one app. Programs start it, not people.
    #[command(hide = true)]
    Session,
}

#[derive(Args)]
struct Run {
    /// An APK, or an archive with split APKs (.apks, .xapk, .apkm).
    apk: PathBuf,
    /// Split APKs of the same app.
    splits: Vec<PathBuf>,
    /// Each profile of an app has its own data.
    #[arg(long, default_value = "default")]
    profile: String,
    /// JSON file that describes the phone that the app sees. `bareapk actions` lists its fields under `device`.
    #[arg(long, value_name = "FILE")]
    device: Option<PathBuf>,
    /// Size of the screen in pixels, for example 1080x2400. The window then scales the picture. Without this option the
    /// screen follows the window.
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = size)]
    size: Option<(u32, u32)>,
    /// Density of the screen in dots per inch, for example 420.
    #[arg(long)]
    density: Option<u32>,
    /// Show the bars of a phone: time, battery, back and home.
    #[arg(long)]
    system_bars: bool,
    /// Hold the device sideways.
    #[arg(long)]
    landscape: bool,
    /// Use the dark theme. Without --dark and --light, a window has the theme of this computer.
    #[arg(long, conflicts_with = "light")]
    dark: bool,
    /// Use the light theme.
    #[arg(long)]
    light: bool,
    /// Language, for example de-DE.
    #[arg(long)]
    locale: Option<String>,
    /// Time zone, for example Europe/Berlin.
    #[arg(long, value_name = "ZONE")]
    time_zone: Option<String>,
    /// Say that you have read Google's license and accept it. When the app needs the libraries for another processor type,
    /// BareAPK then gets them without a question.
    #[arg(long)]
    accept_license: bool,
    /// Give the app no network.
    #[arg(long, conflicts_with = "proxy")]
    offline: bool,
    /// Send all connections through a proxy: http://host:port or socks5://user:password@host:port.
    #[arg(long, value_name = "URL")]
    proxy: Option<String>,
    /// Who reaches the servers of the app: off, computer (programs on this computer, through 127.0.0.1) or network (all
    /// computers in the network).
    #[arg(long, value_name = "WHO", default_value = "computer", value_parser = reach)]
    open_ports: OpenPorts,
    /// Activity to open in place of the main one.
    #[arg(long)]
    activity: Option<String>,
    /// ID of a shortcut to open instead of the main activity.
    #[arg(long, value_name = "ID", conflicts_with = "activity")]
    shortcut: Option<String>,
    /// Title of the window in place of the name of the app.
    #[arg(long, conflicts_with = "headless")]
    title: Option<String>,
    /// Show no window. The app is then silent.
    #[arg(long)]
    headless: bool,
    /// Play the sound of an app without a window.
    #[arg(long, conflicts_with = "mute")]
    sound: bool,
    /// Play no sound.
    #[arg(long)]
    mute: bool,
    /// Show the notifications of the app as notifications of this computer.
    #[arg(long, conflicts_with = "headless")]
    notifications: bool,
    /// Draw OpenGL on the processor, without the graphics card.
    #[arg(long)]
    software_graphics: bool,
    /// Let the app hear the microphone of this computer. Without it the app records silence.
    #[arg(long)]
    microphone: bool,
    /// Folder of this computer that the app sees as /sdcard/Computer.
    #[arg(long, value_name = "FOLDER")]
    share: Option<PathBuf>,
    /// Let adb connect to the app on this port of 127.0.0.1. Without a number it takes a free one.
    #[arg(long, value_name = "PORT", num_args = 0..=1, default_missing_value = "0")]
    adb: Option<u16>,
    /// Print how long each part of the start took, and stop the app after its first picture.
    #[arg(long)]
    timing: bool,
    /// Print the log of the app from this level: verbose, debug, info, warn, error.
    #[arg(long, value_name = "LEVEL", value_parser = level)]
    log: Option<LogLevel>,
}

fn size(text: &str) -> Result<(u32, u32), String> {
    let parts = text
        .split_once(['x', 'X'])
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)));
    parts
        .filter(|(width, height)| (1..=16384).contains(width) && (1..=16384).contains(height))
        .ok_or_else(|| "use the form 1080x2400, with sides from 1 to 16384".to_owned())
}

fn reach(text: &str) -> Result<OpenPorts, String> {
    Ok(match text {
        "off" => OpenPorts::Off,
        "computer" => OpenPorts::Computer,
        "network" => OpenPorts::Network,
        _ => return Err("use off, computer or network".to_owned()),
    })
}

fn level(text: &str) -> Result<LogLevel, String> {
    Ok(match text {
        "verbose" => LogLevel::Verbose,
        "debug" => LogLevel::Debug,
        "info" => LogLevel::Info,
        "warn" => LogLevel::Warn,
        "error" => LogLevel::Error,
        _ => return Err("use verbose, debug, info, warn or error".to_owned()),
    })
}

pub fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let mut runtime = match cli.data {
        Some(folder) => Runtime::in_folder(folder)?,
        None => Runtime::open()?,
    };
    if let Some(image) = cli.image {
        runtime = runtime.with_image(image);
    }
    // The sessions run in this program, whatever its name is.
    if let Some(program) = cli.session_program.or_else(|| std::env::current_exe().ok()) {
        runtime = runtime.with_program(program);
    }
    match cli.command {
        Command::Setup { api, abi, package, vulkan, browser, no_browser, accept_license, json } => {
            // Somebody who has all of it wants the files anew, and somebody who lacks only the browser or Vulkan does not.
            let has_browser = no_browser || runtime.browser_status().download_size == 0;
            let again = !browser && !vulkan && has_browser && runtime.missing_vulkan() == 0;
            let what = Setup {
                api,
                abi,
                packages: package,
                again,
                without_browser: no_browser || vulkan,
                vulkan: true,
            };
            let code =
                setup::run(&runtime, &what, accept_license, if json { Show::Json } else { Show::Text })?;
            // The platform files alone are not what somebody wants who asks for the browser.
            let is_done = !browser || runtime.browser_status().installed;
            Ok(if is_done { code } else { ExitCode::FAILURE })
        }
        Command::Info { apk, json, icon } => info(&apk, json, icon),
        Command::Run(run) => open(&runtime, *run),
        Command::Open { link } => links::deliver(&runtime, &link).map(|()| ExitCode::SUCCESS),
        Command::Memory(arguments) => memory::run(&runtime, arguments),
        Command::Serve { port } => serve(runtime, port),
        Command::Mcp => {
            let failed = |error| Failure::new(FailureKind::Internal, format!("the client is gone: {error}"));
            server::serve_stdio(&server::Sessions::new(runtime)).map_err(failed)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Driver => {
            let failed = |error| Failure::new(FailureKind::Internal, format!("the client is gone: {error}"));
            server::serve_driver(server::Sessions::new(runtime), std::io::stdin().lock(), std::io::stdout())
                .map_err(failed)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Actions => {
            println!("{:#}", actions::describe());
            Ok(ExitCode::SUCCESS)
        }
        Command::Token => {
            println!("{}", server::token(runtime.data_folder())?);
            Ok(ExitCode::SUCCESS)
        }
        Command::Prepare { apk, app, small } => {
            let addresses = if small { prepare::Addresses::Bits32 } else { prepare::Addresses::Bits64 };
            let made = match (&apk[..], app) {
                ([platform], Some(plan)) => prepare::run_for_app(platform, &plan, addresses)?,
                ([platform], None) if platform.is_dir() => prepare::run(platform, addresses)?,
                ([base, splits @ ..], _) => {
                    splits.iter().fold(runtime.app(base), |app, split| app.split(split)).prepare()?;
                    let nothing = "Sessions on this system use no images, so there was nothing to do";
                    (!bareapk_framework::USES_START_IMAGE).then(|| nothing.into())
                }
                ([], _) => None,
            };
            made.iter().for_each(|made| println!("{made}"));
            Ok(ExitCode::SUCCESS)
        }
        Command::Session => {
            let served = session::serve(std::io::stdin(), std::io::stdout(), engine::start);
            bareapk_framework::wait_for_saves(LAST_SAVES);
            served?;
            bareapk_mem::end_process(0)
        }
    }
}

/// How long the last files of a session may take to get to the disk.
const LAST_SAVES: std::time::Duration = std::time::Duration::from_secs(5);

fn info(files: &[PathBuf], json: bool, icon: Option<u32>) -> Result<ExitCode> {
    let app = AppPackage::inspect(files, icon)?;
    if json {
        println!("{:#}", serde_json::json!(app));
        return Ok(ExitCode::SUCCESS);
    }
    println!("{} {}", app.label, app.version_name);
    println!("Package      {} ({})", app.package, app.version_code);
    println!("Android API  {} or newer, made for {}", app.min_sdk, app.target_sdk);
    println!("Processors   {}", if app.abis.is_empty() { "all".to_owned() } else { app.abis.join(", ") });
    println!("Activity     {}", app.main_activity.as_deref().unwrap_or("none"));
    for signer in &app.signers {
        println!("Signed by    {signer}");
    }
    for older in &app.lineage {
        println!("Before       {older}");
    }
    if let Some(error) = &app.signature_error {
        println!("Signature    not valid: {error}");
    }
    for permission in &app.permissions {
        println!("Permission   {permission}");
    }
    Ok(ExitCode::SUCCESS)
}

/// The file for `--device`.
fn read_phone(file: &Path) -> Result<Phone> {
    let refuse =
        |why: String| Failure::new(FailureKind::InvalidRequest, format!("{}: {why}", file.display()));
    let text = std::fs::read_to_string(file).map_err(|error| refuse(error.to_string()))?;
    let json = serde_json::from_str(&text).map_err(|error| refuse(format!("this is not JSON: {error}")))?;
    Phone::read(&json)
}

fn open(runtime: &Runtime, run: Run) -> Result<ExitCode> {
    let (width, height) = run.size.unzip();
    let mut app = runtime
        .app(run.apk)
        .size(width, height, run.density)
        .profile(run.profile)
        .fixed_screen(run.size.is_some() || run.density.is_some())
        .system_bars(run.system_bars)
        .host_notifications(run.notifications)
        .orientation(if run.landscape { Orientation::Landscape } else { Orientation::Portrait })
        .theme(if run.dark { Theme::Dark } else { Theme::Light })
        .follow_theme(!run.dark && !run.light)
        .network(match (run.offline, run.proxy) {
            (true, _) => Network::Off,
            (false, Some(url)) => Network::Proxy { url },
            (false, None) => Network::Host,
        })
        .open_ports(run.open_ports)
        .software_graphics(run.software_graphics)
        .window(!run.headless)
        .microphone(run.microphone);
    for split in run.splits {
        app = app.split(split);
    }
    if let Some(file) = run.device {
        app = app.device(read_phone(&file)?);
    }
    if let Some(locale) = run.locale {
        app = app.locale(locale);
    }
    if let Some(zone) = run.time_zone {
        app = app.time_zone(zone);
    }
    if let Some(activity) = run.activity {
        app = app.activity(activity);
    }
    if let Some(id) = run.shortcut {
        app = app.shortcut(id);
    }
    if let Some(title) = run.title {
        app = app.title(title);
    }
    if run.sound || run.mute {
        app = app.sound(run.sound);
    }
    app = app.commands(true);
    if let Some(folder) = run.share {
        app = app.shared_folder(folder);
    }
    if let Some(port) = run.adb {
        app = app.adb(port);
    }
    let (level, headless, timing) = (run.log, run.headless, run.timing);
    let known = Mutex::new(Vec::new());
    // The app runs in this process. Nobody else controls it, and a second process would only take memory.
    let reason = session::run_here(app.options()?, start, move |event, running| match event {
        Event::Log(line) if level.is_some_and(|level| line.level >= level) => {
            println!("{} {}: {}", line.level.letter(), line.tag, line.message);
        }
        // A window opens it in the browser.
        Event::OpenUrl { url } if headless => eprintln!("The app opens {url}"),
        Event::OpenPorts { ports } => tell_ports(&known, ports),
        Event::Needs { message, .. } => eprintln!("{message}"),
        Event::OpenApp { path } => {
            if let Err(failure) = open_another(&[path]) {
                eprintln!("error: {failure}");
            }
        }
        Event::InstallApp { number, files, .. } => running.later(move |engine| {
            let error = open_another(&files).err().map(|failure| failure.message);
            // An app that has ended meanwhile needs no answer.
            let _ = engine.handle(Request::InstallAnswer { number, error });
        }),
        Event::FirstFrame { .. } if timing => running.later(|engine| {
            if let Ok((Reply::Stats(stats), _)) = engine.handle(Request::Stats) {
                timing::print(&stats.start);
            }
            let _ = engine.handle(Request::Stop);
        }),
        _ => {}
    });
    bareapk_framework::wait_for_saves(LAST_SAVES);
    let reason = match reason {
        // The user can get the libraries for the processor type of the app at once.
        Err(failure) if setup::can_add(&failure, run.accept_license) => {
            eprintln!("{failure}.");
            setup::add(runtime, &failure, run.accept_license)?;
            return again();
        }
        other => other?,
    };
    bareapk_mem::end_process(match reason {
        ExitReason::Stopped => 0,
        ExitReason::Finished { code } => u8::try_from(code).unwrap_or(1),
        ExitReason::Crashed { trace } => {
            eprintln!("The app has crashed.\n{trace}");
            1
        }
    })
}

/// Prints the servers of the app that are new.
fn tell_ports(known: &Mutex<Vec<OpenPort>>, ports: Vec<OpenPort>) {
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    for port in ports.iter().filter(|port| !known.contains(*port)) {
        eprintln!("Port {} of the app is port {} of this computer", port.app, port.computer);
    }
    *known = ports;
}

/// Runs the same command in another process, because one process can have only one session.
fn again() -> Result<ExitCode> {
    let failed = |error| Failure::new(FailureKind::Internal, format!("cannot start the app again: {error}"));
    let mut command = std::process::Command::new(std::env::current_exe().map_err(failed)?);
    let status = command.args(std::env::args_os().skip(1)).status().map_err(failed)?;
    Ok(status.code().and_then(|code| u8::try_from(code).ok()).map_or(ExitCode::FAILURE, ExitCode::from))
}

/// Starts the engine and says how `adb` reaches it.
fn start(options: SessionOptions, host: Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>> {
    let engine = engine::start(options, host)?;
    if let (Reply::Info(SessionInfo { adb: Some(address), .. }), _) = engine.handle(Request::Info)? {
        let port = address.rsplit_once(':').and_then(|(_, port)| port.parse().ok());
        match port.and_then(bareapk_adb::emulator_name) {
            Some(name) => eprintln!("adb -s {name}"),
            None => eprintln!("adb connect {address}"),
        }
    }
    Ok(engine)
}

/// Runs another app beside this one, with the same platform and data.
fn open_another(files: &[PathBuf]) -> Result<()> {
    let failed = |error| Failure::new(FailureKind::Internal, format!("cannot open another app: {error}"));
    let mut command = std::process::Command::new(std::env::current_exe().map_err(failed)?);
    // The options before the command are the same for every app.
    command.args(std::env::args_os().skip(1).take_while(|argument| argument != "run"));
    command.arg("run").args(files).stdin(Stdio::null()).spawn().map_err(failed)?;
    Ok(())
}

fn serve(runtime: Runtime, port: u16) -> Result<ExitCode> {
    let failed = |error| Failure::new(FailureKind::Internal, format!("cannot start the server: {error}"));
    let stop = async {
        // Without a signal handler the server runs until the process ends, which is what a failure here means.
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let ready = |address| {
        println!("BareAPK listens on http://{address}. MCP is at http://{address}/mcp.");
        println!(
            "`bareapk token` prints the token that each request needs. Ctrl+C stops the server and its apps."
        );
    };
    tokio::runtime::Runtime::new().map_err(failed)?.block_on(server::serve(runtime, port, ready, stop))?;
    Ok(ExitCode::SUCCESS)
}
