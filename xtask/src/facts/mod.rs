//! Whether an app gets one answer for each fact about the phone, in each way to ask: `facts` of `tests/fixtures/apps` asks from
//! inside, this command from the shell, and a profile says what the answer has to be.

mod left;
mod lists;
mod outside;
mod profile;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::apps::Driver;
use left::Left;

const USAGE: &str = "usage: cargo xtask facts --program FILE [--device FILE]... [--apks FOLDER] [--out FOLDER]
  --device  a phone as JSON, in the form of `device` of the action `start`. Without one, the app sees the usual phone
  --apks    the folder with the app. The usual one is that of `cargo xtask app-fixtures facts`
  --out     the folder for the tables. The usual one is target/facts
BAREAPK_IMAGE names the platform folder.";

const ACTIVITY: &str = "com.example.facts.Everything";
/// Where the app writes its answers.
const RESULT: &str = "/sdcard/Android/data/com.example.facts/files/facts.jsonl";
/// The folder of the computer that the phone has too.
const SHARED: &str = "/storage/emulated/0/Computer";
/// The app waits for a page and for places. A busy computer needs more.
const PATIENCE: Duration = Duration::from_secs(240);
/// A proxy at the port of this computer that discards everything, where nobody listens.
const NOWHERE: &str = "http://127.0.0.1:9";
/// How an answer begins that is a refusal.
const REFUSED: &str = "! ";

/// One way to ask for a fact, with its answer.
#[derive(Clone, Debug, PartialEq)]
struct Answer {
    fact: String,
    way: String,
    answer: String,
}

impl Answer {
    fn new(fact: impl Into<String>, way: impl Into<String>, answer: impl Into<String>) -> Self {
        Self { fact: fact.into(), way: way.into(), answer: answer.into() }
    }

    fn is_refusal(&self) -> bool {
        self.answer.starts_with(REFUSED)
    }
}

/// All answers, by their fact.
#[derive(Default)]
struct Facts(BTreeMap<String, Vec<Answer>>);

/// What a run has found.
struct Found {
    facts: Facts,
    left: Vec<Left>,
    /// Fields of the phone that the program accepts and that do nothing yet, such as `device.sensors`.
    not_supported: Vec<String>,
}

impl Found {
    /// If a fact belongs to a field that does nothing yet.
    fn is_open(&self, fact: &str) -> bool {
        let mut names = self.not_supported.iter().filter_map(|path| path.strip_prefix("device."));
        names.any(|name| fact.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
    }
}

impl Facts {
    fn add(&mut self, all: impl IntoIterator<Item = Answer>) {
        for one in all {
            self.0.entry(one.fact.clone()).or_default().push(one);
        }
    }

    /// The different answers for a fact.
    fn answers(ways: &[Answer]) -> BTreeSet<&str> {
        ways.iter().filter(|one| !one.is_refusal()).map(|one| one.answer.as_str()).collect()
    }

    fn red(&self) -> impl Iterator<Item = (&String, &Vec<Answer>)> {
        self.0.iter().filter(|(_, ways)| Self::answers(ways).len() > 1)
    }
}

struct Options {
    program: PathBuf,
    image: PathBuf,
    devices: Vec<PathBuf>,
    apks: PathBuf,
    out: PathBuf,
}

impl Options {
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| PathBuf::from("target"), PathBuf::from);
        let image = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from);
        let mut program = None;
        let mut out = Self {
            program: PathBuf::new(),
            image: image.ok_or("BAREAPK_IMAGE is not set. It names a platform folder")?,
            devices: Vec::new(),
            apks: target.join("fixtures/apps"),
            out: target.join("facts"),
        };
        let mut all = arguments.iter();
        while let Some(argument) = all.next() {
            let value = all.next().ok_or_else(|| format!("{argument} needs a value\n{USAGE}"))?;
            let path = std::path::absolute(value).map_err(|e| format!("{value}: {e}"))?;
            match argument.as_str() {
                "--program" => program = Some(path),
                "--device" => out.devices.push(path),
                "--apks" => out.apks = path,
                "--out" => out.out = path,
                _ => return Err(format!("no option `{argument}`\n{USAGE}")),
            }
        }
        out.program = program.ok_or(USAGE)?;
        Ok(out)
    }
}

/// The app with machine code for a phone. Without one, for this computer.
fn apk_name(device: Option<&Value>) -> &'static str {
    let types = device.and_then(|device| device.pointer("/processor/abis")).and_then(Value::as_array);
    let has = |name: &str| types.is_none_or(|all| all.iter().any(|one| one == name));
    if cfg!(target_arch = "x86_64") && has("x86_64") { "facts-x86_64.apk" } else { "facts.apk" }
}

pub fn run(arguments: &[String]) -> Result<(), String> {
    let options = Options::parse(arguments)?;
    std::fs::create_dir_all(&options.out).map_err(|e| format!("{}: {e}", options.out.display()))?;
    let mut failures = Vec::new();
    let phones: Vec<Option<&PathBuf>> =
        if options.devices.is_empty() { vec![None] } else { options.devices.iter().map(Some).collect() };
    let mut write = |name: &str, found: &Found, is_phone: bool| -> Result<(), String> {
        let table = options.out.join(format!("{name}.md"));
        std::fs::write(&table, report(name, found)).map_err(|e| format!("{}: {e}", table.display()))?;
        println!("{}\nthe whole table: {}\n", summary(name, found), table.display());
        // Without a phone, the name of the program is what the app shall see.
        if found.facts.red().next().is_some() || is_phone && !found.left.is_empty() {
            failures.push(name.to_owned());
        }
        Ok(())
    };
    for file in phones {
        let name = file.and_then(|f| f.file_stem()).and_then(|n| n.to_str()).unwrap_or("usual").to_owned();
        let device = file.map(|file| read_device(file)).transpose()?;
        let fail = |e: String| format!("{name}: {e}");
        let mut running = Running::start(&options, &name, device.as_ref()).map_err(fail)?;
        write(&name, &running.answers(device.as_ref()).map_err(fail)?, device.is_some())?;
        let Some(device) = device else { continue };
        let (found, heard) = running.changed(&device).map_err(|e| format!("{name}, after a change: {e}"))?;
        println!("{name}: {} things heard after a change\n  {}", heard.len(), heard.join("\n  "));
        write(&format!("{name}-changed"), &found, true)?;
    }
    if failures.is_empty() {
        return Ok(());
    }
    Err(format!("more than one answer, or something is left: {}", failures.join(", ")))
}

fn read_device(file: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
}

/// What changes in an open app: a part of each field that can. The app is asked again after it.
fn change() -> Value {
    json!({
        "battery": { "percent": 41, "plugged": "usb", "temperature": 31.5, "voltage_mv": 4207 },
        "place": { "latitude": 48.8584, "longitude": 2.2945, "accuracy": 5, "altitude": 35 },
        "region": { "locale": "fr-FR", "time_zone": "Europe/Paris", "is_24_hour": true, "font_scale": 1.15 },
        "network": { "kind": "mobile", "addresses": ["10.64.3.7/30"], "gateway": "10.64.3.6", "dns": ["10.64.3.1"] },
        "sim": { "state": "ready", "operator": "20801", "operator_name": "Orange F", "country": "fr", "imsi": "208011234567890" },
        "identity": { "name": "Rose" },
        "screen": { "brightness": 99 },
    })
}

/// Puts a change into a phone: objects field by field, lists as a whole, and null takes a field away.
fn merge(phone: &mut Value, change: &Value) {
    let Value::Object(change) = change else { return *phone = change.clone() };
    if !phone.is_object() {
        *phone = json!({});
    }
    for (name, value) in change {
        if value.is_null() {
            phone.as_object_mut().map(|own| own.remove(name));
        } else {
            merge(&mut phone[name], value);
        }
    }
}

/// The app on one phone.
struct Running {
    driver: Driver,
    app: Value,
    /// The folder that the phone has too.
    shared: PathBuf,
}

impl Running {
    fn start(options: &Options, name: &str, device: Option<&Value>) -> Result<Self, String> {
        let (data, shared) = (options.out.join("data"), options.out.join("shared").join(name));
        std::fs::create_dir_all(&shared).map_err(|e| format!("{}: {e}", shared.display()))?;
        let mut driver = Driver::start(&options.program, None, &options.image, &data)?;
        let mut start = json!({
            "apk": options.apks.join(apk_name(device)), "profile": format!("facts-{name}"), "activity": ACTIVITY, "shared_folder": shared,
        });
        if let Some(device) = device {
            start["device"] = device.clone();
            // The phone has its network, and each connection ends at once.
            start["proxy"] = json!(NOWHERE);
        } else {
            start["offline"] = json!(true);
        }
        let app = driver.ask("start", &start).map_err(|e| e.to_string())?["id"].clone();
        Ok(Self { driver, app, shared })
    }

    fn act(&mut self, action: &str, arguments: &Value) -> Result<Value, String> {
        let act = json!({ "app": self.app, "action": action, "arguments": arguments });
        self.driver.ask("act", &act).map_err(|e| e.to_string())
    }

    fn shell(&mut self, command: &str) -> Result<String, String> {
        Ok(self.act("shell", &json!({ "command": command }))?["output"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    /// Waits for the answers of the app and adds all others. `device` is what the phone has to be.
    fn answers(&mut self, device: Option<&Value>) -> Result<Found, String> {
        let end = Instant::now() + PATIENCE;
        let mut log = String::new();
        while !log.contains(": done") && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(500));
            log = self.shell("logcat -d -s Facts")?;
        }
        self.shell(&format!("cp {RESULT} {SHARED}/"))?;
        for line in log.lines().filter(|line| line.contains(" failed: ")) {
            println!("{line}");
        }
        let file = self.shared.join("facts.jsonl");
        let lines = std::fs::read_to_string(&file)
            .map_err(|e| format!("the app gave no answers: {}: {e}\n{log}", file.display()))?;
        let (answers, mut texts) = parse(&lines)?;
        let mut facts = Facts::default();
        facts.add(answers);
        // A program from before this action says that it does not know it.
        let shown = self.act("get_device", &json!({})).unwrap_or(Value::Null);
        let mut shell = |command: &str| self.shell(command);
        let from_shell = outside::ask(&mut shell, texts.get("getprop").map_or("", String::as_str))?;
        facts.add(from_shell.answers);
        texts.extend(from_shell.texts);
        if let Some(device) = device {
            facts.add(profile::expected(device, profile::WAY));
            facts.add(profile::of_lists(device, &mut shell)?);
            facts.add(lists::expected(device, profile::WAY));
            facts.add(lists::of_shell(device, profile::WAY, &mut shell)?);
        }
        facts.add(profile::expected(&shown["device"], profile::SHOWN));
        facts.add(lists::expected(&shown["device"], profile::SHOWN));
        lists::settle(&mut facts, device, profile::WAY);
        let left = left::search(&facts, &texts, &left::names_of_computer());
        let names = shown["not_supported"].as_array().into_iter().flatten().filter_map(Value::as_str);
        Ok(Found { facts, left, not_supported: names.map(str::to_owned).collect() })
    }

    /// Changes the phone under the open app. Gives the answers of after it, and what the listeners of the app have heard.
    fn changed(&mut self, device: &Value) -> Result<(Found, Vec<String>), String> {
        let mut after = device.clone();
        merge(&mut after, &change());
        self.shell("sleep 2; logcat -c")?;
        self.act("set_device", &json!({ "device": change() }))?;
        let log = self.shell("sleep 4; logcat -d -s Facts")?;
        let heard = log.lines().filter_map(|line| Some(line.split_once(": heard ")?.1.to_owned())).collect();
        self.shell(&format!("logcat -c; rm -f {RESULT}; am start -n com.example.facts/.Everything"))?;
        Ok((self.answers(Some(&after))?, heard))
    }
}

/// The answers and the texts that the app has written.
fn parse(lines: &str) -> Result<(Vec<Answer>, BTreeMap<String, String>), String> {
    let (mut answers, mut texts) = (Vec::new(), BTreeMap::new());
    for line in lines.lines() {
        let one: Value = serde_json::from_str(line).map_err(|e| format!("a line of the app: {e}"))?;
        let text = |name: &str| one[name].as_str().unwrap_or_default().to_owned();
        if one.get("fact").is_some() {
            answers.push(Answer::new(text("fact"), text("way"), text("answer")));
        } else {
            texts.insert(text("where"), text("text"));
        }
    }
    Ok((answers, texts))
}

/// A text for one field of a table.
fn cell(text: &str) -> String {
    const MOST: usize = 120;
    let short: String = text.chars().take(MOST).collect();
    let end = if short.len() < text.len() {
        format!("... ({} characters)", text.chars().count())
    } else {
        String::new()
    };
    (short + &end).replace('|', "\\|").replace('\n', " ")
}

fn summary(name: &str, found: &Found) -> String {
    let Found { facts, left, not_supported } = found;
    let (ways, red) = (facts.0.values().map(Vec::len).sum::<usize>(), facts.red().count());
    let mut out =
        format!("{name}: {} facts, {ways} ways to ask, {red} with more than one answer", facts.0.len());
    for (fact, ways) in facts.red() {
        out += &format!("\n  {fact}{}", if found.is_open(fact) { "  (not supported yet)" } else { "" });
        for answer in Facts::answers(ways) {
            let same: Vec<&str> =
                ways.iter().filter(|w| w.answer == answer).map(|w| w.way.as_str()).collect();
            out += &format!("\n    {}  <- {}", cell(answer), same.join(", "));
        }
    }
    if !not_supported.is_empty() {
        out += &format!("\n{name}: not supported yet: {}", not_supported.join(", "));
    }
    out += &format!("\n{name}: {} places where a name is left", left.len());
    for one in left {
        out += &format!("\n  {}: {}  {}", one.word, one.place, cell(&one.line));
    }
    out
}

fn report(name: &str, found: &Found) -> String {
    let Found { facts, left, .. } = found;
    let mut out = format!("# {name}\n\n| Fact | Way | Answer | |\n|---|---|---|---|\n");
    for (fact, ways) in &facts.0 {
        let is_red = Facts::answers(ways).len() > 1;
        for (n, way) in ways.iter().enumerate() {
            let mark = match (n, is_red, found.is_open(fact)) {
                (0, true, false) => "RED",
                (0, true, true) => "RED, not supported yet",
                _ => "",
            };
            let fact = if n == 0 { fact.as_str() } else { "" };
            out += &format!("| {fact} | {} | {} | {mark} |\n", cell(&way.way), cell(&way.answer));
        }
    }
    out += "\n# Names that are left\n\n| Name | Place | Line |\n|---|---|---|\n";
    for one in left {
        out += &format!("| {} | {} | {} |\n", one.word, cell(&one.place), cell(&one.line));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_with_two_answers_is_red() {
        let mut facts = Facts::default();
        facts.add([
            Answer::new("model", "Build", "Rose 1"),
            Answer::new("model", "getprop", "Rose 1"),
            Answer::new("model", "getSerial", "! SecurityException"),
            Answer::new("cores", "Runtime", "8"),
            Answer::new("cores", "/proc/cpuinfo", "32"),
        ]);
        assert_eq!(facts.red().map(|(fact, _)| fact.as_str()).collect::<Vec<_>>(), ["cores"]);
        let found = Found { facts, left: Vec::new(), not_supported: vec!["device.cores".into()] };
        let text = summary("rose", &found);
        assert!(text.contains("2 facts, 5 ways to ask, 1 with more than one answer"), "{text}");
        assert!(text.contains("32  <- /proc/cpuinfo") && text.contains("8  <- Runtime"), "{text}");
        let table = report("rose", &found);
        assert!(
            table.contains("| cores | Runtime | 8 | RED, not supported yet |\n|  | /proc/cpuinfo | 32 |  |"),
            "{table}"
        );
    }

    #[test]
    fn a_phone_gets_the_app_for_its_processor() {
        let phone = |types: Value| json!({ "processor": { "abis": types } });
        assert_eq!(apk_name(Some(&phone(json!(["arm64-v8a", "armeabi-v7a"])))), "facts.apk");
        assert_eq!(apk_name(None), apk_name(Some(&phone(json!(["x86_64", "arm64-v8a"])))));
    }

    #[test]
    fn a_change_goes_into_the_phone_field_by_field() {
        let mut phone = json!({ "battery": { "percent": 76, "health": "good" }, "network": { "dns": ["1.1.1.1", "9.9.9.9"] }, "sim": {} });
        merge(
            &mut phone,
            &json!({ "battery": { "percent": 5, "health": null }, "network": { "dns": ["8.8.8.8"] }, "place": { "latitude": 1 } }),
        );
        let wanted = json!({ "battery": { "percent": 5 }, "network": { "dns": ["8.8.8.8"] }, "sim": {}, "place": { "latitude": 1 } });
        assert_eq!(phone, wanted);
    }

    #[test]
    fn lines_of_the_app_are_answers_or_texts() {
        let lines = "{\"fact\":\"a\",\"way\":\"b\",\"answer\":\"c\"}\n{\"where\":\"d\",\"text\":\"e\"}\n";
        let (answers, texts) = parse(lines).unwrap();
        assert_eq!((answers, texts["d"].as_str()), (vec![Answer::new("a", "b", "c")], "e"));
        assert!(parse("roses").is_err());
    }
}
