//! `settings`, `svc` and the parts of `cmd` that change the device.

use bareapk_control::{Network, Reply, Request, Theme};
use serde_json::{Value, json};

use super::{ask, order};
use crate::io::Done;
use crate::run::Env;

const TABLES: [&str; 3] = ["system", "secure", "global"];

pub(super) fn settings(env: &mut Env, arguments: &[String]) -> Done {
    let mut words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    if let Some(at) = words.iter().position(|w| *w == "--user") {
        words.drain(at..(at + 2).min(words.len()));
    }
    let table = words.get(1).copied().unwrap_or_default();
    if words.len() > 1 && !TABLES.contains(&table) {
        return env.fail(255, format!("Invalid namespace '{table}'"));
    }
    let value = |env: &Env, name: &str| {
        env.device.settings(table).into_iter().find(|(n, _)| n == name).map(|(_, v)| v)
    };
    match words[..] {
        ["get", _, name] => {
            env.print(value(env, name).unwrap_or_else(|| "null".into()) + "\n")?;
            Ok(0)
        }
        ["put", _, name, new, ..] => {
            env.device.set_setting(table, name, Some(new));
            Ok(0)
        }
        ["delete", _, name] => {
            let count = i32::from(value(env, name).is_some());
            env.device.set_setting(table, name, None);
            env.print(format!("Deleted {count} rows\n"))?;
            Ok(0)
        }
        ["reset", ..] => Ok(0),
        ["list", _] => {
            let mut all = env.device.settings(table);
            all.sort();
            env.print(all.into_iter().map(|(n, v)| format!("{n}={v}\n")).collect::<String>())?;
            Ok(0)
        }
        _ => env.fail(255, "usage: settings get|put|delete|list system|secure|global [NAME] [VALUE]"),
    }
}

/// Flags of the platform. Nobody has set one.
/// `device_config put NAMESPACE NAME VALUE`, `get`, `delete` and `list`, for the values of `DeviceConfig`.
pub(super) fn device_config(env: &mut Env, arguments: &[String]) -> Done {
    const TABLE: &str = "config";
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let all = env.device.settings(TABLE);
    let find = |name: &str| all.iter().find(|(known, _)| known == name).map(|(_, value)| value.clone());
    match words[..] {
        ["get", space, name] => {
            let value = find(&format!("{space}/{name}"));
            env.print(format!("{}\n", value.as_deref().unwrap_or("null")))?;
        }
        ["put", space, name, value, ..] => {
            env.device.set_setting(TABLE, &format!("{space}/{name}"), Some(value));
        }
        ["delete", space, name] => {
            let name = format!("{space}/{name}");
            let text = if find(&name).is_some() { "Successfully deleted" } else { "Failed to delete" };
            env.device.set_setting(TABLE, &name, None);
            env.print(format!("{text} {name}\n"))?;
        }
        ["list", ref space @ ..] => {
            for (name, value) in &all {
                let shown = match space.first() {
                    Some(space) => name.strip_prefix(space).and_then(|rest| rest.strip_prefix('/')),
                    None => Some(name.as_str()),
                };
                if let Some(name) = shown {
                    env.print(format!("{name}={value}\n"))?;
                }
            }
        }
        // The others are about a server that changes values, which this device has not.
        _ => {}
    }
    Ok(0)
}

/// Commands that a service knows itself, such as `cmd role get-role-holders ROLE` and `cmd deviceidle force-idle`.
pub(super) fn of_service(env: &mut Env, service: &str, arguments: &[String]) -> Done {
    let mut words = arguments.to_vec();
    // The device has one user.
    if let Some(at) = words.iter().position(|word| word == "--user") {
        words.drain(at..(at + 2).min(words.len()));
    }
    match env.device.command(service, &words) {
        Ok(text) => env.print(text).map(|()| 0),
        Err(why) => env.fail(255, format!("Error: {}", why.lines().next().unwrap_or_default())),
    }
}

/// `appops set PACKAGE OPERATION allow`, `get`, `reset`.
pub(super) fn app_ops(env: &mut Env, arguments: &[String]) -> Done {
    let mut words: Vec<&str> = arguments.iter().map(String::as_str).filter(|word| *word != "--uid").collect();
    // The device has one user.
    if let Some(at) = words.iter().position(|word| *word == "--user") {
        words.drain(at..(at + 2).min(words.len()));
    }
    let (package, op, mode) = match words[..] {
        ["set", package, op, mode] => (package, op, Some(mode)),
        ["get", package, op] => (package, op, None),
        ["get", _] => {
            env.print("No operations.\n")?;
            return Ok(0);
        }
        ["reset", ref rest @ ..] => {
            env.device.reset_app_ops(rest.first().copied());
            env.print("Reset all modes to: default\n")?;
            return Ok(0);
        }
        _ => return env.fail(255, "usage: appops {set|get|reset} [--uid] PACKAGE [OPERATION] [MODE]"),
    };
    match env.device.app_op(package, op, mode) {
        Ok(text) => env.print(text).map(|()| 0),
        Err(why) => env.fail(255, format!("Error: {}", why.lines().next().unwrap_or_default())),
    }
}

pub(super) fn ui_mode(env: &mut Env, arguments: &[String]) -> Done {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        ["night", mode @ ("yes" | "no" | "auto")] => {
            // With `auto` the sun decides, and the device does not know where it is.
            let (number, theme) = match mode {
                "yes" => ("2", Some(Theme::Dark)),
                "no" => ("1", Some(Theme::Light)),
                _ => ("0", None),
            };
            if let Some(theme) = theme
                && order(env, "uimode", Request::SetTheme { theme })? != 0
            {
                return Ok(1);
            }
            env.device.set_setting("secure", "ui_night_mode", Some(number));
            env.print(format!("Night mode: {mode}\n"))?;
            Ok(0)
        }
        ["night"] => {
            let mode =
                env.device.settings("secure").into_iter().find(|(n, _)| n == "ui_night_mode").map(|(_, v)| v);
            let mode = match mode.as_deref() {
                Some("0") => "auto",
                Some("2") => "yes",
                Some("3") => "custom",
                _ => "no",
            };
            env.print(format!("Night mode: {mode}\n"))?;
            Ok(0)
        }
        _ => env.fail(255, "usage: cmd uimode night [yes|no|auto]"),
    }
}

/// `cmd battery set level 50`, `set ac 1`, `unplug`, `reset`. The same words follow `dumpsys battery`.
pub(super) fn battery(env: &mut Env, arguments: &[String]) -> Done {
    const USAGE: &str =
        "usage: cmd battery set level|ac|usb|wireless|status|temp VALUE, get NAME, unplug, reset";
    let words: Vec<&str> = arguments.iter().map(String::as_str).filter(|a| *a != "-f").collect();
    let now = env.device.battery();
    let change = match words[..] {
        ["set", name, value] => {
            let Ok(number) = value.parse::<i32>() else {
                return env.fail(255, format!("Bad value: {value}"));
            };
            match name {
                "level" => json!({ "percent": number }),
                // `BatteryManager.BATTERY_STATUS_*`. Without one, it follows from the others.
                "status" => {
                    let status = match number {
                        2 => json!("charging"),
                        3 => json!("discharging"),
                        4 => json!("not_charging"),
                        5 => json!("full"),
                        _ => Value::Null,
                    };
                    json!({ "status": status })
                }
                "ac" | "usb" | "wireless" => {
                    json!({ "plugged": if number == 0 { "none" } else { name }, "status": null })
                }
                "temp" => json!({ "temperature": f64::from(number) / 10.0 }),
                // `dock`, `counter`, `invalid` and others of some phones.
                _ => return Ok(0),
            }
        }
        ["unplug"] => json!({ "plugged": "none", "status": null }),
        ["reset"] => Value::Null,
        ["get", "level"] => return env.print(format!("{}\n", now.percent.unwrap_or_default())).map(|()| 0),
        ["get", name @ ("ac" | "usb" | "wireless")] => {
            let is_on = now.plugged.is_some_and(|plugged| json!(plugged) == name);
            return env.print(format!("{}\n", i32::from(is_on))).map(|()| 0);
        }
        _ => return env.fail(255, USAGE),
    };
    order(env, "battery", Request::SetDevice { device: json!({ "battery": change }) })
}

pub(super) fn locale(env: &mut Env, arguments: &[String]) -> Done {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        ["set-device-locale", tag, ..] => order(env, "locale", Request::SetLocale { locale: tag.to_owned() }),
        _ => env.fail(255, "usage: cmd locale set-device-locale TAG"),
    }
}

/// `cmd connectivity airplane-mode enable` and `cmd wifi set-wifi-enabled disabled`.
pub(super) fn network(env: &mut Env, arguments: &[String]) -> Done {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let is_online = match words[..] {
        ["airplane-mode", "enable"] | ["set-wifi-enabled", "disabled"] => false,
        ["airplane-mode", "disable"] | ["set-wifi-enabled", "enabled"] => true,
        ["airplane-mode"] => {
            let on = env.device.settings("global").contains(&("airplane_mode_on".into(), "1".into()));
            env.print(if on { "enabled\n" } else { "disabled\n" })?;
            return Ok(0);
        }
        ["status"] => return env.print("Wifi is enabled\n").map(|()| 0),
        _ => return Ok(0),
    };
    if words[0] == "airplane-mode" {
        env.device.set_setting("global", "airplane_mode_on", Some(if is_online { "0" } else { "1" }));
    }
    order(
        env,
        words[0],
        Request::SetNetwork { network: if is_online { Network::Host } else { Network::Off } },
    )
}

pub(super) fn svc(env: &mut Env, arguments: &[String]) -> Done {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        ["wifi" | "data", state @ ("enable" | "disable")] => {
            let network = if state == "enable" { Network::Host } else { Network::Off };
            order(env, "svc", Request::SetNetwork { network })
        }
        ["power", "stayon", ..] | ["usb" | "nfc" | "bluetooth", ..] => Ok(0),
        ["power", "shutdown" | "reboot", ..] => order(env, "svc", Request::Stop),
        _ => env.fail(1, "Available commands:\n    wifi, data, power, usb, nfc, bluetooth"),
    }
}

/// `cmd location set-location 48.1 11.5`, `providers set-test-provider-location gps --location 48.1,11.5`.
pub(super) fn location(env: &mut Env, arguments: &[String]) -> Done {
    if arguments.first().is_some_and(|a| a == "is-location-enabled") {
        env.print("true\n")?;
        return Ok(0);
    }
    let pair = arguments.iter().find_map(|a| a.split_once(','));
    let mut numbers = arguments.iter().filter_map(|a| a.parse::<f64>().ok());
    let place = match pair {
        Some((a, b)) => a.parse().ok().zip(b.parse().ok()),
        None => numbers.next().zip(numbers.next()),
    };
    match place {
        Some((latitude, longitude)) => {
            let accuracy = arguments
                .iter()
                .position(|a| a == "--accuracy")
                .and_then(|i| arguments.get(i + 1)?.parse().ok());
            let request = Request::SetLocation {
                latitude,
                longitude,
                altitude: 0.0,
                accuracy: accuracy.unwrap_or(10.0),
            };
            order(env, "location", request)
        }
        // Test providers are there already.
        None => Ok(0),
    }
}

/// The keyboard of the host is the only input method.
/// Settings with the keyboard that is used, and with those that a person can choose.
const KEYBOARD: &str = "default_input_method";
const KEYBOARDS: &str = "enabled_input_methods";

/// Who may read the notifications, as `package/Class` with colons between them.
const LISTENERS: &str = "enabled_notification_listeners";

/// `cmd notification allow_listener package/Class`.
pub(super) fn notification(env: &mut Env, arguments: &[String]) -> Done {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        [action @ ("allow_listener" | "disallow_listener"), name, ..] => {
            if !name.contains('/') {
                return env.fail(255, "Invalid listener - must be a ComponentName");
            }
            let all = env.device.settings("secure").into_iter().find(|(n, _)| n == LISTENERS);
            let all = all.map(|(_, value)| value).unwrap_or_default();
            let others = all.split(':').filter(|n| !n.is_empty() && *n != name);
            let new: Vec<&str> = others.chain((action == "allow_listener").then_some(name)).collect();
            env.device.set_setting("secure", LISTENERS, Some(&new.join(":")));
            Ok(0)
        }
        ["allow_dnd" | "disallow_dnd" | "set_dnd", _, ..] => of_service(env, "notification", arguments),
        [other, ..] => env.fail(255, format!("Unknown command: {other}")),
        [] => env.fail(
            255,
            "usage: cmd notification allow_listener|disallow_listener COMPONENT, allow_dnd|disallow_dnd PACKAGE or \
             set_dnd on|priority|alarms|off",
        ),
    }
}

pub(super) fn ime(env: &mut Env, arguments: &[String]) -> Done {
    let secure = |env: &Env, name: &str| {
        env.device.settings("secure").into_iter().find(|(n, _)| n == name).map_or(String::new(), |(_, v)| v)
    };
    let (enabled, known) = (secure(env, KEYBOARDS), env.device.keyboards());
    let is_enabled = |id: &str| enabled.split(':').any(|e| e.split(';').next() == Some(id));
    let words: Vec<&str> =
        arguments.iter().map(String::as_str).filter(|a| *a != "--user" && *a != "0").collect();
    match words[..] {
        ["list", ..] => {
            let all = words.contains(&"-a");
            for id in known.iter().filter(|id| all || is_enabled(id)) {
                env.print(if words.contains(&"-s") {
                    format!("{id}\n")
                } else {
                    format!("{id}:\n  mId={id}\n")
                })?;
            }
            Ok(0)
        }
        [action @ ("enable" | "disable" | "set"), id] => {
            let done = if action == "set" { "selected" } else { action.strip_suffix('e').unwrap_or(action) };
            let Some(id) = known.iter().find(|k| *k == id) else {
                let done = if action == "set" { done.to_owned() } else { format!("{done}ed") };
                return env.fail(255, format!("Unknown input method {id} cannot be {done} for user #0"));
            };
            if action == "set" {
                env.device.set_setting("secure", KEYBOARD, Some(id));
                env.print(format!("Input method {id} selected for user #0\n"))?;
                return Ok(0);
            }
            let (before, after) = (is_enabled(id), action == "enable");
            if before != after {
                let others = enabled.split(':').filter(|e| !e.is_empty() && *e != id);
                let all: Vec<&str> = others.chain(after.then_some(id.as_str())).collect();
                env.device.set_setting("secure", KEYBOARDS, Some(&all.join(":")));
            }
            let when = if before == after { "already" } else { "now" };
            env.print(format!("Input method {id}: {when} {done}ed for user #0\n"))?;
            Ok(0)
        }
        ["reset"] => {
            env.device.reset_keyboard();
            Ok(0)
        }
        _ => env.fail(255, "usage: ime list [-a] [-s] | enable ID | disable ID | set ID | reset"),
    }
}

/// If the session has stopped drawing.
pub(super) fn is_paused(env: &Env) -> bool {
    matches!(ask(env, Request::Info), Ok((Reply::Info(info), _)) if info.paused)
}
