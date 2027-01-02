//! What pages and their workers hear about the phone, where the browser would tell them about the computer: its name, its
//! languages, its memory and its battery.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::page::{Core, Place};
use super::{Link, Target, cdp};
use crate::page::{Location, Network, Phone, Settings};

/// A function that takes the facts and gives back one for changes.
const SCRIPT: &str = include_str!("phone.js");
/// A function for the clock, which the first one calls.
const CLOCK: &str = include_str!("clock.js");

/// Orders for a page or a worker, before its first script.
pub(super) type Orders = Vec<(&'static str, Value)>;

/// The expression for the scripts of a page, whose value is the function for changes.
pub(super) fn script(phone: &Phone) -> String {
    // The comments before the function would end the argument.
    format!("{}({}, (\n{}\n))", SCRIPT.trim_end(), facts(phone), CLOCK.trim_end())
}

fn facts(phone: &Phone) -> Value {
    let graphics = phone.graphics.as_ref().map(|graphics| {
        json!({ "vendor": graphics.vendor, "renderer": graphics.renderer, "extensions": graphics.extensions,
            "limits": graphics.limits })
    });
    json!({ "platform": phone.platform, "memory": memory(phone.memory), "battery": battery(phone),
        "graphics": graphics, "clock": phone.clock_offset })
}

/// The kind of connection, the milliseconds to a server and the limit in megabits per second that pages see with it.
fn connection(phone: &Phone, is_offline: bool) -> (&'static str, u32, Option<u32>) {
    match phone.network {
        _ if is_offline => ("none", 0, None),
        Network::Wifi => ("wifi", 50, None),
        Network::Ethernet => ("ethernet", 50, None),
        Network::Mobile { generation: 0..=2 } => ("cellular2g", 300, Some(1)),
        Network::Mobile { generation: 3 } => ("cellular3g", 150, Some(42)),
        Network::Mobile { generation: 4 } => ("cellular4g", 50, Some(100)),
        Network::Mobile { .. } => ("cellular4g", 50, None),
    }
}

/// What a page hears of the network. It slows nothing down.
pub(super) fn network(phone: &Phone, is_offline: bool) -> Value {
    /// The browser counts a megabit so, and wants bytes.
    const MEGABIT: u32 = (1 << 20) / 8;
    let (kind, latency, limit) = connection(phone, is_offline);
    let speed = limit.map_or(json!(-1), |megabits| json!(megabits * MEGABIT));
    json!({ "offline": is_offline, "latency": latency, "downloadThroughput": speed, "uploadThroughput": speed,
        "connectionType": kind })
}

fn battery(phone: &Phone) -> Value {
    json!({ "level": f64::from(phone.battery_percent.min(100)) / 100.0, "charging": phone.is_charging })
}

/// Gigabytes for `navigator.deviceMemory`: the nearest power of two, and never more than 8 on a phone.
fn memory(bytes: u64) -> f64 {
    let megabytes = (bytes >> 20).max(1);
    let low = 1_u64 << megabytes.ilog2();
    let nearest = if megabytes - low <= low * 2 - megabytes { low } else { low * 2 };
    (nearest as f64 / 1024.0).clamp(1.0, 8.0)
}

/// What a worker needs. It does not hear the orders of its page. `key` leads to the function for changes.
pub(super) fn for_worker(settings: &Settings, version: &str, languages: Option<&str>, key: &str) -> Orders {
    let mut out = Vec::new();
    if let Some(agent) = &settings.user_agent {
        out.push(("Emulation.setUserAgentOverride", agent_override(agent, version, languages, settings)));
    }
    out.extend(processors(&settings.phone));
    let expression = format!(
        "Object.defineProperty(globalThis, {}, {{ value: {{ phone: {} }} }})",
        json!(key),
        script(&settings.phone)
    );
    out.push(("Runtime.evaluate", json!({ "expression": expression, "silent": true })));
    out
}

pub(super) fn processors(phone: &Phone) -> Option<(&'static str, Value)> {
    let count = json!({ "hardwareConcurrency": phone.processors? });
    Some(("Emulation.setHardwareConcurrencyOverride", count))
}

/// The name of the program for servers, with its parts for those that ask for them. `languages` is there when they are others
/// than those of the browser.
pub(super) fn agent_override(
    agent: &str,
    version: &str,
    languages: Option<&str>,
    settings: &Settings,
) -> Value {
    let usual = settings.usual_agent.as_deref().unwrap_or(agent);
    let named = |mark: &str| usual.split(mark).nth(1).and_then(|rest| rest.split([' ', ';', ')']).next());
    let mut out = json!({ "userAgent": agent, "platform": settings.phone.platform });
    if let Some(languages) = languages {
        out["acceptLanguage"] = languages.into();
    }
    // What a phone with another name of its own says about itself is not known.
    if !usual.contains("Android") {
        return out;
    }
    let full = named("Chrome/").unwrap_or(version).to_owned();
    let (major, mobile) = (full.split('.').next().unwrap_or_default(), usual.contains("Mobile"));
    // An app that hides the usual name hides the details too. What every request has anyway stays.
    out["userAgentMetadata"] = if agent.contains(usual) {
        let model = usual.split_once("Android ").and_then(|(_, rest)| rest.split_once("; "));
        let model = model.map_or("", |(_, rest)| rest.split([';', ')']).next().unwrap_or_default());
        let model = model.split(" Build/").next().unwrap_or_default();
        // Always three numbers, such as `14.0.0`.
        let release = named("Android ").unwrap_or_default();
        let numbers: Vec<&str> = release.split('.').chain(["0", "0"]).take(3).collect();
        json!({ "brands": brands(major, false), "fullVersionList": brands(&full, true), "fullVersion": full,
            "platform": "Android", "platformVersion": numbers.join("."), "architecture": "", "bitness": "",
            "model": model, "mobile": mobile, "wow64": false,
            "formFactors": [if mobile { "Mobile" } else { "Desktop" }] })
    } else {
        json!({ "brands": brands(major, false), "fullVersionList": [], "fullVersion": "", "platform": "Android",
            "platformVersion": "", "architecture": "", "bitness": "", "model": "", "mobile": mobile, "wow64": false,
            "formFactors": [] })
    };
    out
}

/// The names of the program. One of them has no meaning, so that servers learn to ignore names that they do not know. It changes
/// with each version, and the order changes too.
fn brands(version: &str, is_full: bool) -> Value {
    const MARKS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
    const VERSIONS: [&str; 3] = ["8", "99", "24"];
    const PLACES: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let seed: usize = version.split('.').next().and_then(|major| major.parse().ok()).unwrap_or_default();
    let name = format!("Not{}A{}Brand", MARKS[seed % MARKS.len()], MARKS[(seed + 1) % MARKS.len()]);
    let other = VERSIONS[seed % VERSIONS.len()];
    let other = if is_full { format!("{other}.0.0.0") } else { other.to_owned() };
    let all = [(name.as_str(), other.as_str()), ("Chromium", version), ("Android WebView", version)];
    let mut out = [Value::Null, Value::Null, Value::Null];
    for ((brand, version), place) in all.into_iter().zip(PLACES[seed % PLACES.len()]) {
        out[place] = json!({ "brand": brand, "version": version });
    }
    out.to_vec().into()
}

impl Core {
    /// The process of all pages has one language and one time zone. They belong to the page that has set them first, so the
    /// others say them again when that one goes.
    pub(super) fn apply_region(&self, place: &Place) {
        let languages = self.state.lock().settings.languages.clone();
        if let Some(first) = languages.split(',').next().filter(|first| !first.is_empty()) {
            place.send("Emulation.setLocaleOverride", json!({ "locale": first }));
        }
        if let Some(zone) = self.host.time_zone() {
            place.send("Emulation.setTimezoneOverride", json!({ "timezoneId": zone }));
        }
    }

    /// Tells open documents. New ones get it from the script for them.
    pub(super) fn tell_phone(&self, place: &Place, phone: &Phone) {
        let (key, worlds) = {
            let state = self.state.lock();
            (state.key.clone(), state.worlds.clone())
        };
        let change = json!({ "battery": battery(phone), "clock": phone.clock_offset });
        let script = format!("globalThis[{}]?.phone({change})", json!(key));
        for world in worlds {
            let run = json!({ "expression": script, "contextId": world, "silent": true });
            place.send("Runtime.evaluate", run);
        }
        place.link.tell_workers(&self.me, &script);
    }

    /// From here on the page may know where the phone is, and the browser tells it each change.
    pub(super) fn open_location(&self, at: Option<Location>) {
        let Some(place) = self.state.lock().place.clone() else { return };
        // The embedder has asked already, and the browser has no window to ask again.
        let granted = json!({ "permission": { "name": "geolocation" }, "setting": "granted" });
        place.link.connection.send(None, "Browser.setPermission", granted, None::<fn(cdp::Outcome)>);
        self.state.lock().knows_location = true;
        self.tell_location(&place, at);
    }

    pub(super) fn tell_location(&self, place: &Place, at: Option<Location>) {
        // Without numbers, the browser says that nobody knows the place.
        let params = at.map_or(json!({}), |at| {
            let all = [
                ("latitude", Some(at.latitude)),
                ("longitude", Some(at.longitude)),
                ("accuracy", Some(at.accuracy)),
                ("altitude", at.altitude),
                ("altitudeAccuracy", at.altitude_accuracy),
                ("heading", at.heading),
                ("speed", at.speed),
            ];
            let known = all.into_iter().filter_map(|(name, value)| Some((name.to_owned(), json!(value?))));
            Value::Object(known.collect())
        });
        place.send("Emulation.setGeolocationOverride", params);
    }

    fn orders_for_worker(&self, link: &Link) -> Orders {
        let (settings, key) = {
            let state = self.state.lock();
            (state.settings.clone(), state.key.clone())
        };
        let version = link.version.get().cloned().unwrap_or_default();
        for_worker(&settings, &version, link.other_languages(&settings.languages), &key)
    }
}

impl Link {
    /// The languages of a page if the browser did not start with them.
    pub(super) fn other_languages<'a>(&self, languages: &'a str) -> Option<&'a str> {
        (self.languages.as_deref() != Some(languages)).then_some(languages)
    }

    /// Whether an event is about a worker of a page, or of another worker. All of those end here.
    pub(super) fn worker_event(self: &Arc<Self>, parent: &str, method: &str, params: &RawValue) -> bool {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Told {
            session_id: String,
            target_info: Option<Target>,
        }
        if !matches!(method, "Target.attachedToTarget" | "Target.detachedFromTarget") {
            return self.workers.lock().contains_key(parent);
        }
        let Some(told) = cdp::read::<Told>(params) else { return true };
        if told.target_info.is_none() {
            self.workers.lock().remove(&told.session_id);
            return true;
        }
        let page = self.page(parent);
        let page = page.or_else(|| self.workers.lock().get(parent).and_then(Weak::upgrade));
        let orders = page.as_ref().map(|page| page.orders_for_worker(self)).unwrap_or_default();
        if let Some(page) = &page {
            self.workers.lock().insert(told.session_id.clone(), Arc::downgrade(page));
        }
        self.begin_worker(&told.session_id, orders);
        true
    }

    /// Lets a worker run as soon as it knows the phone.
    pub(super) fn begin_worker(self: &Arc<Self>, session: &str, orders: Orders) {
        let place = self.service(session);
        for (method, params) in orders {
            place.send(method, params);
        }
        place.send("Target.setAutoAttach", attach_workers());
        place.send("Runtime.runIfWaitingForDebugger", json!({}));
    }

    /// Runs a script in the workers of a page, and in those that belong to no page.
    fn tell_workers(self: &Arc<Self>, page: &Weak<Core>, script: &str) {
        let of_page = self
            .workers
            .lock()
            .iter()
            .filter(|(_, own)| own.ptr_eq(page))
            .map(|(s, _)| s.clone())
            .collect::<Vec<_>>();
        let of_nobody = self.services.lock().iter().cloned().collect::<Vec<_>>();
        for session in of_page.into_iter().chain(of_nobody) {
            self.service(&session).send("Runtime.evaluate", json!({ "expression": script, "silent": true }));
        }
    }

    /// What a service worker hears. It belongs to no page, and all pages of an app have most in common.
    pub(super) fn orders_for_service(&self) -> Orders {
        self.living().first().map(|page| page.orders_for_worker(self)).unwrap_or_default()
    }

    /// A page has gone, and the language and the time zone may have gone with it.
    pub(super) fn keep_region(self: &Arc<Self>) {
        /// The browser tells about the end of a page before its process has ended it.
        const LATE: Duration = Duration::from_millis(300);
        let again = |me: &Arc<Self>| {
            for page in me.living().into_iter().take(1) {
                page.when_there(|page, place| page.apply_region(place));
            }
        };
        again(self);
        let me = Arc::downgrade(self);
        if let Some(host) = self.host.upgrade() {
            host.later.run_at(Instant::now() + LATE, move || {
                if let Some(me) = me.upgrade() {
                    again(&me);
                }
            });
        }
    }
}

/// Workers wait until somebody has told them about the phone.
pub(super) fn attach_workers() -> Value {
    json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": [{ "type": "worker" }] })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Some Phone 8 Build/AB1C.123456.789; wv) AppleWebKit/537.36 \
        (KHTML, like Gecko) Version/4.0 Chrome/156.0.8078.159 Mobile Safari/537.36";

    fn names(brands: &Value) -> Vec<String> {
        let text = |b: &Value, name: &str| b[name].as_str().unwrap().to_owned();
        let all = brands.as_array().unwrap().iter();
        all.map(|b| format!("{} {}", text(b, "brand"), text(b, "version"))).collect()
    }

    #[test]
    fn the_names_change_with_the_version() {
        assert_eq!(names(&brands("156", false)), ["Not:A-Brand 8", "Chromium 156", "Android WebView 156"]);
        assert_eq!(names(&brands("128", false)), ["Chromium 128", "Not;A=Brand 24", "Android WebView 128"]);
        assert_eq!(
            names(&brands("124.0.6367.82", true)),
            ["Chromium 124.0.6367.82", "Android WebView 124.0.6367.82", "Not-A.Brand 99.0.0.0"]
        );
    }

    #[test]
    fn hints_say_what_the_agent_says() {
        let settings = Settings::default();
        let out = agent_override(AGENT, "1.2.3.4", Some("de-DE,en-US"), &settings);
        assert_eq!(
            (&out["acceptLanguage"], &out["platform"]),
            (&json!("de-DE,en-US"), &json!("Linux aarch64"))
        );
        let hints = &out["userAgentMetadata"];
        assert_eq!((&hints["model"], &hints["platformVersion"]), (&json!("Some Phone 8"), &json!("14.0.0")));
        assert_eq!((&hints["fullVersion"], &hints["mobile"]), (&json!("156.0.8078.159"), &json!(true)));
        assert_eq!((&hints["bitness"], &hints["formFactors"]), (&json!(""), &json!(["Mobile"])));
        let other =
            agent_override("Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0", "1.2.3.4", None, &settings);
        assert!(other.get("userAgentMetadata").is_none() && other.get("acceptLanguage").is_none());
    }

    #[test]
    fn memory_is_told_as_on_a_phone() {
        let of = |megabytes: u64| memory(megabytes << 20);
        assert_eq!(
            [of(0), of(900), of(1900), of(3700), of(5600), of(7572), of(64_000)],
            [1.0, 1.0, 2.0, 4.0, 4.0, 8.0, 8.0]
        );
    }
}
