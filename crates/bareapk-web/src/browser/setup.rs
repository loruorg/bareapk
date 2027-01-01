//! A page in the browser: its size, its settings and the scripts that every document gets.

use std::sync::Weak;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::calls;
use super::page::{Core, Place, WORLD};
use super::relay::DOOR;
use crate::page::{Cache, Settings, Size};

const AGENT: &str = include_str!("agent.js");
const OBJECTS: &str = include_str!("objects.js");
/// What pages see when the app did not turn their storage on.
const NO_STORAGE: &str = "for (const name of ['localStorage', 'sessionStorage'])\
    Object.defineProperty(window, name, { get: () => null, enumerable: true, configurable: true })";

/// A page loads an address for another program into a frame as a request to this one, followed by the address.
pub(super) const LINKS: &str = "https://links.bareapk.invalid/";

impl Core {
    pub(super) fn network_changed(&self) {
        self.when_there(|me, place| me.apply_settings(place));
    }

    pub(super) fn apply_size(&self, place: &Place) {
        // Until the browser has the order, no question for a picture may count this size as one that it knows.
        let _sending = self.sizing.lock();
        let (size, is_phone) = {
            let mut state = self.state.lock();
            state.sizes += 1;
            // Only pages for phones have larger text. The agent keeps the width of those that should not name one.
            (state.size, state.settings.wide_viewport || state.settings.text_zoom != 100)
        };
        let (width, height) = css_size(size);
        let mut metrics = json!({ "width": width, "height": height, "deviceScaleFactor": 0, "mobile": is_phone,
            "screenWidth": width, "screenHeight": height });
        // The browser has one scale for all pages, from its start. The device can get another density later, and then the
        // page is drawn with that and laid into a view that has the size in units of the browser.
        let start = self.host.density();
        let factor = f64::from(size.density / start.max(0.1));
        let is_other = size.density != start;
        if is_other {
            metrics["deviceScaleFactor"] = size.density.into();
            metrics["scale"] = factor.into();
            metrics["dontSetVisibleSize"] = true.into();
        }
        place.send("Emulation.setDeviceMetricsOverride", metrics);
        if is_other {
            let units = |css: u32| (f64::from(css) * factor).ceil();
            let view = json!({ "width": units(width), "height": units(height) });
            place.send("Emulation.setVisibleSize", view);
        }
    }

    pub(super) fn apply_settings(&self, place: &Place) {
        let settings = self.state.lock().settings.clone();
        let on = |b: bool| json!({ "value": b });
        place.send("Emulation.setScriptExecutionDisabled", on(!settings.runs_scripts));
        if let Some(agent) = &settings.user_agent {
            let version = place.link.version.get().cloned().unwrap_or_default();
            place
                .send("Emulation.setUserAgentOverride", agent_override(agent, &version, &settings.languages));
        }
        let theme = if settings.is_dark { "dark" } else { "light" };
        let media = json!({ "features": [
            { "name": "prefers-color-scheme", "value": theme }, { "name": "hover", "value": "none" },
            { "name": "pointer", "value": "coarse" },
        ] });
        place.send("Emulation.setEmulatedMedia", media);
        place.send("Emulation.setAutoDarkModeOverride", json!({ "enabled": settings.darkens }));
        let part = |shift: u32| settings.background >> shift & 0xff;
        let color = json!({ "r": part(16), "g": part(8), "b": part(0), "a": f64::from(part(24)) / 255.0 });
        place.send("Emulation.setDefaultBackgroundColorOverride", json!({ "color": color }));
        let [standard, fixed, serif, sans, cursive, fantasy] =
            settings.fonts.each_ref().map(|name| host_font(name));
        let families = json!({ "standard": standard, "fixed": fixed, "serif": serif, "sansSerif": sans,
            "cursive": cursive, "fantasy": fantasy });
        place.send("Page.setFontFamilies", json!({ "fontFamilies": families }));
        let sizes = json!({ "standard": settings.font_size, "fixed": settings.fixed_font_size });
        place.send("Page.setFontSizes", json!({ "fontSizes": sizes }));
        place.send("Network.setCacheDisabled", json!({ "cacheDisabled": settings.cache == Cache::Never }));
        // Browsers that do not know the order take the cookies of other sites.
        let cookies = json!({ "enableThirdPartyCookieRestriction": !settings.third_party_cookies,
            "disableThirdPartyCookieMetadata": true, "disableThirdPartyCookieHeuristics": true });
        place.send("Network.setCookieControls", cookies);
        let is_offline = !settings.is_online || self.host.is_offline();
        let network = json!({ "offline": is_offline, "latency": 0, "downloadThroughput": -1,
            "uploadThroughput": -1 });
        // The page only hears of it. Servers of the app itself are there without a network too. Older browsers have nothing
        // but an order that also stops all requests.
        let next = place.clone();
        place.ask("Network.overrideNetworkState", network.clone(), move |outcome| {
            if outcome.is_err() {
                next.send("Network.emulateNetworkConditions", network);
            }
        });
        self.ask_agent(zoom_script(&settings), |_| {});
    }

    /// The first page of a new window that is of the same origin as its opener gets the worlds of the empty document before
    /// it, and the browser runs no scripts for it. In all other cases the worlds of the old document have gone by now.
    /// No event is told before the document can tell about itself.
    pub(super) fn greet_document(&self, place: &Place) {
        /// A page that does nothing but count would keep the embedder waiting.
        const LONGEST: Duration = Duration::from_secs(2);
        let (world, main, zoom, scripts) = {
            let mut state = self.state.lock();
            state.is_greeting = true;
            let scripts = state.scripts.values().map(|(s, origins)| for_origins(s, origins));
            (state.agent, state.main, zoom_script(&state.settings), scripts.collect::<Vec<_>>())
        };
        let Some(world) = world else { return self.greeted(place) };
        let run =
            |script: &str, world: i64| json!({ "expression": script, "contextId": world, "silent": true });
        for script in scripts {
            if let Some(main) = main {
                place.send("Runtime.evaluate", run(&script, main));
            }
        }
        let greeted = |me: Weak<Core>, place: Place| {
            move || {
                if let Some(me) = me.upgrade() {
                    me.greeted(&place);
                }
            }
        };
        let done = greeted(self.me.clone(), place.clone());
        place.ask("Runtime.evaluate", run(&format!("{AGENT};{zoom}"), world), move |_| done());
        self.host.later.run_at(Instant::now() + LONGEST, greeted(self.me.clone(), place.clone()));
    }

    /// Lets the browser learn the password of the relay before the first page. Otherwise a page whose first request is a
    /// WebSocket has none.
    pub(super) fn knock(&self, place: &Place) {
        /// The relay is on this computer.
        const PATIENCE: Duration = Duration::from_secs(2);
        // Only scripts open a WebSocket.
        if !self.state.lock().settings.runs_scripts || place.link.has_knocked.swap(true, Ordering::AcqRel) {
            return;
        }
        let script = format!("fetch('{DOOR}',{{mode:'no-cors',cache:'no-store'}}).then(()=>1,()=>0)");
        let params = json!({ "expression": script, "awaitPromise": true, "silent": true });
        // Without it the browser asks at its first request.
        let _ = place.link.connection.call_within(PATIENCE, Some(&place.session), "Runtime.evaluate", params);
    }

    /// Registers the scripts that run before those of each new document.
    pub(super) fn install_scripts(&self, place: &Place) {
        let (old, new, has_objects) = {
            let mut state = self.state.lock();
            let objects: Vec<_> = state.objects.iter().map(|(n, (id, m))| json!([n, id, m])).collect();
            let listeners: Vec<_> = state.listeners.iter().map(|(n, (id, r))| json!([id, n, r])).collect();
            let has_objects = !objects.is_empty();
            let config = json!({ "key": state.key, "objects": objects, "listeners": listeners, "asks": true,
                    "calls": calls::ADDRESS, "links": LINKS });
            let mut new = vec![
                json!({ "source": AGENT, "worldName": WORLD, "runImmediately": true }),
                json!({ "source": format!("{}({config})", OBJECTS.trim_end()) }),
            ];
            if state.settings.text_zoom != 100 {
                new.push(json!({ "source": zoom_script(&state.settings), "worldName": WORLD }));
            }
            if !state.settings.has_storage {
                new.push(json!({ "source": NO_STORAGE }));
            }
            for (script, origins) in state.scripts.values() {
                new.push(json!({ "source": for_origins(script, origins) }));
            }
            (std::mem::take(&mut state.installed), new, has_objects)
        };
        for identifier in old {
            place.send("Page.removeScriptToEvaluateOnNewDocument", json!({ "identifier": identifier }));
        }
        for script in new {
            if let Ok(done) = place.call("Page.addScriptToEvaluateOnNewDocument", script)
                && let Some(name) = done["identifier"].as_str()
            {
                self.state.lock().installed.push(name.to_owned());
            }
        }
        // Only calls to objects need it, and it makes the browser report each script.
        if has_objects {
            place.send("Debugger.enable", json!({ "maxScriptsCacheSize": 0 }));
        }
    }
}

fn zoom_script(settings: &Settings) -> String {
    format!("bareapk.textZoom({}, {})", settings.text_zoom, !settings.wide_viewport)
}

/// Size in pixels of a page at scale 1. Parts of a pixel count as one, as on a phone.
pub(super) fn css_size(size: Size) -> (u32, u32) {
    let density = f64::from(size.density.max(0.1));
    let css = |pixels: u32| ((f64::from(pixels) / density - 0.01).ceil() as u32).max(1);
    (css(size.width), css(size.height))
}

/// Families of Android that other systems do not have get the nearest one there.
fn host_font(name: &str) -> &'static str {
    let generic = name.to_ascii_lowercase();
    if cfg!(target_os = "linux") {
        return match generic.as_str() {
            "monospace" => "monospace",
            "serif" => "serif",
            "cursive" => "cursive",
            _ => "Roboto",
        };
    }
    let is_mac = cfg!(target_os = "macos");
    match generic.as_str() {
        "monospace" | "droid sans mono" => {
            if is_mac {
                "Menlo"
            } else {
                "Consolas"
            }
        }
        "serif" | "noto serif" => "Georgia",
        "cursive" => {
            if is_mac {
                "Snell Roundhand"
            } else {
                "Segoe Script"
            }
        }
        _ => {
            if is_mac {
                "Helvetica Neue"
            } else {
                "Arial"
            }
        }
    }
}

fn for_origins(script: &str, origins: &[String]) -> String {
    if origins.iter().any(|o| o == "*") {
        return script.to_owned();
    }
    let rules = json!(origins);
    format!(
        "if({rules}.some(r=>{{const p=/^([a-z][a-z0-9+.-]*):\\/\\/([^:/]*)(?::(\\d+))?$/i.exec(r);\
         return p&&location.protocol===p[1].toLowerCase()+':'&&(!p[2]||(p[2].startsWith('*.')?\
         location.hostname.endsWith(p[2].slice(1)):location.hostname===p[2]))&&(!p[3]||location.port===p[3])}})){{{script}\n}}"
    )
}

/// The name of the program for servers, with its parts for those that ask for them.
fn agent_override(agent: &str, version: &str, languages: &str) -> Value {
    let named = |mark: &str| agent.split(mark).nth(1).and_then(|rest| rest.split([' ', ';', ')']).next());
    let full = named("Chrome/").unwrap_or(version).to_owned();
    let major = full.split('.').next().unwrap_or_default().to_owned();
    let brands = |version: &str| {
        json!([{ "brand": "Chromium", "version": version }, { "brand": "Android WebView", "version": version },
            { "brand": "Not=A?Brand", "version": "24" }])
    };
    let model = agent.split_once("Android ").and_then(|(_, rest)| rest.split_once("; "));
    let model = model.map_or("", |(_, rest)| rest.split([';', ')']).next().unwrap_or_default());
    let model = model.split(" Build/").next().unwrap_or_default();
    let metadata = json!({ "brands": brands(&major), "fullVersionList": brands(&full), "platform": "Android",
        "platformVersion": named("Android ").unwrap_or_default(), "architecture": "", "model": model,
        "mobile": agent.contains("Mobile") });
    let mut out = json!({ "userAgent": agent, "acceptLanguage": languages, "platform": "Linux aarch64" });
    // Who names another browser does not say that this is Android.
    if agent.contains("Android") {
        out["userAgentMetadata"] = metadata;
    }
    out
}
