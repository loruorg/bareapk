//! Does the steps of a script with one app.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};

use super::driver::{Driver, Refused};
use super::screen::{Screen, Wanted};
use super::script::{Script, Step, What};
use super::server::Server;

/// How long a step waits for what it wants to see. A computer with much other work needs that long.
const PATIENCE: Duration = Duration::from_secs(30);
/// The same while somebody writes a script, whose faults should not take long.
const HASTE: Duration = Duration::from_secs(5);
/// How long an app has to show its first picture. Only a computer with much other work needs so long.
const START: Duration = Duration::from_secs(60);
/// How long an app has to end by itself.
const END: Duration = Duration::from_secs(60);
/// How often a check looks again.
const PAUSE: Duration = Duration::from_millis(50);
/// Milliseconds that a step waits for an app to rest. The second one is for an app whose script says `restless`, after some
/// steps without a rest: its buttons would be gone when the tap comes.
const REST: [u64; 2] = [2500, 200];
const RESTLESS: u32 = 3;
/// An app that draws as many pictures in the first of these times moves.
const MOVES: u64 = 12;
/// Characters of an answer in the story of a run.
const MOST_ANSWER: usize = 4000;
/// Swipes until a list must have ended.
const MOST_SWIPES: usize = 40;
/// Milliseconds of a swipe.
const FAST: u64 = 200;
const SLOW: u64 = 900;
/// The profile of the app in which a script runs.
const PROFILE: &str = "script";

/// Folders of one run.
pub struct Places {
    pub apk: PathBuf,
    pub shared: PathBuf,
    /// What the program keeps, with the data of the app.
    pub data: PathBuf,
    /// Where pictures go, with the name of the app as their first part.
    pub out: PathBuf,
    pub name: String,
    /// Options for each start of the app, beside those of the script.
    pub start: Value,
    /// An APK with a tool that controls the device.
    pub tool: Option<PathBuf>,
}

pub struct Player<'a> {
    driver: &'a mut Driver,
    places: &'a Places,
    /// None for an app without a network.
    server: Option<&'a Server>,
    /// Number of the running app.
    app: Option<String>,
    /// Its package.
    package: String,
    has_started: bool,
    /// The session of a tool goes on without the app.
    has_left: bool,
    /// What the last start of the session has said.
    running: Value,
    /// The last request that only reads, and its answer.
    last: (Value, Value),
    /// Events from here on belong to the last request.
    from: usize,
    /// Events until the last start of the app.
    started: usize,
    patience: Duration,
    /// What the script says about the app.
    is_restless: bool,
    /// Steps without a rest of the app until now.
    restless: u32,
    /// The views of the step before, as `story` has them.
    views: String,
    /// Each request with its answer.
    pub story: String,
}

type Outcome = Result<Value, String>;

fn text(refused: &Refused) -> String {
    refused.to_string()
}

/// The part of the bounds of a node that a swipe uses.
fn bounds(node: &Value) -> [f64; 4] {
    ["left", "top", "right", "bottom"].map(|edge| node["bounds"][edge].as_f64().unwrap_or(0.0))
}

fn area(node: &Value) -> f64 {
    let [left, top, right, bottom] = bounds(node);
    (right - left).max(0.0) * (bottom - top).max(0.0)
}

/// One line for each view, for the person who writes a script.
fn describe(node: &Value, depth: usize, out: &mut String) {
    let text = |name: &str| node[name].as_str().map(|v| (name.to_owned(), v.to_owned()));
    let class = node["class"].as_str().unwrap_or_default().rsplit('.').next().unwrap_or_default().to_owned();
    *out += &format!("{:1$}{class}", "", depth * 2);
    for (name, value) in ["id", "text", "description", "hint"].into_iter().filter_map(text) {
        let short = value.rsplit_once(":id/").map_or(value.as_str(), |(_, id)| id);
        *out += &format!(" {name}={short:?}");
    }
    let flags = ["clickable", "checkable", "checked", "selected", "focused", "scrollable", "editable"];
    flags.into_iter().filter(|flag| node[flag] == true).for_each(|flag| *out += &format!(" {flag}"));
    if node["enabled"] == false {
        *out += " disabled";
    }
    *out += &format!(" {:?}\n", bounds(node).map(|edge| edge as i64));
    node["children"].as_array().into_iter().flatten().for_each(|child| describe(child, depth + 1, out));
}

/// If a view in a list ends at the edge of the list, where a part of it can be hidden.
fn is_cut(node: &Value, list: &Value) -> bool {
    let ([left, top, right, bottom], [_, list_top, _, list_bottom]) = (bounds(node), bounds(list));
    let [list_left, _, list_right, _] = bounds(list);
    let is_inside = left >= list_left && right <= list_right && top >= list_top && bottom <= list_bottom;
    let is_smaller = bottom - top < (list_bottom - list_top) / 2.0;
    is_inside && is_smaller && (bottom >= list_bottom || top <= list_top)
}

/// The largest view that scrolls, in the top window that has one.
fn scrollable(windows: &Value) -> Option<Value> {
    fn search(node: &Value, best: &mut Option<Value>) {
        if node["scrollable"] == true && best.as_ref().is_none_or(|b| area(b) < area(node)) {
            let mut own = node.clone();
            own["children"] = Value::Null;
            *best = Some(own);
        }
        node["children"].as_array().into_iter().flatten().for_each(|child| search(child, best));
    }
    windows.as_array()?.iter().rev().find_map(|window| {
        let mut best = None;
        search(window, &mut best);
        best
    })
}

impl<'a> Player<'a> {
    pub fn new(driver: &'a mut Driver, places: &'a Places, server: Option<&'a Server>) -> Self {
        Self {
            driver,
            places,
            server,
            app: None,
            package: String::new(),
            has_started: false,
            has_left: false,
            running: Value::Null,
            last: Default::default(),
            from: 0,
            started: 0,
            patience: PATIENCE,
            is_restless: false,
            restless: 0,
            views: String::new(),
            story: String::new(),
        }
    }

    /// Does all steps. An error names the line that failed, or with `go_on` each line that failed. Then the story also has
    /// the views after each step.
    pub fn play(&mut self, script: &Script, go_on: bool) -> Result<(), String> {
        /// One fault can lead to many others.
        const MOST_FAULTS: usize = 12;
        let mut faults = Vec::new();
        let mut has_ended = false;
        self.patience = if go_on { HASTE } else { PATIENCE };
        self.is_restless = script.is_restless;
        for step in &script.steps {
            has_ended &= !matches!(&step.what, What::Do { name, .. } if name == "start");
            if has_ended {
                continue;
            }
            let done = self.step(step);
            if go_on && matches!(step.what, What::Do { .. }) {
                self.tell_views();
            }
            let Err(why) = done else { continue };
            has_ended = why.ends_with("(ended)") || why.ends_with("(not_found)");
            self.story += &format!("    FAILED: {why}\n");
            faults.push(format!("line {}: {}: {why}", step.line, step.text));
            if !go_on || faults.len() == MOST_FAULTS {
                break;
            }
            let _ = self.picture(&format!("failed-{}", step.line));
        }
        if faults.is_empty() { Ok(()) } else { Err(faults.join("\n    ")) }
    }

    /// Writes the views into the story, if they are not those of the step before.
    fn tell_views(&mut self) {
        self.settle();
        let Ok(views) = self.views() else { return };
        let mut lines = String::new();
        views.as_array().into_iter().flatten().for_each(|window| describe(window, 2, &mut lines));
        if lines != self.views {
            self.story += &lines;
            self.views = lines;
        }
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match &step.what {
            What::Do { name, arguments } => {
                // An app that still moves takes a tap at the wrong place.
                if self.app.is_some()
                    && !matches!(name.as_str(), "stop" | "start" | "ended" | "logs" | "stats")
                {
                    self.settle();
                }
                self.from = self.driver.event_count();
                let filled = super::fill(&arguments.to_string());
                let arguments: Value = serde_json::from_str(&filled).map_err(|e| e.to_string())?;
                let answer = self.request(name, &arguments);
                let shown = answer.as_ref().map_or_else(Clone::clone, Value::to_string);
                let shown: String = shown.chars().take(MOST_ANSWER).collect();
                self.story += &format!("{}\n    {shown}\n", step.text);
                let answer = answer?;
                self.last = (json!({ "name": name, "arguments": arguments }), answer);
                Ok(())
            }
            What::Answer { part, present } => self.check_answer(&super::fill(part), *present),
            What::Event { part } => {
                let part = super::fill(part);
                let found = self.driver.event(self.from, self.patience, |e| e.to_string().contains(&part));
                let (at, _) = found.ok_or("it did not happen")?;
                self.from = at + 1;
                Ok(())
            }
        }
    }

    /// Looks at the answer, and asks again while an app can still change it.
    fn check_answer(&mut self, part: &str, present: bool) -> Result<(), String> {
        const READS: [&str; 9] = [
            "find",
            "view_tree",
            "info",
            "logs",
            "notifications",
            "get_clipboard",
            "requests",
            "read_file",
            "shell",
        ];
        let end = Instant::now() + self.patience;
        loop {
            if self.last.1.to_string().contains(part) == present {
                return Ok(());
            }
            let name = self.last.0["name"].as_str().unwrap_or_default().to_owned();
            if Instant::now() >= end || !READS.contains(&name.as_str()) {
                let answer: String = self.last.1.to_string().chars().take(600).collect();
                return Err(format!("the answer is {answer}"));
            }
            std::thread::sleep(PAUSE);
            let arguments = self.last.0["arguments"].clone();
            // A file can be missing until the app has written it.
            if let Ok(answer) = self.request(&name, &arguments) {
                self.last.1 = answer;
            }
        }
    }

    /// Waits until the app rests. Some apps never do, and then a tap goes to a moving view as it does for a person. An app
    /// that rested before and now draws next to nothing stands still because the computer is busy, and gets more time.
    fn settle(&mut self) {
        let limit = REST[usize::from(self.is_restless && self.restless >= RESTLESS)];
        let end = Instant::now() + if self.restless == 0 { self.patience } else { Duration::ZERO };
        let rests = loop {
            let before = self.frames();
            if self.act("wait_for_idle", &json!({ "quiet_ms": 80, "timeout_ms": limit })).is_ok() {
                break true;
            }
            if self.frames() >= before + MOVES || Instant::now() >= end {
                break false;
            }
        };
        self.restless = if rests { 0 } else { self.restless + 1 };
    }

    /// How many pictures the app has drawn.
    fn frames(&mut self) -> u64 {
        self.act("stats", &json!({})).ok().and_then(|stats| stats["frames"].as_u64()).unwrap_or(0)
    }

    fn act(&mut self, action: &str, arguments: &Value) -> Result<Value, Refused> {
        let app = self.app.clone().unwrap_or_default();
        self.driver.ask("act", &json!({ "app": app, "action": action, "arguments": arguments }))
    }

    fn do_action(&mut self, action: &str, arguments: &Value) -> Outcome {
        let mut arguments = arguments.clone();
        if matches!(action, "wait_for" | "wait_for_idle" | "tap" | "long_press")
            && arguments.get("timeout_ms").is_none()
        {
            arguments["timeout_ms"] = json!(self.patience.as_millis() as u64);
        }
        self.act(action, &arguments).map_err(|e| text(&e))
    }

    fn request(&mut self, name: &str, arguments: &Value) -> Outcome {
        match name {
            "start" => return self.start(arguments),
            "requests" => return Ok(json!(self.server.map(Server::requests))),
            "folder" => return self.folder(arguments),
            "read_file" => {
                let file = self.places.shared.join(arguments["name"].as_str().unwrap_or_default());
                // The app may still write it.
                let end = Instant::now() + self.patience;
                while !file.exists() && Instant::now() < end {
                    std::thread::sleep(PAUSE);
                }
                let content = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
                return Ok(json!(String::from_utf8_lossy(&content)));
            }
            "wait" => {
                let millis = arguments["ms"].as_u64().ok_or("it needs `{\"ms\":NUMBER}`")?;
                std::thread::sleep(Duration::from_millis(millis));
                return Ok(Value::Null);
            }
            _ => {}
        }
        if self.app.is_none() {
            self.start(&json!({}))?;
        }
        match name {
            "ended" if self.places.tool.is_some() => self.ended_beside(),
            "ended" => {
                let found = self.driver.event(self.started, END, |e| e["event"] == "ended");
                self.app = None;
                found.map(|(_, event)| event).ok_or_else(|| "the app still runs".into())
            }
            "stop" if self.places.tool.is_some() && self.app.is_some() => self.leave(),
            "stop" => {
                let app = self.app.take();
                self.driver.ask("stop", &json!({ "app": app })).map_err(|e| text(&e))
            }
            "gone" => self.gone(arguments),
            "fetch" => self.fetch(arguments),
            "picture" => {
                let label = arguments["name"].as_str().unwrap_or("picture").to_owned();
                self.picture(&label)
            }
            "colors" => self.colors(arguments),
            "pixel" => self.pixel(arguments),
            "rate" => self.rate(arguments),
            "clear" => self.clear(arguments),
            "tap_in" => self.tap_in(arguments),
            "scroll_to" => self.scroll_to(arguments),
            "swipe_left" | "swipe_right" | "swipe_up" | "swipe_down" => {
                let node = self.do_action("wait_for", arguments)?;
                self.swipe(&node, name.trim_start_matches("swipe_"), FAST)
            }
            _ => self.do_action(name, arguments),
        }
    }

    /// Makes a folder in the data of the app, which does not run.
    fn folder(&mut self, arguments: &Value) -> Outcome {
        if self.app.is_some() {
            return Err("`folder` comes before a start of the app, or after `stop`".into());
        }
        let data = self.places.data.join("profiles").join(&self.places.name).join(PROFILE).join("data");
        let folder = data.join(arguments["name"].as_str().unwrap_or_default());
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        Ok(Value::Null)
    }

    /// Starts the app, or starts it again with the data that it has saved.
    fn start(&mut self, options: &Value) -> Outcome {
        let is_same = options.as_object().is_none_or(Map::is_empty);
        if self.places.tool.is_some() && self.app.is_some() && is_same {
            return self.open_beside();
        }
        if let Some(app) = self.app.take()
            && let Err(e) = self.driver.ask("stop", &json!({ "app": app }))
            // Some apps end by themselves.
            && !matches!(e.kind.as_str(), "not_found" | "ended")
        {
            return Err(text(&e));
        }
        let mut all = json!({
            "apk": self.places.apk,
            "profile": PROFILE,
            "locale": "en-US",
            "time_zone": "UTC",
            "shared_folder": self.places.shared,
        });
        match self.server {
            Some(server) => all["proxy"] = json!(format!("http://{}", server.address)),
            None => all["offline"] = json!(true),
        }
        for (name, value) in [&self.places.start, options].into_iter().filter_map(Value::as_object).flatten()
        {
            all[name] = value.clone();
        }
        // A phone can say both itself, and the scripts are in English all the same.
        for name in ["locale", "time_zone"] {
            if all["device"]["region"][name].is_string() {
                let own = all.as_object_mut().and_then(|all| all.remove(name));
                all["device"]["region"][name] = own.unwrap_or_default();
            }
        }
        let from = self.driver.event_count();
        self.started = from;
        self.restless = 0;
        let mut running = self.driver.ask("start", &all).map_err(|e| text(&e))?;
        self.app = running["id"].as_str().map(str::to_owned);
        self.has_left = false;
        // An app without a window shows no picture, so only its end is a failure here.
        let first = self.driver.event(from, START, |e| e["event"] == "first_frame" || e["event"] == "ended");
        match first {
            Some((_, event)) if event["event"] == "ended" => Err(format!("the app has ended: {event}")),
            Some((_, event)) => {
                running["first_picture_ms"] = event["after_ms"].clone();
                self.package = running["package"].as_str().unwrap_or_default().to_owned();
                if let Some(tool) = self.places.tool.clone() {
                    self.bring_tool(&tool)?;
                    self.running = running.clone();
                }
                Ok(running)
            }
            None => Err(format!("no picture came after {} s", START.as_secs())),
        }
    }

    /// A tool comes, ends the app and opens it again. From then on the app runs beside the process that has the services.
    fn bring_tool(&mut self, tool: &Path) -> Result<(), String> {
        const NAME: &str = "tool-for-the-test.apk";
        // An app that ends in its first moment loses what it was about to save, also on a phone.
        self.settle();
        // Questions that an app asks only once come again after the first start. The rights go with the data, as on a phone, and a tool
        // gives them again.
        let package = &self.package;
        let stop = if std::mem::replace(&mut self.has_started, true) {
            format!("am force-stop {package}")
        } else {
            format!(
                "rights=$(dumpsys package {package} | sed -n 's/^ *\\([A-Za-z0-9_.]*\\): granted=true.*/\\1/p') && \
                 pm clear {package} && for right in $rights; do pm grant {package} $right 2>/dev/null; done; true"
            )
        };
        let copy = self.places.shared.join(NAME);
        std::fs::copy(tool, &copy).map_err(|e| format!("{}: {e}", tool.display()))?;
        let file = format!("/storage/emulated/0/Computer/{NAME}");
        let open = self.opens();
        self.shell(&format!(
            "pm install -t {file} && rm {file} && am instrument -e quiet yes com.bareapk.tests/.Stays && {stop} && {open}",
        ))
    }

    /// The command that opens the app. One without an icon is on the home screen, which comes by itself.
    fn opens(&self) -> String {
        let page = "cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.LAUNCHER";
        format!(
            "page=$({page} {} | tail -n 1) && case $page in */*) am start -W -n $page;; esac",
            self.package
        )
    }

    fn shell(&mut self, command: &str) -> Result<(), String> {
        let done = self.do_action("shell", &json!({ "command": command }))?;
        if done["code"] == 0 { Ok(()) } else { Err(format!("`{command}` fails: {done}")) }
    }

    /// The person goes to the home screen, where the app saves what it has, and the tool stops the app.
    fn leave(&mut self) -> Outcome {
        if !std::mem::replace(&mut self.has_left, true) {
            self.shell("input keyevent HOME")?;
            self.settle();
            self.shell(&format!("am force-stop {}", self.package))?;
        }
        Ok(Value::Null)
    }

    /// Opens the app again in the session of the tool.
    fn open_beside(&mut self) -> Outcome {
        self.leave()?;
        self.has_left = false;
        self.started = self.driver.event_count();
        self.restless = 0;
        let open = self.opens();
        self.shell(&open)?;
        Ok(self.running.clone())
    }

    /// Waits until no activity of the app is in front any more. As on a phone its process can stay, so the tool ends it.
    fn ended_beside(&mut self) -> Outcome {
        let end = Instant::now() + END;
        let command = json!({ "command": "dumpsys activity activities | grep topResumedActivity" });
        loop {
            match self.act("shell", &command) {
                Ok(front) if !front["output"].as_str().unwrap_or_default().contains(&self.package) => break,
                Ok(_) if Instant::now() < end => std::thread::sleep(PAUSE),
                Ok(_) => return Err("the app is still in front".into()),
                // The app has erased the device, and the session ended with it.
                Err(e) if matches!(e.kind.as_str(), "not_found" | "ended") => {
                    self.app = None;
                    return Ok(Value::Null);
                }
                Err(e) => return Err(text(&e)),
            }
        }
        self.leave()
    }

    fn gone(&mut self, arguments: &Value) -> Outcome {
        let end = Instant::now() + self.patience;
        loop {
            let found = self.do_action("find", arguments)?;
            if found.as_array().is_some_and(Vec::is_empty) {
                return Ok(Value::Null);
            }
            if Instant::now() >= end {
                return Err(format!("it is still there: {found}"));
            }
            std::thread::sleep(PAUSE);
        }
    }

    /// Loads the web address of the app's server that a view shows. `path` is added to it.
    fn fetch(&mut self, arguments: &Value) -> Outcome {
        let node = self.do_action("wait_for", &json!({ "selector": arguments["selector"] }))?;
        let text = node["text"].as_str().unwrap_or_default();
        let rest = text.split_once("http://").map(|(_, rest)| rest).unwrap_or_default();
        let url = rest.split_whitespace().next().unwrap_or_default().trim_end_matches('/');
        let (host, path) = url.split_once('/').unwrap_or((url, ""));
        if host.is_empty() {
            return Err(format!("the view shows no address: {text}"));
        }
        let more = arguments["path"].as_str().unwrap_or_default();
        let fail = |e: std::io::Error| format!("http://{url}{more}: {e}");
        let host = if host.contains(':') { host.to_owned() } else { format!("{host}:80") };
        let port = host.rsplit(':').next().and_then(|port| port.parse::<u16>().ok()).unwrap_or(80);
        let info = self.do_action("info", &json!({}))?;
        let open = info["open_ports"].as_array().into_iter().flatten().find(|open| open["app"] == port);
        let own = open.and_then(|open| open["computer"].as_u64()).and_then(|port| u16::try_from(port).ok());
        let own =
            own.ok_or_else(|| format!("the app has no server on port {port}: {}", info["open_ports"]))?;
        let mut server = TcpStream::connect(("127.0.0.1", own)).map_err(fail)?;
        server.set_read_timeout(Some(PATIENCE)).map_err(fail)?;
        let request = format!("GET /{path}{more} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        server.write_all(request.as_bytes()).map_err(fail)?;
        let mut answer = Vec::new();
        server.read_to_end(&mut answer).map_err(fail)?;
        Ok(json!(String::from_utf8_lossy(&answer)))
    }

    pub fn picture(&mut self, label: &str) -> Outcome {
        let answer = self.do_action("screenshot", &json!({}))?;
        let png = STANDARD.decode(answer["png"].as_str().unwrap_or_default()).map_err(|e| e.to_string())?;
        let file = self.places.out.join(format!("{}-{label}.png", self.places.name));
        std::fs::write(&file, png).map_err(|e| format!("{}: {e}", file.display()))?;
        let views = self.views()?;
        let mut lines = String::new();
        views.as_array().into_iter().flatten().for_each(|window| describe(window, 0, &mut lines));
        let file = file.with_extension("views.txt");
        std::fs::write(&file, lines).map_err(|e| format!("{}: {e}", file.display()))?;
        Ok(Value::Null)
    }

    /// Looks at the screen until it is as the script wants it. `ms` changes the patience.
    fn look(&mut self, arguments: &Value, test: impl Fn(&Screen) -> Outcome) -> Outcome {
        let patience = arguments["ms"].as_u64().map_or(self.patience, Duration::from_millis);
        let end = Instant::now() + patience;
        loop {
            let answer = self.do_action("screenshot", &json!({}))?;
            let png =
                STANDARD.decode(answer["png"].as_str().unwrap_or_default()).map_err(|e| e.to_string())?;
            let found = test(&Screen::read(&png)?);
            if found.is_ok() || Instant::now() >= end {
                return found;
            }
            std::thread::sleep(PAUSE);
        }
    }

    /// Waits until the screen has as many colors as an app that draws.
    fn colors(&mut self, arguments: &Value) -> Outcome {
        let least = arguments["least"].as_u64().ok_or("it needs `{\"least\":NUMBER}`")?;
        self.look(arguments, |screen| {
            let count = screen.colors();
            if count < least { Err(format!("the screen has {count} colors")) } else { Ok(json!(count)) }
        })
    }

    /// Waits until a pixel has a color.
    fn pixel(&mut self, arguments: &Value) -> Outcome {
        let wanted = Wanted::read(arguments["at"].as_str().unwrap_or_default())?;
        self.look(arguments, |screen| screen.has(&wanted).map(|()| Value::Null))
    }

    /// Counts the pictures of a time, and what they cost: pictures in a second, and milliseconds of the processor for each
    /// second.
    fn rate(&mut self, arguments: &Value) -> Outcome {
        let millis = arguments["ms"].as_u64().unwrap_or(2000).max(1);
        let least = arguments["least"].as_f64().unwrap_or(1.0);
        let before = self.do_action("stats", &json!({}))?;
        std::thread::sleep(Duration::from_millis(millis));
        let after = self.do_action("stats", &json!({}))?;
        let gain = |name: &str| after[name].as_f64().unwrap_or(0.0) - before[name].as_f64().unwrap_or(0.0);
        let seconds = (gain("uptime_ms") / 1000.0).max(0.001);
        let one = |v: f64| (v / seconds * 10.0).round() / 10.0;
        let result = json!({
            "pictures": one(gain("frames")),
            "cpu_ms": one(gain("cpu_ms")),
            "private_mb": after["memory_bytes"].as_u64().unwrap_or(0) >> 20,
        });
        if one(gain("frames")) < least { Err(format!("too few pictures: {result}")) } else { Ok(result) }
    }

    fn views(&mut self) -> Outcome {
        self.do_action("view_tree", &json!({}))
    }

    /// Taps a point of a view that draws its parts itself, such as the board of a game. `x` and `y` go from 0 to 1.
    fn tap_in(&mut self, arguments: &Value) -> Outcome {
        let node = self.do_action("wait_for", &json!({ "selector": arguments["selector"] }))?;
        let [left, top, right, bottom] = bounds(&node);
        let part = |name: &str| arguments[name].as_f64().ok_or(format!("it needs `{name}` from 0 to 1"));
        let (x, y) = (left + (right - left) * part("x")?, top + (bottom - top) * part("y")?);
        self.do_action("tap_at", &json!({ "x": x, "y": y }))
    }

    /// Taps a text field and deletes what is in it.
    fn clear(&mut self, arguments: &Value) -> Outcome {
        const ROUNDS: usize = 3;
        for round in 0..=ROUNDS {
            let node = self.do_action("wait_for", arguments)?;
            // An empty field shows its hint. At first nobody can tell, because a field can have the same text as its hint.
            let is_hint = round > 0 && node["hint"] == node["text"];
            let text = node["text"].as_str().filter(|_| !is_hint).unwrap_or_default();
            if round == 0 {
                self.do_action("tap", arguments)?;
                // Some fields get the focus only with the next frame, and before that no key.
                self.settle();
            } else if text.is_empty() {
                return Ok(Value::Null);
            } else if round == ROUNDS {
                break;
            }
            // The end of the text, wherever the tap has put the cursor.
            self.do_action("press_key", &json!({ "key": "123" }))?;
            for _ in text.chars() {
                self.do_action("press_key", &json!({ "key": "delete" }))?;
            }
            self.settle();
        }
        Err("the text does not go away".into())
    }

    fn swipe(&mut self, node: &Value, direction: &str, millis: u64) -> Outcome {
        let [left, top, right, bottom] = bounds(node);
        let (x, y) = ((left + right) / 2.0, (top + bottom) / 2.0);
        let (near, far) = (0.2, 0.8);
        let across = |part: f64| left + (right - left) * part;
        let down = |part: f64| top + (bottom - top) * part;
        let (from, to) = match direction {
            "left" => ([across(far), y], [across(near), y]),
            "right" => ([across(near), y], [across(far), y]),
            "up" => ([x, down(far)], [x, down(near)]),
            _ => ([x, down(near)], [x, down(far)]),
        };
        self.do_action("swipe", &json!({ "from": from, "to": to, "duration_ms": millis }))
    }

    /// Moves a list a little, so that a view at its edge is there as a whole.
    fn uncover(&mut self, node: &Value, list: &Value, arguments: &Value) -> Outcome {
        let ([left, top, right, bottom], place) = (bounds(list), bounds(node));
        let (x, y, step) = ((left + right) / 2.0, (top + bottom) / 2.0, (bottom - top) * 0.15);
        let step = if place[3] >= bottom { -step } else { step };
        self.do_action("swipe", &json!({ "from": [x, y], "to": [x, y + step], "duration_ms": 400 }))?;
        self.settle();
        let found = self.do_action("find", arguments)?;
        Ok(found.as_array().and_then(|all| all.first()).unwrap_or(node).clone())
    }

    /// The view that fits, the largest list, and all windows. An app that builds its screen again has neither view nor list
    /// for a moment.
    fn view_or_list(&mut self, arguments: &Value) -> Result<(Option<Value>, Option<Value>, Value), String> {
        let end = Instant::now() + self.patience;
        loop {
            let found = self.do_action("find", arguments)?;
            let windows = self.views()?;
            let node = found.as_array().and_then(|all| all.first()).cloned();
            let list = scrollable(&windows);
            if node.is_some() || list.is_some() || Instant::now() >= end {
                return Ok((node, list, windows));
            }
            std::thread::sleep(PAUSE);
        }
    }

    /// Scrolls the largest list to its end, then to its start, until the view is there.
    fn scroll_to(&mut self, arguments: &Value) -> Outcome {
        // A fast swipe can go past the view, a slow one cannot.
        for (direction, millis) in [("up", FAST), ("down", FAST), ("up", SLOW), ("down", SLOW)] {
            let mut before = Value::Null;
            for _ in 0..MOST_SWIPES {
                let (node, list, windows) = self.view_or_list(arguments)?;
                if let Some(node) = node {
                    return match list.filter(|list| is_cut(&node, list)) {
                        Some(list) => self.uncover(&node, &list, arguments),
                        None => Ok(node),
                    };
                }
                if windows == before {
                    break;
                }
                let list = list.ok_or("it is not there, and nothing scrolls")?;
                self.swipe(&list, direction, millis)?;
                self.settle();
                before = windows;
            }
        }
        Err("it is in no part of the list".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_largest_list_of_the_top_window() {
        let node = |id: &str, scrolls: bool, right: i32, children: Value| {
            json!({ "id": id, "scrollable": scrolls, "children": children,
                "bounds": { "left": 0, "top": 0, "right": right, "bottom": 10 } })
        };
        let below = node("below", true, 100, json!([]));
        let top =
            node("root", false, 100, json!([node("a", true, 10, json!([])), node("b", true, 20, json!([]))]));
        assert_eq!(scrollable(&json!([below, top])).unwrap()["id"], "b");
        let plain = node("plain", false, 100, json!([]));
        assert_eq!(scrollable(&json!([below, plain])).unwrap()["id"], "below");
        assert!(scrollable(&json!([plain])).is_none());
    }

    #[test]
    fn knows_what_a_list_can_hide() {
        let at = |top: i32, bottom: i32| json!({ "bounds": { "left": 0, "top": top, "right": 9, "bottom": bottom } });
        let list = at(100, 900);
        assert!(is_cut(&at(860, 900), &list) && is_cut(&at(100, 120), &list));
        assert!(
            !is_cut(&at(400, 440), &list) && !is_cut(&at(900, 940), &list) && !is_cut(&at(100, 900), &list)
        );
    }
}
