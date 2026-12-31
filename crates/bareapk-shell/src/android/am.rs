//! `am`: starts activities, services and receivers.

use std::time::{Duration, Instant};

use bareapk_control::{FailureKind, IntentKind, Request};

use super::intent::{self, Call};
use super::{ask, order};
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
        let mut packages = env.device.packages().into_iter();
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
            match ask(env, Request::Send(call.intent)) {
                Ok(_) => {
                    env.print("Broadcast completed: result=0\n")?;
                    Ok(0)
                }
                Err(e) => env.fail(255, format!("Error: {}", e.message)),
            }
        }
        "force-stop" | "kill" | "kill-all" | "stop-app" => {
            let own = env.device.app().package;
            let named = rest.contains(&own) || command == "kill-all";
            // Another package has nothing that runs.
            if named { order(env, "am", Request::Stop) } else { Ok(0) }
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

fn start(env: &mut Env, arguments: &[String]) -> Done {
    let call = match read(env, IntentKind::Activity, arguments) {
        Ok(call) => call,
        Err(error) => return env.fail(255, format!("Error: {error}")),
    };
    let app = env.device.app();
    env.print(format!("Starting: {}\n", intent::text(&call, &app.package)))?;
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
    let state = if before.is_empty() { "COLD" } else { "HOT" };
    env.print(format!(
        "Status: ok\nLaunchState: {state}\nActivity: {}\nTotalTime: {time}\nWaitTime: {time}\nComplete\n",
        class
    ))?;
    Ok(0)
}
