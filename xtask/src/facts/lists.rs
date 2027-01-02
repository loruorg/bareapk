//! The lists of a phone: sensors, cameras, codecs, apps and what its person has saved. And the answers that are as good as the
//! same: values of a sensor that is never quite still, and times of a clock that goes on.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::outside::Shell;
use super::{Answer, Facts};

const NONE: &str = "none";
/// How many times its noise a sensor at rest can be away from its value.
const NOISES: f64 = 8.0;
/// For a sensor without a given noise.
const USUAL_NOISE: f64 = 0.1;
/// The first question and the last one are some seconds apart.
const CLOCKS_MS: f64 = 10_000.0;
const VALUES: &str = "sensors.values.";
const UP: &str = "clock.up_minutes";

/// Sensors that wake the phone unless an app asks for the other kind.
const WAKING: [&str; 7] = [
    "android.sensor.proximity",
    "android.sensor.significant_motion",
    "android.sensor.tilt_detector",
    "android.sensor.wake_gesture",
    "android.sensor.glance_gesture",
    "android.sensor.pick_up_gesture",
    "android.sensor.hinge_angle",
];

/// A number as the app writes it. It has 32 bits there.
fn short(value: &Value) -> Option<String> {
    Some(format!("{}", value.as_f64()? as f32))
}

fn plain(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Object(_) | Value::Array(_) => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn shorts(value: &Value, between: &str) -> Option<String> {
    Some(value.as_array()?.iter().map(short).collect::<Option<Vec<_>>>()?.join(between))
}

/// One text of each entry, or nothing when one has no such field.
fn each(all: &[Value], between: &str, of: impl Fn(&Value) -> Option<String>) -> Option<String> {
    Some(all.iter().map(of).collect::<Option<Vec<_>>>()?.join(between))
}

fn list<'a>(device: &'a Value, name: &str) -> Option<&'a [Value]> {
    device.get(name)?.as_array().map(Vec::as_slice)
}

/// Lines in an order that does not say how the phone keeps them.
fn sorted(mut all: Vec<String>) -> String {
    all.sort_unstable();
    if all.is_empty() { NONE.to_owned() } else { all.join(", ") }
}

/// The sensor that an app gets when it asks for a type.
fn usual<'a>(all: &'a [Value], kind: &str) -> Option<&'a Value> {
    all.iter().find(|one| one["type"] == kind && one["is_wake_up"] == WAKING.contains(&kind))
}

/// The answers that follow from the lists of a phone.
pub fn expected(device: &Value, way: &str) -> Vec<Answer> {
    let mut out = Vec::new();
    let mut say = |fact: &str, answer: Option<String>| out.extend(answer.map(|a| Answer::new(fact, way, a)));
    if let Some(all) = list(device, "sensors") {
        say("sensors.count", Some(all.len().to_string()));
        for (fact, field) in [
            ("types", "type"),
            ("names", "name"),
            ("vendors", "vendor"),
            ("versions", "version"),
            ("min_delays", "min_delay_us"),
            ("max_delays", "max_delay_us"),
            ("wake_ups", "is_wake_up"),
        ] {
            say(&format!("sensors.{fact}"), each(all, ", ", |one| plain(&one[field])));
        }
        for (fact, field) in [("ranges", "range"), ("resolutions", "resolution"), ("powers", "power_ma")] {
            say(&format!("sensors.{fact}"), each(all, ", ", |one| short(&one[field])));
        }
        for kind in all.iter().filter_map(|one| one["type"].as_str()) {
            let values = usual(all, kind).and_then(|one| shorts(&one["values"], " "));
            say(&format!("{VALUES}{kind}"), values.filter(|values| !values.is_empty()));
        }
    }
    if let Some(all) = list(device, "cameras") {
        say("cameras.count", Some(all.len().to_string()));
        for (fact, field) in [
            ("facings", "facing"),
            ("orientations", "orientation"),
            ("flashes", "has_flash"),
            ("levels", "level"),
        ] {
            say(&format!("cameras.{fact}"), each(all, " ", |one| plain(&one[field])));
        }
        let size = |one: &Value, width: &str, height: &str| {
            Some(format!("{}x{}", short(&one[width])?, short(&one[height])?))
        };
        say("cameras.sizes", each(all, " ", |one| size(one, "width", "height")));
        say("cameras.sensor_sizes", each(all, " ", |one| size(one, "sensor_width", "sensor_height")));
        say("cameras.focal_lengths", each(all, " ", |one| shorts(&one["focal_lengths"], ",")));
        say("cameras.apertures", each(all, " ", |one| shorts(&one["apertures"], ",")));
    }
    if let Some(all) = list(device, "codecs") {
        say("codecs.names", each(all, ", ", |one| plain(&one["name"])));
        let aliases = all.iter().filter_map(|one| one["aliases"].as_array()).flatten();
        say("codecs.aliases", Some(sorted(aliases.filter_map(plain).collect())));
        for one in all {
            let Some(name) = one["name"].as_str() else { continue };
            let types = one["types"].as_array().and_then(|types| each(types, ",", plain));
            say(&format!("codecs.{name}.types"), types);
            say(&format!("codecs.{name}.is_encoder"), plain(&one["is_encoder"]));
            say(&format!("codecs.{name}.is_hardware"), plain(&one["is_hardware"]));
            let size = plain(&one["max_width"]).zip(plain(&one["max_height"]));
            say(&format!("codecs.{name}.size"), size.map(|(width, height)| format!("{width}x{height}")));
        }
    }
    if let Some(all) = device.get("audio").and_then(Value::as_object) {
        for (name, value) in all {
            say(&format!("audio.{name}"), plain(value));
        }
        for (name, steps) in all.get("volumes").and_then(Value::as_object).into_iter().flatten() {
            say(&format!("audio.volumes.{name}"), plain(steps));
        }
    }
    for one in list(device, "apps").into_iter().flatten() {
        let Some(package) = one["package"].as_str() else { continue };
        let words = ["name", "version_name", "version_code"].iter().map(|field| plain(&one[*field]));
        say(&format!("apps.{package}"), words.collect::<Option<Vec<_>>>().map(|all| all.join(" ")));
    }
    if let Some(all) = list(device, "contacts") {
        let of = |one: &Value| {
            let name = plain(&one["name"]).unwrap_or_default();
            let numbers = one["numbers"].as_array().into_iter().flatten().filter_map(plain);
            numbers.map(|number| format!("{name} {number}")).collect::<Vec<_>>()
        };
        say("contacts", Some(sorted(all.iter().flat_map(of).collect())));
    }
    for (name, first, second) in
        [("calls", "number", "seconds"), ("calendar", "title", "starts_at"), ("messages", "number", "text")]
    {
        let of = |one: &Value| Some(format!("{} {}", plain(&one[first])?, plain(&one[second])?));
        say(name, list(device, name).map(|all| sorted(all.iter().filter_map(of).collect())));
    }
    if let Some(all) = device.pointer("/bluetooth/paired").and_then(Value::as_array) {
        let of = |one: &Value| Some(format!("{} {}", plain(&one["name"])?, plain(&one["address"])?));
        say("bluetooth.paired", Some(sorted(all.iter().filter_map(of).collect())));
    }
    say("clock.first_boot", device.pointer("/clock/started_at").and_then(plain));
    out
}

/// What the shell says about the same lists.
pub fn of_shell(device: &Value, way: &str, shell: &mut Shell) -> Result<Vec<Answer>, String> {
    let mut out = Vec::new();
    if let Some(all) = list(device, "apps") {
        let shown = shell("pm list packages")?;
        for package in all.iter().filter_map(|one| one["package"].as_str()) {
            let is_there = shown.lines().any(|line| line.strip_prefix("package:") == Some(package));
            let fact = format!("apps.{package}.is_there");
            out.push(Answer::new(&fact, way, "yes"));
            out.push(Answer::new(&fact, "pm list packages", if is_there { "yes" } else { "no" }));
        }
    }
    Ok(out)
}

/// The minutes in what `uptime` prints, such as ` 12:00:00 up 5 days, 3:04,  load average: 0.1, 0.1, 0.1`.
fn minutes_up(text: &str) -> Option<u64> {
    let mut out = 0;
    for part in text.split_once(" up ")?.1.split(',').map(str::trim) {
        if let Some((hours, minutes)) = part.split_once(':').filter(|_| !part.starts_with("load")) {
            return Some(out + hours.parse::<u64>().ok()? * 60 + minutes.parse::<u64>().ok()?);
        }
        let (number, unit) = part.split_once(' ')?;
        let Ok(number) = number.parse::<u64>() else { break };
        match unit.trim() {
            "min" => return Some(out + number),
            "day" | "days" => out += number * 24 * 60,
            _ => break,
        }
    }
    Some(out)
}

fn first_number(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

/// Asks for the time in seconds, and compares it with that of this computer. Gives the time that the phone has to have.
fn ask_time(
    out: &mut Vec<Answer>,
    shell: &mut Shell,
    (way, offset): (&str, i64),
    (what, command): (&str, &str),
) -> Result<i64, String> {
    let real = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| format!("the clock: {e}"))?;
    let wanted = real.as_millis() as i64 + offset;
    let shown = shell(command)?;
    let answer = match first_number(&shown) {
        Some(seconds) => format!("{:.0}", seconds * 1000.0),
        None => format!("no time: {}", shown.trim()),
    };
    let fact = format!("clock.now, {what}");
    out.extend([Answer::new(&fact, way, wanted.to_string()), Answer::new(&fact, command, answer)]);
    Ok(wanted)
}

/// The clock of the phone, asked from the shell and compared with that of this computer. `moved` is how far somebody has moved it
/// since the start: the phone runs for as long as before, so its start moves too.
pub fn clock(
    device: Option<&Value>,
    moved: i64,
    way: &str,
    shell: &mut Shell,
) -> Result<Vec<Answer>, String> {
    let number = |field| device.and_then(|device| device.pointer(field)).and_then(Value::as_i64);
    let given = (way, number("/clock/offset_ms").unwrap_or(0));
    let mut out = Vec::new();
    ask_time(&mut out, shell, given, ("the day", "date +%s"))?;
    let file = "f=/data/local/tmp/facts-clock; touch $f; stat -c %Y $f; rm $f";
    ask_time(&mut out, shell, given, ("a new file", file))?;
    let line = "log -t Clock now; logcat -d -v epoch -s Clock | tail -n 1";
    let wanted = ask_time(&mut out, shell, given, ("a line of the log", line))?;
    if let Some(started) = number("/clock/started_at").map(|started| started + moved) {
        out.push(Answer::new("clock.started_at", way, started.to_string()));
        out.push(Answer::new(UP, way, ((wanted - started) / 60_000).to_string()));
    }
    let shown = shell("uptime")?;
    let minutes =
        minutes_up(&shown).map_or_else(|| format!("no time: {}", shown.trim()), |all| all.to_string());
    out.push(Answer::new(UP, "uptime", minutes));
    let seconds = first_number(&shell("cat /proc/uptime")?);
    out.extend(
        seconds.map(|seconds| Answer::new(UP, "/proc/uptime", format!("{:.0}", (seconds / 60.0).floor()))),
    );
    Ok(out)
}

/// How far a value of a sensor can be from the one at rest.
fn play(device: Option<&Value>, kind: &str) -> f64 {
    let sensor = device.and_then(|device| list(device, "sensors")).and_then(|all| usual(all, kind));
    let number = |field| sensor.and_then(|one| one[field].as_f64());
    number("noise").map_or(USUAL_NOISE, |noise| noise * NOISES) + 2.0 * number("resolution").unwrap_or(0.0)
}

/// If all numbers of a text are near those of another one. The first text can have fewer.
fn is_near(base: &str, other: &str, play: f64) -> bool {
    let numbers = |text: &str| text.split(' ').map(str::parse::<f64>).collect::<Result<Vec<_>, _>>();
    let (Ok(base), Ok(other)) = (numbers(base), numbers(other)) else { return false };
    base.len() <= other.len() && base.iter().zip(&other).all(|(a, b)| (a - b).abs() <= play)
}

/// If two lists have the same numbers with 32 bits. Java can write more digits than the number needs.
fn is_equal(base: &str, other: &str) -> bool {
    let numbers = |text: &str| text.split(", ").map(str::parse::<f32>).collect::<Result<Vec<_>, _>>();
    matches!((numbers(base), numbers(other)), (Ok(base), Ok(other)) if base == other)
}

/// If the largest picture of a codec is the given one: each side has that limit. A codec that also takes upright pictures has the larger
/// limit for both sides, and its widest picture is the given one.
fn is_size(given: &str, sides: &str, widest: Option<&String>) -> bool {
    let larger = || {
        let (width, height) = given.split_once('x')?;
        let most = width.parse::<u32>().ok()?.max(height.parse().ok()?);
        Some(format!("{most}x{most}"))
    };
    given == sides
        || larger().is_some_and(|both| both == sides) && widest.is_some_and(|widest| widest == given)
}

/// Gives answers that are as good as the same one text: that of the phone as given, or else the first one.
pub fn settle(facts: &mut Facts, device: Option<&Value>, given: &str) {
    let widest: BTreeMap<String, String> = facts
        .0
        .iter()
        .filter_map(|(fact, ways)| {
            Some((fact.strip_suffix(".widest")?.to_owned(), ways.first()?.answer.clone()))
        })
        .collect();
    for (fact, ways) in &mut facts.0 {
        if let Some(codec) = fact.strip_prefix("codecs.").and(fact.strip_suffix(".size")) {
            let from_phone = [super::profile::WAY, super::profile::SHOWN];
            let Some(base) = ways.iter().find(|one| from_phone.contains(&one.way.as_str())) else { continue };
            let base = base.answer.clone();
            for one in ways.iter_mut().filter(|one| is_size(&base, &one.answer, widest.get(codec))) {
                one.answer.clone_from(&base);
            }
            continue;
        }
        let is_list = ["sensors.ranges", "sensors.resolutions", "sensors.powers"].contains(&fact.as_str());
        let play = match fact.strip_prefix(VALUES) {
            Some(kind) => play(device, kind),
            None if fact == "clock.started_at" || fact.starts_with("clock.now") => CLOCKS_MS,
            None if fact == UP => 1.0,
            None if is_list => 0.0,
            None => continue,
        };
        let Some(base) = ways.iter().find(|one| one.way == given).or(ways.first()) else { continue };
        let base = base.answer.clone();
        let is_same = |answer: &str| is_near(&base, answer, play) || is_list && is_equal(&base, answer);
        for one in ways.iter_mut().filter(|one| is_same(&one.answer)) {
            one.answer.clone_from(&base);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn phone() -> Value {
        json!({
            "sensors": [
                { "type": "android.sensor.accelerometer", "name": "Rose A", "vendor": "Garden", "version": 1, "range": 156.906,
                  "resolution": 0.00059855, "power_ma": 0.17, "min_delay_us": 2000, "max_delay_us": 1000000,
                  "is_wake_up": false, "values": [0.03, 0.11, 9.79], "noise": 0.012 },
                { "type": "android.sensor.proximity", "name": "Rose P", "vendor": "Garden", "version": 2, "range": 5,
                  "resolution": 1, "power_ma": 0.1, "min_delay_us": 0, "max_delay_us": 0, "is_wake_up": false, "values": [5] },
            ],
            "cameras": [{ "facing": "back", "orientation": 90, "width": 4080, "height": 3072, "focal_lengths": [7.06],
                          "apertures": [1.68, 2.4], "sensor_width": 9.77, "sensor_height": 7.36, "has_flash": true, "level": "full" }],
            "codecs": [{ "name": "c2.rose", "types": ["video/avc"], "is_encoder": false, "is_hardware": true, "max_width": 640,
                         "max_height": 480, "aliases": ["OMX.rose"] }],
            "apps": [{ "package": "com.example.rose", "name": "Rose", "version_name": "1.2", "version_code": 12 }],
            "contacts": [{ "name": "Lily", "numbers": ["2", "1"] }],
            "calls": [],
            "clock": { "started_at": 1_798_778_849_008_u64, "offset_ms": 3_600_000 },
        })
    }

    #[test]
    fn lists_become_answers() {
        let all = expected(&phone(), "given");
        let of = |fact: &str| all.iter().find(|a| a.fact == fact).map(|a| a.answer.as_str());
        assert_eq!((of("sensors.count"), of("sensors.names")), (Some("2"), Some("Rose A, Rose P")));
        assert_eq!(
            (of("sensors.ranges"), of("sensors.resolutions")),
            (Some("156.906, 5"), Some("0.00059855, 1"))
        );
        assert_eq!(of("sensors.values.android.sensor.accelerometer"), Some("0.03 0.11 9.79"));
        // An app that asks for this type gets one that wakes the phone, and there is none.
        assert_eq!(of("sensors.values.android.sensor.proximity"), None);
        assert_eq!((of("cameras.sizes"), of("cameras.sensor_sizes")), (Some("4080x3072"), Some("9.77x7.36")));
        assert_eq!((of("cameras.apertures"), of("cameras.flashes")), (Some("1.68,2.4"), Some("true")));
        assert_eq!((of("codecs.c2.rose.size"), of("codecs.aliases")), (Some("640x480"), Some("OMX.rose")));
        assert_eq!(
            (of("apps.com.example.rose"), of("contacts")),
            (Some("Rose 1.2 12"), Some("Lily 1, Lily 2"))
        );
        assert_eq!((of("calls"), of("messages")), (Some("none"), None));
    }

    #[test]
    fn the_shell_knows_the_apps() {
        let mut shell = |_: &str| Ok("package:com.example.roses\n".to_owned());
        let mut facts = Facts::default();
        facts.add(of_shell(&phone(), "given", &mut shell).unwrap());
        assert_eq!(
            facts.red().map(|(fact, _)| fact.as_str()).collect::<Vec<_>>(),
            ["apps.com.example.rose.is_there"]
        );
    }

    #[test]
    fn the_shell_knows_the_time() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 3601;
        let mut phone = phone();
        phone["clock"]["started_at"] = json!((now - 2 * 86_400 - 300) * 1000);
        let mut shell = |command: &str| {
            Ok(match command {
                "uptime" => " 12:00:00 up 2 days,  5 min,  load average: 0.10, 0.20, 0.30\n".to_owned(),
                "cat /proc/uptime" => "173100.5 9.0\n".to_owned(),
                "date +%s" => format!("{now}\n"),
                other if other.starts_with("f=") => "\n".to_owned(),
                _ => format!("{now}.120  10  10 I Clock: now\n"),
            })
        };
        let mut facts = Facts::default();
        facts.add(clock(Some(&phone), 0, "given", &mut shell).unwrap());
        settle(&mut facts, Some(&phone), "given");
        assert_eq!(facts.red().map(|(fact, _)| fact.as_str()).collect::<Vec<_>>(), ["clock.now, a new file"]);
        // Somebody has moved the clock by an hour, and the phone still runs for two days.
        phone["clock"]["offset_ms"] = json!(7_200_000);
        let moved = clock(Some(&phone), 3_600_000, "given", &mut shell).unwrap();
        let minutes =
            moved.iter().find(|one| one.fact == UP && one.way == "given").unwrap().answer.parse::<u64>();
        assert!(matches!(minutes, Ok(2884..=2886)), "{minutes:?}");
    }

    #[test]
    fn reads_how_long_the_phone_runs() {
        assert_eq!(
            minutes_up(" 00:16:20 up 2 days,  5:30, 38 users,  load average: 36.40, 25.02"),
            Some(2 * 1440 + 330)
        );
        assert_eq!(minutes_up(" 00:16:20 up 7 min,  load average: 1.0"), Some(7));
        assert_eq!(minutes_up(" 00:16:20 up 1 day,  0 min"), Some(1440));
        assert_eq!(minutes_up("roses"), None);
    }

    #[test]
    fn a_codec_has_its_largest_picture() {
        let widest = |text: &str| Some(text.to_owned());
        assert!(is_size("4096x4096", "4096x4096", widest("4096x2176").as_ref()));
        assert!(is_size("4096x2304", "4096x4096", widest("4096x2304").as_ref()));
        assert!(!is_size("4096x2304", "4096x4096", widest("4096x4096").as_ref()));
        assert!(
            !is_size("3840x2160", "4096x4096", widest("3840x2160").as_ref()) && !is_size("9x9", "8x8", None)
        );
        let mut facts = Facts::default();
        facts.add([
            Answer::new("codecs.a.size", "MediaCodecList", "4096x4096"),
            Answer::new("codecs.a.widest", "MediaCodecList", "4096x2304"),
            Answer::new("codecs.a.size", "get_device", "4096x2304"),
        ]);
        settle(&mut facts, None, "given");
        assert_eq!(facts.red().count(), 0);
    }

    #[test]
    fn a_number_can_be_written_in_two_ways() {
        let mut facts = Facts::default();
        facts.add([
            Answer::new("sensors.ranges", "SensorManager", "5, 4294969900"),
            Answer::new("sensors.ranges", "given", "5, 4294970000"),
            Answer::new("sensors.powers", "SensorManager", "5, 1"),
            Answer::new("sensors.powers", "given", "5, 2"),
        ]);
        settle(&mut facts, None, "given");
        assert_eq!(facts.red().map(|(fact, _)| fact.as_str()).collect::<Vec<_>>(), ["sensors.powers"]);
    }

    #[test]
    fn a_sensor_at_rest_moves_a_little() {
        let fact = "sensors.values.android.sensor.accelerometer";
        let mut facts = Facts::default();
        facts.add([
            Answer::new(fact, "SensorManager", "0.05 0.1 9.8"),
            Answer::new(fact, "ASensorManager", "0.05 0.5 9.8"),
            Answer::new(fact, "given", "0.03 0.11 9.79"),
        ]);
        settle(&mut facts, Some(&phone()), "given");
        let all: Vec<&str> = facts.0[fact].iter().map(|one| one.answer.as_str()).collect();
        assert_eq!(all, ["0.03 0.11 9.79", "0.05 0.5 9.8", "0.03 0.11 9.79"]);
        assert!(!is_near("1 2", "1", 1.0) && !is_near("nothing", "1", 1.0) && is_near("1", "1.5 7", 0.5));
    }
}
