//! `dumpsys`: the state of services as text, in the form that tools look for.

mod display;

use bareapk_control::phone::{Battery, BatteryHealth, BatteryStatus, Plugged};
use bareapk_control::{NotificationInfo, Reply, Request, SessionInfo, Stats};

use super::ask;
use super::screen::info;
use crate::commands::processes;
use crate::device::{ActivityState, ServiceState};
use crate::io::{Done, Stop};
use crate::run::Env;

const NAMES: [&str; 16] = [
    "activity",
    "alarm",
    "battery",
    "cpuinfo",
    "dbinfo",
    "deviceidle",
    "display",
    "gfxinfo",
    "input",
    "input_method",
    "meminfo",
    "notification",
    "package",
    "power",
    "user",
    "window",
];

/// The one user of the device, who is its owner.
const USERS: &str = "Current user: 0
Users:
  UserInfo{0:Owner:4c13} serialNo=0 isPrimary=true
    Type: android.os.usertype.full.SYSTEM
    Flags: 19475 (ADMIN|FULL|INITIALIZED|MAIN|PRIMARY|SYSTEM)
    State: RUNNING_UNLOCKED
    Created: <unknown>
    Has profile owner: false
    Restrictions:
      none
    Effective restrictions:
      none

  Device owner id:-10000
  Device managed: false

  Max users: 1 (limit reached: true)
  Supports switchable users: false

  User types (1 types):
    android.os.usertype.full.SYSTEM:
        mName: android.os.usertype.full.SYSTEM
        mBaseType: FULL|SYSTEM
        mEnabled: true
        mMaxAllowed: 1
        mMaxAllowedPerParent: -1

";

pub(super) fn dumpsys(env: &mut Env, arguments: &[String]) -> Done {
    let mut arguments = arguments;
    while let Some(first) = arguments.first().filter(|a| a.starts_with('-')) {
        match first.as_str() {
            "-l" => {
                env.print(format!("Currently running services:\n  {}\n", NAMES.join("\n  ")))?;
                return Ok(0);
            }
            "-t" | "-T" | "--priority" => arguments = arguments.get(2..).unwrap_or_default(),
            _ => arguments = &arguments[1..],
        }
    }
    let Some((name, rest)) = arguments.split_first() else {
        for name in NAMES {
            env.print(format!("{}\nDUMP OF SERVICE {name}:\n", "-".repeat(79)))?;
            dump(env, name, &[])?;
        }
        return Ok(0);
    };
    if !NAMES.contains(&name.as_str())
        && ![
            "wifi",
            "connectivity",
            "dropbox",
            "netstats",
            "location",
            "audio",
            "media.audio_flinger",
            "media.player",
            "media_session",
            "telephony.registry",
            "SurfaceFlinger",
            "batterystats",
        ]
        .contains(&name.as_str())
    {
        return env.fail(0, format!("Can't find service: {name}"));
    }
    dump(env, name, rest)
}

/// `package/.Name` of a class.
fn short(package: &str, class: &str) -> String {
    format!("{package}/{}", class.strip_prefix(package).filter(|c| c.starts_with('.')).unwrap_or(class))
}

/// What a service says to an app that may not see its state. None for those who may.
fn refusal(env: &Env, name: &str) -> Option<String> {
    const DUMP: &str = "android.permission.DUMP";
    let app = env.device.app();
    if env.user.uid < bareapk_os::FIRST_APP
        || app.permissions.iter().any(|(p, granted)| p == DUMP && *granted)
    {
        return None;
    }
    let service = match name {
        "activity" => "ActivityManager",
        "alarm" => "AlarmManagerService",
        "battery" => "BatteryService",
        "deviceidle" => "DeviceIdleController",
        "display" => "DisplayManagerService",
        "input" => "InputManager",
        "input_method" => "InputMethodManagerService",
        "notification" => "NotificationService",
        "package" => "PackageManager",
        "power" => "PowerManagerService",
        "window" => "WindowManager",
        other => other,
    };
    let (pid, uid) = (env.os().getpid(), env.user.uid);
    Some(format!(
        "Permission Denial: can't dump {service} from from pid={pid}, uid={uid} due to missing {DUMP} permission\n"
    ))
}

fn dump(env: &mut Env, name: &str, rest: &[String]) -> Done {
    if let Some(text) = refusal(env, name) {
        env.print(text)?;
        return Ok(0);
    }
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    let text = match name {
        "activity" => match words[..] {
            ["services" | "service", ref names @ ..] => services(env, names),
            ["processes" | "p" | "oom", ..] => processes(env),
            ["top", ..] => top(env),
            _ => activities(env) + &services(env, &[]),
        },
        "battery" if !words.is_empty() => return super::settings::battery(env, rest),
        "battery" => battery(&env.device.battery()),
        "window" => window(env, &words),
        "display" => display::display(&env.device.screen()),
        "input" => input(env),
        "input_method" => {
            "Current Input Method Manager state:\n  mInputShown=false\n  mCurMethodId=null\n".to_owned()
        }
        "power" => {
            let awake = !super::settings::is_paused(env);
            format!(
                "POWER MANAGER (dumpsys power)\n\nPower Manager State:\n  mWakefulness={}\n  mIsPowered={}\n  mStayOn=false\n\
                 Display Power: state={}\n",
                if awake { "Awake" } else { "Asleep" },
                env.device.battery().plugged != Some(Plugged::None),
                if awake { "ON" } else { "OFF" }
            )
        }
        "package" => match words.iter().find(|w| !w.starts_with('-')) {
            Some(name) => package(env, name),
            None => package(env, &env.device.app().package),
        },
        "dbinfo" => databases(env, &words),
        "meminfo" => memory(env, &words),
        "gfxinfo" => graphics(env),
        "SurfaceFlinger" => env.device.card(),
        "cpuinfo" => {
            let stats = stats(env);
            let share = stats.cpu_ms as f64 * 100.0 / stats.uptime_ms.max(1) as f64;
            let app = env.device.app();
            format!(
                "Load: {}\nCPU usage from {}ms to 0ms ago:\n  {share:.1}% {}/{}: {share:.1}% user + 0% kernel\n{share:.1}% TOTAL\n",
                env.os().sysinfo().loads.map(|l| format!("{l:.2}")).join(" / "),
                stats.uptime_ms,
                env.os().getpid(),
                app.package
            )
        }
        "notification" => notifications(env),
        "audio" | "media.audio_flinger" | "media.player" => env.device.command(name, &[]).unwrap_or_default(),
        "user" => USERS.to_owned(),
        "deviceidle" if !words.is_empty() => return super::settings::of_service(env, name, rest),
        "deviceidle" => {
            let state = |kind: &str| {
                let words = ["get".to_owned(), kind.to_owned()];
                env.device.command(name, &words).ok().filter(|s| !s.is_empty()).unwrap_or("ACTIVE\n".into())
            };
            format!("  mState={}  mLightState={}", state("deep"), state("light"))
        }
        // There is no phone, so nobody calls.
        "telephony.registry" => {
            "last known state:\n  Phone Id=0\n    mCallState=0\n    mRingingCallState=0\n    mCallIncomingNumber=\n    \
             mDataConnectionState=0\n"
                .to_owned()
        }
        _ => String::new(),
    };
    env.print(text)?;
    Ok(0)
}

pub(super) fn activities(env: &Env) -> String {
    let app = env.device.app();
    let all = env.device.activities();
    let mut out = String::from(
        "ACTIVITY MANAGER ACTIVITIES (dumpsys activity activities)\nDisplay #0 (activities from top to bottom):\n",
    );
    out += &format!("  * Task{{1 #1 type=standard A={}:{}}}\n", app.uid, app.package);
    let record = |i: usize, a: &ActivityState| {
        format!("ActivityRecord{{{:x} u0 {} t1}}", i + 1, short(&a.package, &a.class))
    };
    for (i, a) in all.iter().enumerate() {
        out += &format!(
            "    * Hist  #{}: {}\n      packageName={} processName={}\n      Intent {{ {} }}\n      state={} \n",
            all.len() - 1 - i,
            record(i, a),
            a.package,
            a.package,
            a.intent,
            a.state
        );
    }
    let resumed = all.iter().position(|a| a.state == "RESUMED");
    let shown = resumed.map_or_else(|| "null".to_owned(), |i| record(i, &all[i]));
    out + &format!("\n  topResumedActivity={shown}\n  ResumedActivity: {shown}\n  mFocusedApp={shown}\n\n")
}

/// The activities with their processes. Scripts take the last one for the one in front.
fn top(env: &Env) -> String {
    let app = env.device.app();
    let running = processes::processes(env);
    let mut out = format!("TASK {}:{} id=1 userId=0\n", app.uid, app.package);
    for (i, a) in env.device.activities().iter().enumerate().rev() {
        let Some(process) = running.iter().find(|p| p.name == a.package) else { continue };
        out += &format!("  ACTIVITY {} {:x} pid={}\n", short(&a.package, &a.class), i + 1, process.pid);
    }
    out
}

/// The processes of packages. Packages that share one have its number.
fn processes(env: &Env) -> String {
    let uid = env.device.app().uid;
    let running = env.device.running();
    let mut out = String::from("ACTIVITY MANAGER RUNNING PROCESSES (dumpsys activity processes)\n");
    let is_of_package = |name: &str| running.iter().any(|p| name.split(':').next() == Some(p));
    for (i, p) in processes::processes(env).iter().filter(|p| is_of_package(&p.name)).enumerate() {
        out += &format!("  *APP* UID {uid} ProcessRecord{{{:x} {}:{}/u0a100}}\n", i + 1, p.pid, p.name);
    }
    out
}

/// The services that run. With `names`, only those that have one of them in their package and class.
fn services(env: &Env, names: &[&str]) -> String {
    let names: Vec<String> = names.iter().filter(|n| !n.starts_with('-')).map(|n| n.to_lowercase()).collect();
    let is_asked = |s: &ServiceState| {
        let forms = [format!("{}/{}", s.package, s.class), short(&s.package, &s.class)];
        names.is_empty() || names.iter().any(|n| forms.iter().any(|f| f.to_lowercase().contains(n)))
    };
    let mut all = env.device.services();
    all.retain(is_asked);
    let mut out = String::from("ACTIVITY MANAGER SERVICES (dumpsys activity services)\n");
    if all.is_empty() {
        return out + "  (nothing)\n";
    }
    out += "  User 0 active services:\n";
    for (i, service) in all.iter().enumerate() {
        let (package, name) = (&service.package, short(&service.package, &service.class));
        out += &format!(
            "  * ServiceRecord{{{:x} u0 {name}}}\n    intent={{cmp={name}}}\n    packageName={package}\n    processName={package}\n    \
             app=ProcessRecord{{1 {}:{package}/u0a100}}\n",
            i + 1,
            env.os().getpid(),
        );
        if let Some(id) = service.foreground {
            out += &format!("    isForeground=true foregroundId={id}\n");
        }
        out += &format!("    startRequested={}\n", service.started);
    }
    out
}

fn battery(battery: &Battery) -> String {
    let plugged = battery.plugged.unwrap_or(Plugged::None);
    let is = |kind| plugged == kind;
    // `BatteryManager.BATTERY_STATUS_*` and `BATTERY_HEALTH_*`.
    let status = match battery.status {
        None => 1,
        Some(BatteryStatus::Charging) => 2,
        Some(BatteryStatus::Discharging) => 3,
        Some(BatteryStatus::NotCharging) => 4,
        Some(BatteryStatus::Full) => 5,
    };
    let health = match battery.health {
        None => 1,
        Some(BatteryHealth::Good) => 2,
        Some(BatteryHealth::Overheat) => 3,
        Some(BatteryHealth::Dead) => 4,
        Some(BatteryHealth::OverVoltage) => 5,
        Some(BatteryHealth::Cold) => 7,
    };
    let percent = battery.percent.unwrap_or_default();
    let charge = battery.capacity_mah.unwrap_or_default() * 10 * u64::from(percent);
    format!(
        "Current Battery Service state:\n  AC powered: {}\n  USB powered: {}\n  Wireless powered: {}\n  \
         Dock powered: false\n  Max charging current: 0\n  Max charging voltage: 0\n  Charge counter: {charge}\n  \
         status: {status}\n  health: {health}\n  present: true\n  level: {percent}\n  scale: 100\n  voltage: {}\n  \
         temperature: {}\n  technology: {}\n",
        is(Plugged::Ac),
        is(Plugged::Usb),
        is(Plugged::Wireless),
        battery.voltage_mv.unwrap_or_default(),
        (battery.temperature.unwrap_or_default() * 10.0).round(),
        battery.technology.as_deref().unwrap_or_default(),
    )
}

fn window(env: &Env, words: &[&str]) -> String {
    let resumed = env.device.activities().into_iter().find(|a| a.state == "RESUMED");
    let name = resumed.map(|a| format!("{}/{}", a.package, a.class));
    let shown = name.map_or_else(|| "null".to_owned(), |n| format!("Window{{1 u0 {n}}}"));
    let mut out = String::new();
    if words.first().is_none_or(|w| ["displays", "d", "all", "a"].contains(w)) {
        out += &display::of_windows(&env.device.screen());
    }
    out + &format!(
        "WINDOW MANAGER WINDOWS (dumpsys window windows)\n  mCurrentFocus={shown}\n  mFocusedApp=ActivityRecord{}\n  \
         mTopFullscreenOpaqueWindowState={shown}\n  mDreamingLockscreen=false mShowingLockscreen=false isStatusBarKeyguard=false\n",
        shown.trim_start_matches("Window")
    )
}

fn turn(info: &SessionInfo) -> u32 {
    use bareapk_control::Orientation::*;
    match info.orientation {
        Portrait => 0,
        Landscape => 1,
        ReversePortrait => 2,
        ReverseLandscape => 3,
    }
}

fn input(env: &Env) -> String {
    let Some(i) = info(env) else { return String::new() };
    format!(
        "INPUT MANAGER (dumpsys input)\n\nInput Manager State:\n  Interactive: true\nInput Reader State:\n  Device 1: Touch screen\n    \
         Viewport INTERNAL: displayId=0, orientation={}, logicalFrame=[0, 0, {w}, {h}], physicalFrame=[0, 0, {w}, {h}], \
         deviceSize=[{w}, {h}]\n      SurfaceOrientation: {}\n",
        turn(&i),
        turn(&i),
        w = i.width,
        h = i.height
    )
}

/// The configuration as `am get-config` prints it.
pub(super) fn configuration(env: &Env) -> Result<(), Stop> {
    let Some(i) = info(env) else { return Ok(()) };
    let (screen, dp) = (env.device.screen(), |n: u32| n * 160 / i.density.max(1));
    let locale = env.os().property("persist.sys.locale").unwrap_or_else(|| "en-US".into());
    let (w, h) = (dp(i.width), dp(i.height));
    env.print(format!(
        "config: {}-ldltr-sw{}dp-w{w}dp-h{h}dp-normal-long-notround-{}-{}-{}-notnight-{}dpi-finger-keyshidden-nokeys-navhidden-nonav-v{}\nabi: {}\n",
        locale.replacen('-', "-r", 1),
        w.min(h),
        if screen.is_wide_color { "widecg" } else { "nowidecg" },
        if screen.hdr.is_empty() { "lowdr" } else { "highdr" },
        if i.width > i.height { "land" } else { "port" },
        i.density,
        i.api_level,
        i.abi.as_deref().unwrap_or("arm64-v8a")
    ))
}

pub(super) fn package(env: &Env, name: &str) -> String {
    let all = env.device.packages().into_iter().chain(env.device.others());
    let Some(app) = all.into_iter().find(|p| p.package == name) else {
        return format!("Unable to find package: {name}\n");
    };
    let zone = |ms: i64| crate::time::local(env.os(), None, ms / 1000).format("%Y-%m-%d %H:%M:%S");
    let folder = app.apks.first().and_then(|p| p.rsplit_once('/')).map_or("", |(f, _)| f);
    let mut out = String::from("Activity Resolver Table:\n  Non-Data Actions:\n");
    if let Some(main) = &app.main_activity {
        out += &format!(
            "      android.intent.action.MAIN:\n        1 {} filter 1\n          Action: \"android.intent.action.MAIN\"\n          \
             Category: \"android.intent.category.LAUNCHER\"\n",
            short(&app.package, main)
        );
    }
    let flags = match (app.is_system, app.debuggable) {
        (true, _) => "SYSTEM HAS_CODE ALLOW_CLEAR_USER_DATA",
        (false, true) => "DEBUGGABLE HAS_CODE ALLOW_CLEAR_USER_DATA",
        (false, false) => "HAS_CODE ALLOW_CLEAR_USER_DATA",
    };
    out += &format!(
        "\nPackages:\n  Package [{0}] (1):\n    userId={1}\n    pkg=Package{{1 {0}}}\n    codePath={folder}\n    resourcePath={folder}\n    \
         primaryCpuAbi={2}\n    secondaryCpuAbi=null\n    versionCode={3} minSdk={4} targetSdk={5}\n    versionName={6}\n    \
         flags=[ {flags} ]\n    dataDir={7}\n    timeStamp={9}\n    firstInstallTime={8}\n    lastUpdateTime={9}\n    \
         installerPackageName={10}\n",
        app.package,
        app.uid,
        app.abi.as_deref().unwrap_or("null"),
        app.version_code,
        app.min_sdk,
        app.target_sdk,
        app.version_name,
        app.data,
        zone(app.installed_at),
        zone(app.updated_at),
        app.installer.as_deref().unwrap_or("null")
    );
    if !app.permissions.is_empty() {
        out += "    requested permissions:\n";
        out += &app.permissions.iter().map(|(n, _)| format!("      {n}\n")).collect::<String>();
        out += "    install permissions:\n    User 0: ceDataInode=1 installed=true hidden=false suspended=false stopped=false \
                notLaunched=false enabled=0 instant=false virtual=false\n      runtime permissions:\n";
        for (name, granted) in &app.permissions {
            out += &format!("        {name}: granted={granted}\n");
        }
    }
    out
}

fn databases(env: &Env, words: &[&str]) -> String {
    let own = env.device.packages();
    let named = words.iter().find(|w| !w.starts_with('-'));
    if let Some(name) = named.filter(|name| !own.iter().any(|p| p.package == **name)) {
        return format!("No process found for: {name}\n");
    }
    let (name, pid) = (&own[0].package, env.os().getpid());
    let text = env.device.databases();
    format!("Applications Database Info:\n\n** Database info for pid {pid} [{name}] **\n{text}\n")
}

fn stats(env: &Env) -> Stats {
    match ask(env, Request::Stats) {
        Ok((Reply::Stats(stats), _)) => stats,
        _ => Stats::default(),
    }
}

/// The memory of each process, or of those that `words` name: by a number, by the name of a process, or by a package with all its
/// processes.
fn memory(env: &Env, words: &[&str]) -> String {
    let named = words.iter().find(|w| !w.starts_with('-'));
    let is_package = |name: &&&str| env.device.packages().iter().any(|p| p.package == **name);
    let mut all = env.device.processes_of(named.filter(is_package).copied());
    if all.is_empty() && named.is_none_or(|name| *name == env.device.app().package) {
        all.push((env.os().getpid(), env.device.app().package));
    }
    if let Some(name) = named.filter(|name| !is_package(name)) {
        all.retain(|(pid, process)| process == name || pid.to_string() == **name);
    }
    if all.is_empty() {
        return format!("No process found for: {}\n", named.unwrap_or(&""));
    }
    let stats = stats(env);
    let mut out = format!(
        "Applications Memory Usage (in Kilobytes):\nUptime: {} Realtime: {}\n",
        stats.uptime_ms, stats.uptime_ms
    );
    for (pid, process) in all {
        out += &memory_of(env, &stats, pid, &process);
    }
    out
}

fn memory_of(env: &Env, stats: &Stats, pid: i32, process: &str) -> String {
    let memory = env.os().memory_of(pid).unwrap_or_default();
    let (heap, total) = (memory.objects >> 10, memory.resident >> 10);
    let own = env.os().part_of(pid, stats.memory_bytes) >> 10;
    let rest = own.saturating_sub(heap);
    let out = format!(
        "\n** MEMINFO in pid {pid} [{process}] **\n                   Pss  \
         Private  Private  SwapPss      Rss     Heap     Heap     Heap\n                 Total    Dirty    Clean    Dirty    Total     \
         Size    Alloc     Free\n                ------   ------   ------   ------   ------   ------   ------   ------\n  Native Heap \
         {rest:>8} {rest:>8}        0        0 {rest:>8} {rest:>8} {rest:>8}        0\n  Dalvik Heap {heap:>8} {heap:>8}        0        \
         0 {heap:>8} {heap:>8} {heap:>8}        0\n        TOTAL {own:>8} {own:>8}        0        0 {total:>8} {own:>8} {own:>8}        \
         0\n\n App Summary\n                       Pss(KB)                        Rss(KB)\n                        ------                         \
         ------\n           Java Heap: {heap:>8}                       {heap:>8}\n         Native Heap: {rest:>8}                       \
         {rest:>8}\n               TOTAL PSS: {own:>8}            TOTAL RSS: {total:>8}      TOTAL SWAP PSS:        0\n"
    );
    if pid != env.os().getpid() {
        // Nobody asks the other processes for their windows.
        return out;
    }
    let (views, windows) = match ask(env, Request::ViewTree) {
        Ok((Reply::ViewTree { windows }, _)) => {
            (windows.iter().map(|w| w.iter().count()).sum(), windows.len())
        }
        _ => (0, 0),
    };
    let activities = env.device.activities().len();
    out + &format!(
        "\n Objects\n               Views: {views:>8}         ViewRootImpl: {windows:>8}\n         AppContexts: {:>8}           \
         Activities: {activities:>8}\n",
        activities + 1
    )
}

fn graphics(env: &Env) -> String {
    let (stats, app) = (stats(env), env.device.app());
    let share = stats.janky_frames as f64 * 100.0 / stats.frames.max(1) as f64;
    format!(
        "Applications Graphics Acceleration Info:\nUptime: {} Realtime: {}\n\n** Graphics info for pid {} [{}] **\n\nStats since: 0ns\nTotal \
         frames rendered: {}\nJanky frames: {} ({share:.2}%)\nNumber Missed Vsync: {}\n\n",
        stats.uptime_ms,
        stats.uptime_ms,
        env.os().getpid(),
        app.package,
        stats.frames,
        stats.janky_frames,
        stats.janky_frames
    )
}

fn notifications(env: &Env) -> String {
    let app = env.device.app();
    let items: Vec<NotificationInfo> = match ask(env, Request::Notifications) {
        Ok((Reply::Notifications { items }, _)) => items,
        _ => Vec::new(),
    };
    let mut out = String::from("Current Notification Manager state:\n  Notification List:\n");
    for n in items {
        out += &format!(
            "    NotificationRecord(0x1: pkg={0} user=UserHandle{{0}} id={1} tag={2} importance=3 key=0|{0}|{1}|{2}|{3}: \
             Notification(channel={4}))\n      extras={{\n          android.title=String ({5})\n          android.text=String ({6})\n      }}\n",
            app.package,
            n.id,
            n.tag.as_deref().unwrap_or("null"),
            app.uid,
            n.channel.as_deref().unwrap_or("null"),
            n.title,
            n.text
        );
    }
    out
}
