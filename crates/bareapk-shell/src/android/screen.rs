//! `screencap`, `uiautomator` and `wm`.

use bareapk_control::{Orientation, Reply, Request, SessionInfo, ViewNode};

use super::{ask, order};
use crate::io::Done;
use crate::options::Options;
use crate::run::Env;

pub(super) fn info(env: &Env) -> Option<SessionInfo> {
    match ask(env, Request::Info) {
        Ok((Reply::Info(info), _)) => Some(info),
        _ => None,
    }
}

pub(super) fn screencap(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "screencap", arguments, "hpjd:a", &[("hint-for-seamless", 'h')])?;
    let file = options.rest.first();
    let raw = !options.has('p') && !file.is_some_and(|f| f.ends_with(".png"));
    let (width, height, mut data) = match ask(env, Request::Screenshot { raw }) {
        Ok((Reply::Screenshot { width, height }, data)) => (width, height, data.to_vec()),
        Ok(_) => return env.fail(1, "Capturing failed"),
        Err(e) => return env.fail(1, format!("Capturing failed: {}", e.message)),
    };
    if raw {
        // Width, height, `HAL_PIXEL_FORMAT_RGBA_8888` and the color space sRGB come first.
        let head: Vec<u8> = [width, height, 1, 1].into_iter().flat_map(u32::to_le_bytes).collect();
        data.splice(0..0, head);
    }
    match file {
        None => env.print(data)?,
        Some(file) => match env.create(file, false) {
            Ok(output) => output.write(&data)?,
            Err(e) => return env.fail(1, format!("Error opening file: {file} ({})", e.message())),
        },
    }
    Ok(0)
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&apos;",
            '\n' => out += "&#10;",
            // XML has no other control letters.
            c if c < ' ' => out.push('.'),
            c => out.push(c),
        }
    }
    out
}

fn node(out: &mut String, view: &ViewNode, index: usize, package: &str) {
    let b = &view.bounds;
    let text = |text: &Option<String>| escape(text.as_deref().unwrap_or_default());
    *out += &format!(
        "<node index=\"{index}\" text=\"{}\" resource-id=\"{}\" class=\"{}\" package=\"{package}\" content-desc=\"{}\" \
         checkable=\"{}\" checked=\"{}\" clickable=\"{}\" enabled=\"{}\" focusable=\"{}\" focused=\"{}\" \
         scrollable=\"{}\" long-clickable=\"false\" password=\"{}\" selected=\"{}\" bounds=\"[{},{}][{},{}]\"",
        text(&view.text),
        text(&view.id),
        escape(&view.class),
        text(&view.description),
        view.checkable,
        view.checked,
        view.clickable,
        view.enabled,
        view.focusable,
        view.focused,
        view.scrollable,
        view.password,
        view.selected,
        b.left,
        b.top,
        b.right,
        b.bottom
    );
    if view.children.is_empty() {
        *out += " />";
        return;
    }
    out.push('>');
    for (i, child) in view.children.iter().enumerate() {
        node(out, child, i, package);
    }
    *out += "</node>";
}

/// The views as `uiautomator dump` writes them.
fn hierarchy(windows: &[ViewNode], package: &str, rotation: u32) -> String {
    let mut out = format!(
        "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"{rotation}\">"
    );
    // The highest window is the one that a person uses.
    if let Some(top) = windows.last() {
        node(&mut out, top, 0, package);
    }
    out + "</hierarchy>"
}

fn rotation(info: &SessionInfo) -> u32 {
    match info.orientation {
        Orientation::Portrait => 0,
        Orientation::Landscape => 1,
        Orientation::ReversePortrait => 2,
        Orientation::ReverseLandscape => 3,
    }
}

pub(super) fn uiautomator(env: &mut Env, arguments: &[String]) -> Done {
    if arguments.first().is_none_or(|a| a != "dump") {
        return env.fail(1, "Usage: uiautomator dump [--compressed] [file]");
    }
    // The tree is asked for when the app rests. One that never does is read as it is.
    let _ = ask(env, Request::WaitForIdle { quiet_ms: 300, timeout_ms: 5000 });
    let windows = match ask(env, Request::ViewTree) {
        Ok((Reply::ViewTree { windows }, _)) => windows,
        Ok(_) => return env.fail(1, "ERROR: null root node returned by UiTestAutomationBridge."),
        Err(e) => return env.fail(1, format!("ERROR: {}", e.message)),
    };
    let info = info(env);
    // A screen of the system over the app has its own package.
    let front = env.device.activities().into_iter().find(|activity| activity.state == "RESUMED");
    let package = front.map(|activity| activity.package).or(info.as_ref().map(|i| i.package.clone()));
    let package = package.unwrap_or_default();
    let xml = hierarchy(&windows, &package, info.as_ref().map_or(0, rotation));
    let file = arguments[1..].iter().find(|a| !a.starts_with('-')).cloned();
    let file = file.unwrap_or_else(|| "/sdcard/window_dump.xml".into());
    if file == "/dev/tty" || file == "/dev/stdout" {
        env.print(format!("{xml}UI hierchary dumped to: {file}\n"))?;
        return Ok(0);
    }
    match env.create(&file, false) {
        Ok(output) => output.write(xml.as_bytes())?,
        Err(e) => return env.fail(1, format!("ERROR: {file}: {}", e.message())),
    }
    env.print(format!("UI hierchary dumped to: {file}\n"))?;
    Ok(0)
}

pub(super) fn wm(env: &mut Env, arguments: &[String]) -> Done {
    let mut words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    // The number of a display. There is only one.
    if let Some(at) = words.iter().position(|w| *w == "-d") {
        words.drain(at..words.len().min(at + 2));
    }
    let Some(info) = info(env) else { return env.fail(1, "wm: the session does not answer") };
    let is_wide = rotation(&info) % 2 == 1;
    // The size of the device as it was made, which turning it does not change.
    let (width, height) = if is_wide { (info.height, info.width) } else { (info.width, info.height) };
    match words[..] {
        ["size"] => env.print(format!("Physical size: {width}x{height}\n")).map(|()| 0),
        ["size", "reset"] | ["density", "reset"] => Ok(0),
        ["size", size] => {
            let parts = size.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            let Some((width, height)) = parts else {
                return env.fail(255, format!("Error: bad size {size}"));
            };
            order(env, "wm", Request::Resize { width, height, density: info.density })
        }
        ["density"] => env.print(format!("Physical density: {}\n", info.density)).map(|()| 0),
        ["density", density] => match density.parse() {
            Ok(density) => order(env, "wm", Request::Resize { width, height, density }),
            Err(_) => env.fail(255, format!("Error: bad density {density}")),
        },
        ["user-rotation" | "set-user-rotation", "free" | "lock"] => Ok(0),
        ["user-rotation"] => env.print(format!("lock {}\n", rotation(&info))).map(|()| 0),
        ["user-rotation" | "set-user-rotation", "lock", turn] => {
            let orientation = match turn {
                "0" => Orientation::Portrait,
                "1" => Orientation::Landscape,
                "2" => Orientation::ReversePortrait,
                "3" => Orientation::ReverseLandscape,
                _ => return env.fail(255, format!("Error: bad rotation {turn}")),
            };
            order(env, "wm", Request::Rotate { orientation })
        }
        ["get-ignore-orientation-request"] => {
            let on = env.device.ignores_orientation();
            env.print(format!("ignoreOrientationRequest {on} for displayId=0\n")).map(|()| 0)
        }
        ["set-ignore-orientation-request", value] => {
            let on = match value {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return env.fail(255, format!("Error: expected true, 1, false, 0, but got {value}")),
            };
            match env.device.ignore_orientation(on) {
                Ok(()) => Ok(0),
                Err(e) => env.fail(1, format!("wm: {}", e.message)),
            }
        }
        ["dismiss-keyguard" | "fixed-to-user-rotation" | "set-fix-to-user-rotation", ..] => Ok(0),
        _ => env.fail(255, "usage: wm size|density|user-rotation|dismiss-keyguard"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_views() {
        let child = ViewNode { text: Some("a <b> & \"c\"\n".into()), enabled: true, ..ViewNode::default() };
        let root = ViewNode { class: "x.Y".into(), children: vec![child], ..ViewNode::default() };
        let xml = hierarchy(&[ViewNode::default(), root], "com.a", 1);
        assert!(xml.contains("rotation=\"1\"") && xml.contains("class=\"x.Y\" package=\"com.a\""));
        assert!(
            xml.contains("text=\"a &lt;b&gt; &amp; &quot;c&quot;&#10;\"")
                && xml.ends_with(" /></node></hierarchy>")
        );
    }
}
