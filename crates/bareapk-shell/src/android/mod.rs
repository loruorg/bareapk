//! The commands of Android: they talk to the app and to the services of the device.

mod am;
mod content;
mod dumpsys;
mod input;
mod install;
mod instrument;
mod intent;
mod logcat;
mod pm;
mod process;
mod proto;
mod record;
mod screen;
mod service;
mod settings;

use bareapk_control::{Failure, Payload, Reply, Request};
use bareapk_os::act_as;

use crate::builtins::Command;
use crate::io::Done;
use crate::run::Env;

pub(crate) const NAMES: [&str; 24] = [
    "am",
    "app_process",
    "app_process32",
    "app_process64",
    "appops",
    "cmd",
    "content",
    "device_config",
    "dumpsys",
    "ime",
    "input",
    "locksettings",
    "log",
    "logcat",
    "monkey",
    "pm",
    "run-as",
    "screencap",
    "screenrecord",
    "service",
    "settings",
    "svc",
    "uiautomator",
    "wm",
];

pub(crate) fn find(name: &str) -> Option<Command> {
    Some(match name {
        "am" => am::am,
        "app_process" | "app_process32" | "app_process64" => process::app_process,
        "appops" => |env, arguments| service(env, "appops", arguments),
        "cmd" => cmd,
        "content" => content::content,
        "device_config" => settings::device_config,
        "dumpsys" => dumpsys::dumpsys,
        "ime" => settings::ime,
        "input" => input::input,
        "log" => logcat::log,
        "locksettings" => |env, arguments| service(env, "lock_settings", arguments),
        "logcat" => logcat::logcat,
        "monkey" => input::monkey,
        "pm" => pm::pm,
        "run-as" => run_as,
        "screencap" => screen::screencap,
        "screenrecord" => record::record,
        "service" => service::service,
        "settings" => settings::settings,
        "svc" => settings::svc,
        "uiautomator" => screen::uiautomator,
        "wm" => screen::wm,
        _ => return None,
    })
}

/// Asks the session. A failure is reported as the command would.
fn ask(env: &Env, request: Request) -> Result<(Reply, Payload), Failure> {
    env.device.ask(request)
}

/// Asks for something that has no answer.
fn order(env: &Env, command: &str, request: Request) -> Done {
    match ask(env, request) {
        Ok(_) => Ok(0),
        Err(e) => env.fail(1, format!("{command}: {}", e.message)),
    }
}

/// `cmd SERVICE ...` is the longer name of other commands.
fn cmd(env: &mut Env, arguments: &[String]) -> Done {
    let Some((name, rest)) = arguments.split_first() else {
        return env.fail(20, "cmd: No service specified; use -l to list all services");
    };
    if name == "-l" {
        let names = [
            "activity",
            "appops",
            "battery",
            "input",
            "notification",
            "overlay",
            "package",
            "settings",
            "uimode",
            "wifi",
            "window",
        ];
        env.print(format!("Currently running services:\n  {}\n", names.join("\n  ")))?;
        return Ok(0);
    }
    service(env, name, rest)
}

fn service(env: &mut Env, name: &str, arguments: &[String]) -> Done {
    match name {
        "activity" => am::am(env, arguments),
        "package" => pm::pm(env, arguments),
        "input" => input::input(env, arguments),
        "window" => screen::wm(env, arguments),
        "settings" => settings::settings(env, arguments),
        "uimode" => settings::ui_mode(env, arguments),
        "battery" => settings::battery(env, arguments),
        "locale" => settings::locale(env, arguments),
        "connectivity" | "wifi" => settings::network(env, arguments),
        "location" => settings::location(env, arguments),
        "input_method" => settings::ime(env, arguments),
        "device_config" => settings::device_config(env, arguments),
        "notification" => settings::notification(env, arguments),
        // These change what a session does not have: other apps, a status bar, limits for the background.
        "appops" => settings::app_ops(env, arguments),
        "role" | "alarm" | "deviceidle" | "lock_settings" => settings::of_service(env, name, arguments),
        "statusbar" | "jobscheduler" | "overlay" | "dropbox" | "bluetooth_manager" | "power"
        | "device_policy" | "shortcut" => Ok(0),
        _ => env.fail(20, format!("cmd: Can't find service: {name}")),
    }
}

/// `run-as PACKAGE command`: with the rights of the app, in the folder of its data.
fn run_as(env: &mut Env, arguments: &[String]) -> Done {
    let mut arguments = arguments;
    if arguments.first().is_some_and(|a| a == "--user") {
        arguments = arguments.get(2..).unwrap_or_default();
    }
    let Some((package, rest)) = arguments.split_first() else {
        return env.fail(1, "run-as: usage: run-as <package-name> [--user <uid>] <command> [<args>]");
    };
    let app = env.device.app();
    if *package != app.package {
        return env.fail(1, format!("run-as: unknown package: {package}"));
    }
    if !app.debuggable && env.user.uid != 0 {
        return env.fail(1, format!("run-as: package not debuggable: {package}"));
    }
    let mut inner = env.clone();
    inner.user = crate::User::app(app.uid);
    inner.folder.clone_from(&app.data);
    inner.export("HOME", &app.data);
    act_as(inner.user.actor(), || {
        if rest.is_empty() { inner.run_words(&["sh".to_owned()]) } else { inner.run_words(rest) }
    })
}
