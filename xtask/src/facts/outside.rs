//! The ways to ask from the shell, which apps and people use too.

use std::collections::BTreeMap;

use super::Answer;

/// Runs a command on the phone and gives what it prints.
pub type Shell<'a> = dyn FnMut(&str) -> Result<String, String> + 'a;

#[derive(Default)]
pub struct Outside {
    pub answers: Vec<Answer>,
    pub texts: BTreeMap<String, String>,
}

/// Commands whose whole text is searched for names.
const TEXTS: [&str; 21] = [
    "getprop",
    "settings list global",
    "settings list secure",
    "settings list system",
    "dumpsys battery",
    "dumpsys display",
    "dumpsys SurfaceFlinger",
    "dumpsys window",
    "dumpsys input",
    "dumpsys wifi",
    "dumpsys connectivity",
    "dumpsys telephony.registry",
    "dumpsys bluetooth_manager",
    "dumpsys location",
    "dumpsys sensorservice",
    "dumpsys media.camera",
    "dumpsys meminfo",
    "dumpsys cpuinfo",
    "pm list features",
    "pm list packages",
    "uname -a; cat /proc/version; hostname",
];

/// What follows a name in a text, until the end of the line.
fn after<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let line = text.lines().find_map(|line| line.trim_start().strip_prefix(name))?;
    Some(line.trim())
}

/// `1080x2400` with the smaller side first.
fn upright(size: &str) -> Option<String> {
    let (width, height) = size.split_once('x')?;
    let (width, height): (u32, u32) = (width.trim().parse().ok()?, height.trim().parse().ok()?);
    Some(format!("{}x{}", width.min(height), width.max(height)))
}

/// The state of a battery in the words of the kernel, from the number of `BatteryManager`.
pub fn battery_status(number: &str) -> Option<&'static str> {
    Some(match number {
        "2" => "Charging",
        "3" => "Discharging",
        "4" => "Not charging",
        "5" => "Full",
        _ => return None,
    })
}

/// The properties that `getprop` prints, by their names.
fn properties(text: &str) -> BTreeMap<&str, &str> {
    let pair = |line| Some(str::strip_prefix(line, "[")?.strip_suffix(']')?.split_once("]: [")?);
    text.lines().filter_map(pair).collect()
}

/// Names of properties that the shell may see and apps may not, or that change by themselves.
fn is_for_shell(name: &str) -> bool {
    name.contains("serial")
        || name.starts_with("init.svc")
        || name.starts_with("persist.adb")
        || name.starts_with("service.")
}

/// Asks all. `of_app` is what the app sees of the properties.
pub fn ask(shell: &mut Shell, of_app: &str) -> Result<Outside, String> {
    let mut out = Outside::default();
    for command in TEXTS {
        out.texts.insert(format!("shell, {command}"), shell(command)?);
    }
    let text = |command: &str| out.texts.get(&format!("shell, {command}")).map_or("", String::as_str);
    let mut answers = Vec::new();
    let mut say = |fact: &str, way: &str, answer: Option<String>| {
        answers.extend(answer.filter(|a| !a.is_empty()).map(|answer| Answer::new(fact, way, answer)));
    };

    let (own, other) = (properties(text("getprop")), properties(of_app));
    let differs = |(name, value): (&&str, &&str)| {
        let of_app = other.get(name)?;
        (of_app != value && !is_for_shell(name)).then(|| (*name, *value, *of_app))
    };
    for (name, in_shell, in_app) in own.iter().filter_map(differs) {
        say(&format!("property {name}"), "getprop of the shell", Some(in_shell.to_owned()));
        say(&format!("property {name}"), "getprop of the app", Some(in_app.to_owned()));
    }
    for (fact, name) in [
        ("identity.model", "ro.product.model"),
        ("identity.brand", "ro.product.brand"),
        ("identity.device", "ro.product.device"),
        ("build.fingerprint", "ro.build.fingerprint"),
        ("processor.abis", "ro.product.cpu.abilist"),
        ("region.time_zone", "persist.sys.timezone"),
    ] {
        say(fact, "getprop of the shell", own.get(name).map(|v| (*v).to_owned()));
    }

    let battery = text("dumpsys battery");
    let way = "dumpsys battery";
    say("battery.percent", way, after(battery, "level:").map(str::to_owned));
    say("battery.status", way, after(battery, "status:").and_then(battery_status).map(str::to_owned));
    say("battery.health", way, after(battery, "health:").map(str::to_owned));
    say("battery.voltage_mv", way, after(battery, "voltage:").map(str::to_owned));
    say("battery.technology", way, after(battery, "technology:").map(str::to_owned));
    let degrees = after(battery, "temperature:").and_then(|t| t.parse::<f32>().ok());
    say("battery.temperature", way, degrees.map(|t| format!("{:.1}", t / 10.0)));
    let sources = [("AC powered:", "1"), ("USB powered:", "2"), ("Wireless powered:", "4")];
    let source = sources.iter().find(|(name, _)| after(battery, name) == Some("true"));
    say("battery.plugged", way, Some(source.map_or("0", |(_, number)| number).to_owned()));

    // `GLES: vendor, renderer, version`. A version can have commas, and the other two have none.
    let gles =
        after(text("dumpsys SurfaceFlinger"), "GLES:").map(|line| line.splitn(3, ", ").collect::<Vec<_>>());
    for (at, fact) in ["graphics.vendor", "graphics.renderer", "graphics.version"].into_iter().enumerate() {
        say(
            fact,
            "dumpsys SurfaceFlinger",
            gles.as_ref().and_then(|all| all.get(at)).map(|v| (*v).to_owned()),
        );
    }

    let size = shell("wm size")?;
    say(
        "screen.size",
        "wm size",
        after(&size, "Override size:").or_else(|| after(&size, "Physical size:")).and_then(upright),
    );
    let density = shell("wm density")?;
    let density = after(&density, "Override density:").or_else(|| after(&density, "Physical density:"));
    say("screen.density", "wm density", density.map(str::to_owned));

    for (fact, command) in [
        ("identity.name", "settings get global device_name"),
        ("screen.brightness", "settings get system screen_brightness"),
        ("screen.is_on_timeout_ms", "settings get system screen_off_timeout"),
        ("region.time_zone", "getprop persist.sys.timezone"),
        ("build.kernel_release", "uname -r"),
        ("processor.machine", "uname -m"),
        ("processor.cores", "grep -c ^processor /proc/cpuinfo"),
        ("processor.cores", "nproc"),
    ] {
        let answer = shell(command)?.trim().to_owned();
        say(fact, &format!("shell, {command}"), Some(answer).filter(|a| a != "null"));
    }
    out.answers = answers;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_shell_prints() {
        let mut shell = |command: &str| {
            Ok(match command {
                "getprop" => "[ro.product.model]: [Rose 1]\n[ro.serialno]: [A1]\n[a.b]: [1]\n",
                "dumpsys battery" => {
                    "Current Battery Service state:\n  AC powered: false\n  USB powered: true\n  status: 2\n  level: 76\n  temperature: 275\n"
                }
                "dumpsys SurfaceFlinger" => "Things\nGLES: ARM, Mali-G715, OpenGL ES 3.2 v1.r44p1-01eac0, rest\n",
                "wm size" => "Physical size: 2400x1080\nOverride size: 1080x2340\n",
                "settings get global device_name" => "null\n",
                _ => "",
            }
            .to_owned())
        };
        let out = ask(&mut shell, "[ro.product.model]: [Rose 1]\n[ro.serialno]: []\n[a.b]: [2]\n").unwrap();
        let of = |fact: &str| {
            let all = out.answers.iter().filter(|a| a.fact == fact);
            all.map(|a| a.answer.as_str()).collect::<Vec<_>>()
        };
        assert_eq!((of("battery.percent"), of("battery.status")), (vec!["76"], vec!["Charging"]));
        assert_eq!((of("battery.temperature"), of("battery.plugged")), (vec!["27.5"], vec!["2"]));
        assert_eq!(of("graphics.version"), ["OpenGL ES 3.2 v1.r44p1-01eac0, rest"]);
        assert_eq!((of("graphics.renderer"), of("screen.size")), (vec!["Mali-G715"], vec!["1080x2340"]));
        assert_eq!((of("property a.b"), of("property ro.serialno")), (vec!["1", "2"], vec![]));
        assert!(of("identity.name").is_empty());
        assert_eq!(of("identity.model"), ["Rose 1"]);
    }
}
