//! `input` and `monkey`: touches and keys.

use std::time::Duration;

use bareapk_control::{KeyAction, PointerAction, Reply, Request};

use super::{ask, order};
use crate::io::Done;
use crate::run::Env;

/// `ViewConfiguration.getLongPressTimeout`, and a little more.
const LONG_PRESS: Duration = Duration::from_millis(450);

/// Names of keys behind `KEYCODE_`, those that commands use.
const KEYS: &[(&str, i32)] = &[
    ("SOFT_LEFT", 1),
    ("SOFT_RIGHT", 2),
    ("HOME", 3),
    ("BACK", 4),
    ("CALL", 5),
    ("ENDCALL", 6),
    ("STAR", 17),
    ("POUND", 18),
    ("DPAD_UP", 19),
    ("DPAD_DOWN", 20),
    ("DPAD_LEFT", 21),
    ("DPAD_RIGHT", 22),
    ("DPAD_CENTER", 23),
    ("VOLUME_UP", 24),
    ("VOLUME_DOWN", 25),
    ("POWER", 26),
    ("CAMERA", 27),
    ("CLEAR", 28),
    ("COMMA", 55),
    ("PERIOD", 56),
    ("ALT_LEFT", 57),
    ("ALT_RIGHT", 58),
    ("SHIFT_LEFT", 59),
    ("SHIFT_RIGHT", 60),
    ("TAB", 61),
    ("SPACE", 62),
    ("SYM", 63),
    ("ENTER", 66),
    ("DEL", 67),
    ("GRAVE", 68),
    ("MINUS", 69),
    ("EQUALS", 70),
    ("LEFT_BRACKET", 71),
    ("RIGHT_BRACKET", 72),
    ("BACKSLASH", 73),
    ("SEMICOLON", 74),
    ("APOSTROPHE", 75),
    ("SLASH", 76),
    ("AT", 77),
    ("PLUS", 81),
    ("MENU", 82),
    ("NOTIFICATION", 83),
    ("SEARCH", 84),
    ("MEDIA_PLAY_PAUSE", 85),
    ("MEDIA_STOP", 86),
    ("MEDIA_NEXT", 87),
    ("MEDIA_PREVIOUS", 88),
    ("PAGE_UP", 92),
    ("PAGE_DOWN", 93),
    ("ESCAPE", 111),
    ("FORWARD_DEL", 112),
    ("CTRL_LEFT", 113),
    ("CTRL_RIGHT", 114),
    ("CAPS_LOCK", 115),
    ("META_LEFT", 117),
    ("META_RIGHT", 118),
    ("MOVE_HOME", 122),
    ("MOVE_END", 123),
    ("INSERT", 124),
    ("MEDIA_PLAY", 126),
    ("MEDIA_PAUSE", 127),
    ("VOLUME_MUTE", 164),
    ("APP_SWITCH", 187),
    ("SLEEP", 223),
    ("WAKEUP", 224),
    ("CUT", 277),
    ("COPY", 278),
    ("PASTE", 279),
];

/// A key by its number or name.
fn key(name: &str) -> Option<i32> {
    if let Ok(code) = name.parse() {
        return Some(code);
    }
    let name = name.to_uppercase();
    let name = name.strip_prefix("KEYCODE_").unwrap_or(&name);
    if let Some((_, code)) = KEYS.iter().find(|(n, _)| *n == name) {
        return Some(*code);
    }
    if let Some(number) =
        name.strip_prefix('F').and_then(|n| n.parse::<i32>().ok()).filter(|n| (1..=12).contains(n))
    {
        return Some(130 + number);
    }
    match name.as_bytes() {
        [digit @ b'0'..=b'9'] => Some(i32::from(digit - b'0') + 7),
        [letter @ b'A'..=b'Z'] => Some(i32::from(letter - b'A') + 29),
        _ => None,
    }
}

fn touch(env: &Env, action: PointerAction, x: f32, y: f32) -> Done {
    order(env, "input", Request::Pointer { action, id: 0, x, y, pressure: 1.0 })
}

/// Moves a finger from one place to another in some milliseconds, after it lay still for `hold`.
fn swipe(env: &Env, from: (f32, f32), to: (f32, f32), millis: u64, hold: u64) -> Done {
    if touch(env, PointerAction::Down, from.0, from.1)? != 0 {
        return Ok(1);
    }
    std::thread::sleep(Duration::from_millis(hold));
    let start = std::time::Instant::now();
    loop {
        let part = (start.elapsed().as_millis() as f32 / millis.max(1) as f32).min(1.0);
        if part >= 1.0 {
            break;
        }
        touch(env, PointerAction::Move, from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part)?;
        std::thread::sleep(Duration::from_millis(8));
        env.check()?;
    }
    touch(env, PointerAction::Move, to.0, to.1)?;
    touch(env, PointerAction::Up, to.0, to.1)
}

pub(super) fn input(env: &mut Env, arguments: &[String]) -> Done {
    let sources =
        ["touchscreen", "keyboard", "mouse", "touchpad", "stylus", "dpad", "trackball", "touchnavigation"];
    let mut arguments = arguments;
    while let Some(first) = arguments.first() {
        if sources.contains(&first.as_str()) {
            arguments = &arguments[1..];
        } else if first == "-d" {
            arguments = arguments.get(2..).unwrap_or_default();
        } else {
            break;
        }
    }
    let Some((command, rest)) = arguments.split_first() else {
        return env.fail(1, "Usage: input [<source>] [-d DISPLAY_ID] <command> [<arg>...]");
    };
    let numbers: Option<Vec<f32>> = rest.iter().map(|a| a.parse().ok()).collect();
    let bad = |env: &Env| env.fail(255, format!("Error: Invalid arguments for command: {command}"));
    match (command.as_str(), numbers.as_deref()) {
        ("tap", Some([x, y])) => {
            touch(env, PointerAction::Down, *x, *y)?;
            touch(env, PointerAction::Up, *x, *y)
        }
        ("swipe", Some([a, b, c, d])) => swipe(env, (*a, *b), (*c, *d), 300, 0),
        ("swipe", Some([a, b, c, d, millis])) => swipe(env, (*a, *b), (*c, *d), *millis as u64, 0),
        ("draganddrop", Some([a, b, c, d])) => swipe(env, (*a, *b), (*c, *d), 300, 600),
        ("draganddrop", Some([a, b, c, d, millis])) => swipe(env, (*a, *b), (*c, *d), *millis as u64, 600),
        ("motionevent", _) => {
            let [action, x, y] = rest else { return bad(env) };
            let (Ok(x), Ok(y)) = (x.parse(), y.parse()) else { return bad(env) };
            let action = match action.to_uppercase().as_str() {
                "DOWN" => PointerAction::Down,
                "UP" => PointerAction::Up,
                "MOVE" => PointerAction::Move,
                "CANCEL" => PointerAction::Cancel,
                _ => return bad(env),
            };
            touch(env, action, x, y)
        }
        ("scroll", _) => {
            let axes = |name: &str| {
                let at = rest.iter().position(|a| a == "--axis" || a.starts_with(name));
                let value =
                    rest.iter().find_map(|a| a.strip_prefix(name)?.strip_prefix(',')?.parse::<f32>().ok());
                at.and(value).unwrap_or(0.0)
            };
            let place: Vec<f32> = rest.iter().map_while(|a| a.parse().ok()).collect();
            let [x, y] = place[..] else { return bad(env) };
            order(env, "input", Request::Scroll { x, y, dx: axes("HSCROLL"), dy: axes("VSCROLL") })
        }
        ("text", _) => {
            if rest.is_empty() {
                return bad(env);
            }
            // `%s` stands for a blank.
            order(env, "input", Request::Text { text: rest.join(" ").replace("%s", " ") })
        }
        ("keyevent", _) => {
            let (mut long, mut twice) = (false, false);
            for name in rest {
                match name.as_str() {
                    "--longpress" => long = true,
                    "--doubletap" => twice = true,
                    "--async" => {}
                    _ => {
                        let Some(code) = key(name) else {
                            return env.fail(255, format!("Error: Unknown keycode: {name}"));
                        };
                        let press = |action| order(env, "input", Request::Key { action, code, meta: 0 });
                        if long {
                            press(KeyAction::Down)?;
                            std::thread::sleep(LONG_PRESS);
                            // The key repeats, which is what an app takes for a long press.
                            press(KeyAction::Down)?;
                            press(KeyAction::Up)?;
                        } else {
                            for _ in 0..=usize::from(twice) {
                                if press(KeyAction::Press)? != 0 {
                                    return Ok(1);
                                }
                            }
                        }
                    }
                }
            }
            Ok(0)
        }
        ("keycombination", _) => {
            let codes: Option<Vec<i32>> = rest.iter().map(|n| key(n)).collect();
            let Some(codes) = codes.filter(|c| c.len() > 1) else { return bad(env) };
            // Bits of `KeyEvent.META_*` for the keys that are held.
            let meta = codes.iter().fold(0, |meta, code| {
                meta | match code {
                    59 | 60 => 0x41,
                    57 | 58 => 0x12,
                    113 | 114 => 0x3000,
                    117 | 118 => 0x3_0000,
                    _ => 0,
                }
            });
            for code in &codes {
                order(env, "input", Request::Key { action: KeyAction::Down, code: *code, meta })?;
            }
            for code in codes.iter().rev() {
                order(env, "input", Request::Key { action: KeyAction::Up, code: *code, meta })?;
            }
            Ok(0)
        }
        ("press" | "roll", _) => Ok(0),
        ("tap" | "swipe" | "draganddrop", _) => bad(env),
        _ => env.fail(255, format!("Unknown command: {command}")),
    }
}

/// Random touches and keys. The same seed gives the same ones.
pub(super) fn monkey(env: &mut Env, arguments: &[String]) -> Done {
    let (mut seed, mut wait, mut count, mut package, mut loud) = (None, 0, None, None, false);
    let mut words = arguments.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-p" => package = words.next().cloned(),
            "-s" => seed = words.next().and_then(|s| s.parse::<u64>().ok()),
            "--throttle" => wait = words.next().and_then(|s| s.parse().ok()).unwrap_or(0),
            "-c" | "-f" | "--port" | "--setup" | "--pkg-blacklist-file" | "--pkg-whitelist-file" => {
                words.next();
            }
            "-v" => loud = true,
            option if option.starts_with("--pct-") => {
                words.next();
            }
            option if option.starts_with('-') => {}
            number => count = number.parse::<u64>().ok(),
        }
    }
    let app = env.device.app();
    if package.as_ref().is_some_and(|p| *p != app.package) {
        env.print("** No activities found to run, monkey aborted.\n")?;
        return Ok(252);
    }
    let Some(count) = count else { return env.fail(255, "** Error: Count not specified") };
    // The home screen or another app can be in front of it, also after somebody has stopped the app.
    let is_in_front = env
        .device
        .activities()
        .first()
        .is_some_and(|top| top.package == app.package && top.state == "RESUMED");
    if let Some(class) = app.main_activity.as_ref().filter(|_| !is_in_front) {
        /// `FLAG_ACTIVITY_NEW_TASK` and `FLAG_ACTIVITY_RESET_TASK_IF_NEEDED`, as a home screen sends them.
        const FROM_HOME: u32 = 0x1020_0000;
        let intent = bareapk_control::Intent {
            action: Some("android.intent.action.MAIN".into()),
            component: Some(class.clone()),
            categories: vec!["android.intent.category.LAUNCHER".into()],
            flags: FROM_HOME,
            ..Default::default()
        };
        order(env, "monkey", Request::Send(intent))?;
    }
    let seed = seed.unwrap_or_else(|| env.os().monotonic_nanos() as u64);
    env.print(format!("  bash arg: {}\n", arguments.join("\n  bash arg: ")))?;
    if loud {
        env.print(format!(":Monkey: seed={seed} count={count}\n:AllowPackage: {}\n", app.package))?;
    }
    let mut state = seed | 1;
    let mut next = |most: u32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        ((state >> 16) % u64::from(most.max(1))) as u32
    };
    let mut done = 0;
    // One event only opens the app, which is how scripts use it.
    while count > 1 && done < count {
        env.check()?;
        let Ok((Reply::Info(info), _)) = ask(env, Request::Info) else {
            env.print(format!("** Monkey aborted due to error.\nEvents injected: {done}\n"))?;
            return Ok(1);
        };
        let mut place = || (next(info.width) as f32, next(info.height) as f32);
        let (from, to) = (place(), place());
        let code = match next(100) {
            0..60 => {
                touch(env, PointerAction::Down, from.0, from.1)?;
                touch(env, PointerAction::Up, from.0, from.1)?
            }
            60..85 => swipe(env, from, to, 100, 0)?,
            85..95 => order(
                env,
                "monkey",
                Request::Key { action: KeyAction::Press, code: 19 + next(5) as i32, meta: 0 },
            )?,
            _ => order(env, "monkey", Request::Key { action: KeyAction::Press, code: 4, meta: 0 })?,
        };
        done += 1;
        if code != 0 {
            env.print(format!("** Monkey aborted due to error.\nEvents injected: {done}\n"))?;
            return Ok(1);
        }
        std::thread::sleep(Duration::from_millis(wait));
    }
    env.print(format!("Events injected: {count}\n## Network stats: elapsed time={}ms (0ms mobile, 0ms wifi, 0ms not connected)\n", wait * count))?;
    if loud {
        env.print("// Monkey finished\n")?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_names() {
        assert_eq!(
            [key("KEYCODE_BACK"), key("enter"), key("4"), key("A"), key("KEYCODE_9"), key("F1")],
            [4, 66, 4, 29, 16, 131].map(Some)
        );
        assert_eq!([key("nothing"), key("F13")], [None, None]);
    }
}
