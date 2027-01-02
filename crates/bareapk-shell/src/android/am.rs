//! `am`: starts activities, services and receivers.

use std::time::{Duration, Instant};

use bareapk_control::{FailureKind, IntentKind, Request};

use super::ask;
use super::intent::{self, Call};
use crate::device::Answer;
use crate::io::Done;
use crate::run::Env;

const OWN: [&str; 24] = [
    "-W",
    "-D",
    "-N",
    "-S",
    "-R:",
    "-P:",
    "--user:",
    "--start-profiler:",
    "--sampling:",
    "--streaming",
    "--attach-agent:",
    "--attach-agent-bind:",
    "--display:",
    "--windowingMode:",
    "--activityType:",
    "--task:",
    "--track-allocation",
    "--receiver-permission:",
    "--allow-background-activity-starts",
    "--async",
    "--splashscreen-show-icon",
    "--ordered",
    "--oneshot",
    "--task-overlay",
];

/// Class as `am` writes it: `package/.Name`.
fn short(package: &str, class: &str) -> String {
    let name = class.strip_prefix(package).filter(|c| c.starts_with('.')).unwrap_or(class);
    format!("{package}/{name}")
}

/// Reads an intent and finds the package that it is for.
fn read(env: &Env, kind: IntentKind, arguments: &[String]) -> Result<Call, String> {
    intent::read(kind, arguments, &OWN).map(|mut call| {
        // Another app of the phone can be opened like any other one. Nothing of it runs, so it has no services and no receivers.
        let others = if kind == IntentKind::Activity { env.device.others() } else { Vec::new() };
        let mut packages = env.device.packages().into_iter().chain(others);
        let Some(app) = packages.next() else { return call };
        let is_launch =
            kind == IntentKind::Activity && call.intent.categories.iter().any(|c| c.ends_with(".LAUNCHER"));
        match call.package.clone().filter(|p| *p != app.package) {
            None if is_launch && call.intent.component.is_none() => call.intent.component = app.main_activity,
            None => {}
            Some(name) => {
                let other = packages.find(|p| p.package == name);
                let class = match (call.intent.component.take(), other) {
                    (Some(class), Some(_)) => class,
                    (None, Some(other)) if is_launch => other.main_activity.unwrap_or_default(),
                    // An intent for a package that is not there reaches nobody.
                    _ => String::new(),
                };
                call.intent.component = Some(format!("{name}/{class}"));
            }
        }
        call
    })
}

pub(super) fn am(env: &mut Env, arguments: &[String]) -> Done {
    let Some((command, rest)) = arguments.split_first() else {
        return env.fail(255, "Activity manager (activity) commands:\n  start, start-service, stopservice, broadcast, instrument, force-stop, kill");
    };
    match command.as_str() {
        "start" | "start-activity" => start(env, rest),
        "startservice" | "start-service" | "startforegroundservice" | "start-foreground-service" => {
            let call = match read(env, IntentKind::Service, rest) {
                Ok(call) => call,
                Err(error) => return env.fail(255, format!("Error: {error}")),
            };
            env.print(format!("Starting service: {}\n", intent::text(&call, &env.device.app().package)))?;
            match ask(env, Request::Send(call.intent)) {
                Ok(_) => Ok(0),
                Err(e) => env.fail(255, format!("Error: {}", e.message)),
            }
        }
        "broadcast" => {
            let call = match read(env, IntentKind::Broadcast, rest) {
                Ok(call) => call,
                Err(error) => return env.fail(255, format!("Error: {error}")),
            };
            env.print(format!("Broadcasting: {}\n", intent::text(&call, &env.device.app().package)))?;
            match env.device.broadcast(call.intent) {
                Ok(Answer { code, data, extras }) => {
                    let data = data.map(|data| format!(", data=\"{data}\"")).unwrap_or_default();
                    let extras = extras.map(|extras| format!(", extras: {extras}")).unwrap_or_default();
                    env.print(format!("Broadcast completed: result={code}{data}{extras}\n")).map(|()| 0)
                }
                Err(error) => env.fail(255, format!("Error: {error}")),
            }
        }
        "force-stop" | "stop-app" => stop(env, command, rest, false),
        "kill" => stop(env, command, rest, true),
        "kill-all" => {
            let all = env.device.running();
            stop(env, command, &all, true)
        }
        "stack" | "task" if rest.first().is_some_and(|a| a == "list") => {
            env.print(super::dumpsys::activities(env))?;
            Ok(0)
        }
        "get-current-user" => {
            env.print("0\n")?;
            Ok(0)
        }
        "get-config" => super::dumpsys::configuration(env).map(|()| 0),
        "wait-for-broadcast-idle" | "wait-for-broadcast-barrier" => {
            env.print("All broadcast queues are idle!\n")?;
            Ok(0)
        }
        "instrument" => super::instrument::run(env, rest),
        "is-user-stopped" => env.print("false\n").map(|()| 0),
        "send-trim-memory"
        | "set-debug-app"
        | "clear-debug-app"
        | "set-standby-bucket"
        | "set-inactive"
        | "switch-user"
        | "start-user"
        | "unlock-user"
        | "compat"
        | "screen-compat"
        | "clear-ignore-delivery-group-policy" => Ok(0),
        "stopservice" | "stop-service" => env.fail(255, "am: a service cannot be stopped from outside"),
        other => env.fail(255, format!("Unknown command: {other}")),
    }
}

/// Ends packages. With `spares_visible`, only those that nobody sees.
fn stop(env: &mut Env, command: &str, arguments: &[String], spares_visible: bool) -> Done {
    let mut words = arguments.iter();
    let mut names = Vec::new();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--user" => drop(words.next()),
            _ if word.starts_with('-') => {}
            name => names.push(name),
        }
    }
    if names.is_empty() && command != "kill-all" {
        return env.fail(255, "Error: Argument expected: the name of a package");
    }
    let shown = env.device.activities();
    let is_shown = |name: &str| shown.iter().any(|a| a.package == name && a.state == "RESUMED");
    for name in names {
        if spares_visible && is_shown(name) {
            continue;
        }
        if let Err(error) = env.device.stop(name) {
            return env.fail(255, format!("Error: {error}"));
        }
    }
    Ok(0)
}

fn start(env: &mut Env, arguments: &[String]) -> Done {
    let call = match read(env, IntentKind::Activity, arguments) {
        Ok(call) => call,
        Err(error) => return env.fail(255, format!("Error: {error}")),
    };
    let app = env.device.app();
    let package = call.package.clone().unwrap_or_else(|| app.package.clone());
    if call.has("-S") {
        env.print(format!("Stopping: {package}\n"))?;
        if let Err(error) = env.device.stop(&package) {
            return env.fail(1, format!("Error: {error}"));
        }
    }
    env.print(format!("Starting: {}\n", intent::text(&call, &app.package)))?;
    let is_cold = !env.device.running().contains(&package);
    let before = env.device.activities();
    let begin = Instant::now();
    if let Err(e) = ask(env, Request::Send(call.intent.clone())) {
        let named = call.intent.component.as_ref();
        let text = match named {
            Some(class) => format!(
                "Error type 3\nError: Activity class {{{}}} does not exist.",
                call.package
                    .as_deref()
                    .filter(|p| *p != app.package)
                    .map_or_else(|| short(&app.package, class), str::to_owned)
            ),
            None => format!(
                "Error: Activity not started, unable to resolve {}",
                intent::text(&call, &app.package)
            ),
        };
        env.complain(&text);
        // The reason helps only if it is another one.
        let is_unknown = matches!(e.kind, FailureKind::InvalidRequest | FailureKind::NotFound);
        return if is_unknown { Ok(1) } else { env.fail(1, e.message) };
    }
    if !call.has("-W") {
        return Ok(0);
    }
    // The start is over when an activity is on top and the first picture is there.
    let mut top = None;
    while begin.elapsed() < Duration::from_secs(10) {
        env.check()?;
        let now = env.device.activities();
        top = now.first().filter(|a| a.state == "RESUMED").map(|a| short(&a.package, &a.class));
        if top.is_some() && (now != before || begin.elapsed() > Duration::from_millis(300)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // An app that is never quiet counts as started too.
    let _ = ask(env, Request::WaitForIdle { quiet_ms: 50, timeout_ms: 3000 });
    let time = begin.elapsed().as_millis();
    let Some(class) = top else {
        env.print("Status: timeout\nComplete\n")?;
        return Ok(0);
    };
    let state = if is_cold || before.is_empty() { "COLD" } else { "HOT" };
    env.print(format!(
        "Status: ok\nLaunchState: {state}\nActivity: {}\nTotalTime: {time}\nWaitTime: {time}\nComplete\n",
        class
    ))?;
    Ok(0)
}
