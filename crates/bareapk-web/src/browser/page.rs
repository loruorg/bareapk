//! A page in the browser: what the embedder orders. What the browser reports is in `events.rs`.

mod orders;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_gfx::bitmap::Bitmap;
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::cdp::Outcome;
use super::setup::css_size;
use super::{Host, Link, Target};
use crate::page::*;

/// The world of `agent.js`.
pub(super) const WORLD: &str = "bareapk";
/// Numbers of ports that answer a message to a listener. Those of pages and embedders are lower.
const ANSWERS: u64 = 1 << 60;
/// Pictures that come closer than this belong to a movement.
const MOVEMENT: Duration = Duration::from_millis(120);
/// The browser sends no picture of a page that does not change. After this time it is asked for one.
const STILL: Duration = Duration::from_millis(80);
/// Longest way of an answer to the browser.
const WAY: Duration = Duration::from_millis(10);
/// So often in a row the browser may fail to take a picture that was asked for.
const MISSES: u32 = 5;

/// Where a page lives in a browser.
#[derive(Clone)]
pub struct Place {
    pub link: Arc<Link>,
    /// Empty for the browser itself.
    pub session: String,
    /// Also the name of the main frame.
    pub target: String,
}

/// A window that a page has opened. It waits until somebody takes it.
pub struct Opened {
    place: Place,
}

/// A navigation that the embedder has ordered, so nobody is asked about it.
pub(super) enum Own {
    Url {
        headers: Headers,
    },
    Post(Vec<u8>),
    Data(Document),
    /// The entry of the history that is loaded again.
    Entry(i64),
}

/// A document that came from memory.
#[derive(Clone)]
pub(super) struct Document {
    pub body: Arc<Vec<u8>>,
    pub mime: String,
    /// Its address in the history.
    pub shown: String,
}

#[derive(Default)]
pub(super) struct Channels {
    /// The other end of each port of the embedder.
    pub peers: HashMap<u64, u64>,
    /// Ends that a page has.
    pub moved: HashSet<u64>,
    /// Ports that answer a listener: the context of the script and the listener.
    pub answers: HashMap<u64, (i64, u64)>,
}

/// A call of a script that waits for its answer.
#[derive(Default)]
pub(super) struct Waiting {
    /// Where the script has stopped.
    pub frame: Option<String>,
    pub answer: Option<String>,
}

#[derive(Default)]
pub(super) struct State {
    pub place: Option<Place>,
    pub settings: Settings,
    pub size: Size,
    pub is_visible: bool,
    pub is_focused: bool,
    pub objects: BTreeMap<String, (u64, Vec<String>)>,
    pub scripts: BTreeMap<u64, (String, Vec<String>)>,
    pub listeners: BTreeMap<String, (u64, Vec<String>)>,
    /// Names that the browser gave the scripts for new documents.
    pub installed: Vec<String>,
    /// The name by which scripts of the embedder reach `objects.js`.
    pub key: String,
    pub own: Option<Own>,
    /// A document from memory that is on its way, until its entry in the history is known.
    pub arriving: Option<Document>,
    /// Documents from memory, by their entry in the history.
    pub documents: HashMap<i64, Document>,
    /// The entry of the empty page with which each window begins.
    pub first_entry: Option<i64>,
    pub entries: Vec<(i64, Entry)>,
    pub current: usize,
    /// Address of the document as the embedder sees it.
    pub url: String,
    pub is_error: bool,
    /// Why, in the words of the browser, until the page that says so is there.
    pub error: String,
    /// The document that is there has not finished.
    pub is_loading: bool,
    /// Addresses that were refused here, and the name of the error.
    pub refused: HashMap<String, &'static str>,
    /// Addresses for which the proxy wanted to know who asks.
    pub asked_by_proxy: HashSet<String>,
    /// Address of a document that is on its way.
    pub pending: Option<String>,
    pub was_visible: bool,
    pub requests: HashMap<String, Request>,
    /// Contexts of `agent.js` and of the page in the main frame.
    pub agent: Option<i64>,
    pub main: Option<i64>,
    pub channels: Channels,
    /// A call of a script that has not stopped yet, with its number. Without a call, the script asks for its answer again.
    pub called: Option<(String, Option<ObjectCall>)>,
    /// Calls whose scripts wait.
    pub calls: HashMap<String, Waiting>,
    /// Events wait until the scripts for a new document have run.
    pub is_greeting: bool,
    /// The document has finished before they had.
    pub ends_early: bool,
    /// Events that wait for the history, so that the embedder sees both together.
    pub held: Option<VecDeque<Event>>,
    /// Address and gesture of a window that is about to open.
    pub window: Option<(String, bool)>,
    /// Headers of the last document that is no page, for its download.
    pub download: Option<(String, Headers)>,
    /// Where the visible part begins, in pixels.
    pub scroll: (i32, i32),
    flow: Flow,
    drawn: Vec<Reply<()>>,
}

/// How pictures come: sharp ones of a still page, fast ones of a moving page.
#[derive(Default)]
struct Flow {
    is_fast: bool,
    /// When the browser took the picture that shows.
    last: Option<Instant>,
    close_ones: u32,
    /// Since when a new picture is wanted.
    wanted: Option<Instant>,
    /// When one was asked for. The browser draws the page again for that, and so another one comes by itself.
    asked: Option<Instant>,
    /// When the browser got the last answer to a picture.
    answered: Option<Instant>,
    misses: u32,
}

impl Flow {
    /// Counts a picture that came by itself. True if the page has begun to move.
    fn count(&mut self, taken: Instant) -> bool {
        let was_asked_for = self.asked.take_if(|asked| *asked <= taken).is_some();
        let is_close = self.last.is_some_and(|last| taken.saturating_duration_since(last) < MOVEMENT);
        self.close_ones = if is_close && !was_asked_for { self.close_ones + 1 } else { 0 };
        let turns = !self.is_fast && self.close_ones >= 3;
        self.is_fast |= turns;
        // The browser leaves out pictures while others are on their way, also the last one before the page is still.
        let is_crowded = self.answered.is_some_and(|answered| taken < answered + WAY);
        if is_crowded && !was_asked_for && !self.is_fast {
            self.wanted = self.wanted.max(Some(taken));
        }
        self.answered = Some(Instant::now());
        turns
    }
}

pub(crate) struct Core {
    pub(super) host: Arc<Host>,
    pub(super) client: Arc<dyn Client>,
    pub(super) state: Mutex<State>,
    picture: Mutex<Picture>,
    is_closed: AtomicBool,
    pub(super) me: Weak<Core>,
}

impl Core {
    pub fn new(host: Weak<Host>, client: Arc<dyn Client>) -> Arc<Self> {
        let host = host.upgrade().expect("the caller has the host");
        Arc::new_cyclic(|me: &Weak<Self>| {
            let mut state = State { is_visible: true, ..State::default() };
            let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let seed = time.map_or(0, |t| t.as_nanos() as u64) ^ me.as_ptr() as u64;
            state.key = format!("_{:x}", seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            Self {
                host,
                client,
                state: Mutex::new(state),
                picture: Mutex::new(Picture::None),
                is_closed: AtomicBool::new(false),
                me: me.clone(),
            }
        })
    }

    pub(super) fn is_closed(&self) -> bool {
        self.is_closed.load(Ordering::Acquire)
    }

    pub(super) fn has_target(&self, target: &str) -> bool {
        self.state.lock().place.as_ref().is_some_and(|p| p.target == target)
    }

    /// Runs work that needs the browser, which starts if necessary.
    fn need(&self, work: impl FnOnce(&Core, &Place) + Send + 'static) {
        let me = self.me.clone();
        self.host.run(move |host| {
            let Some(me) = me.upgrade().filter(|me| !me.is_closed()) else { return };
            match me.enter(host) {
                Ok(place) => work(&me, &place),
                Err(text) => {
                    me.client.event(Event::Note(text));
                    me.client.event(Event::Gone { crashed: false });
                }
            }
        });
    }

    /// Runs work if the page is in the browser by then.
    pub(super) fn when_there(&self, work: impl FnOnce(&Core, &Place) + Send + 'static) {
        let me = self.me.clone();
        self.host.run(move |_| {
            let Some(me) = me.upgrade().filter(|me| !me.is_closed()) else { return };
            let place = me.state.lock().place.clone();
            if let Some(place) = place {
                work(&me, &place);
            }
        });
    }

    /// The place of the page. Makes one if there is none.
    fn enter(&self, host: &Host) -> Result<Place, String> {
        if let Some(place) = &self.state.lock().place {
            return Ok(place.clone());
        }
        let link = host.start()?;
        // The browser never draws a tiny window, and a view can load a page before it has a size. The page gets the right one.
        const LEAST: (u32, u32) = (400, 600);
        let (width, height) = css_size(self.state.lock().size);
        let (width, height) = (width.max(LEAST.0), height.max(LEAST.1));
        // Each page has a window of its own. Pages behind others in one window would be hidden and slow.
        let made = link.connection.call(
            None,
            "Target.createTarget",
            json!({ "url": "about:blank", "width": width, "height": height, "newWindow": true }),
        )?;
        let target = made["targetId"].as_str().unwrap_or_default().to_owned();
        let session = link.session_of(&target).ok_or("the browser made no page")?;
        let place = Place { link, session, target };
        self.settle(&place);
        Ok(place)
    }

    /// Prepares a new window of the browser.
    fn settle(&self, place: &Place) {
        self.host.count_page(true);
        if self.host.proxy().is_some_and(|proxy| !proxy.takes_login()) {
            let text =
                "a browser cannot give a name and a password to a SOCKS proxy, so pages have no network";
            self.emit(Event::Note(text.into()));
        }
        place.link.add_page(&place.session, self.me.clone());
        {
            let mut state = self.state.lock();
            state.place = Some(place.clone());
            state.installed.clear();
            (state.agent, state.main, state.first_entry) = (None, None, None);
            state.flow = Flow::default();
        }
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Network.enable", json!({ "maxTotalBufferSize": 0, "maxResourceBufferSize": 0 })),
            ("Page.setLifecycleEventsEnabled", json!({ "enabled": true })),
            ("Page.setInterceptFileChooserDialog", json!({ "enabled": true })),
            ("Emulation.setTouchEmulationEnabled", json!({ "enabled": true, "maxTouchPoints": 5 })),
            ("Emulation.setScrollbarsHidden", json!({ "hidden": true })),
            ("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })),
            ("Security.enable", json!({})),
            ("Security.setOverrideCertificateErrors", json!({ "override": true })),
            ("Runtime.addBinding", json!({ "name": "bareapkTell", "executionContextName": WORLD })),
            ("Runtime.addBinding", json!({ "name": "bareapkCall" })),
            ("Runtime.enable", json!({})),
            (
                "Fetch.enable",
                json!({ "handleAuthRequests": true, "patterns": [
                    { "urlPattern": "*", "requestStage": "Request" },
                    { "urlPattern": "*", "requestStage": "Response", "resourceType": "Document" },
                ] }),
            ),
        ] {
            place.send(method, params);
        }
        self.install_scripts(place);
        self.apply_settings(place);
        self.apply_size(place);
        self.cast(place);
        // The page waits until everything above is in force.
        let _ = place.call("Runtime.runIfWaitingForDebugger", json!({}));
        if let Ok(history) = place.call("Page.getNavigationHistory", json!({})) {
            let first = &history["entries"][0];
            if first["url"].as_str().is_none_or(|url| url.is_empty() || url == "about:blank") {
                self.state.lock().first_entry = first["id"].as_i64();
            }
        }
    }

    // --- Pictures ---

    /// Lets the browser send pictures, or stops them.
    fn cast(&self, place: &Place) {
        let (is_on, is_fast) = {
            let state = self.state.lock();
            (state.is_visible && state.size.width > 0, state.flow.is_fast)
        };
        place.send("Page.stopScreencast", json!({}));
        if is_on {
            let format = if is_fast { "jpeg" } else { "png" };
            place
                .send("Page.startScreencast", json!({ "format": format, "quality": 85, "everyNthFrame": 1 }));
            self.want_picture();
        }
    }

    /// Makes sure that a picture of the present state comes, also when nothing on the page moves.
    pub(super) fn want_picture(&self) {
        let link = {
            let mut state = self.state.lock();
            if !state.is_visible || state.size.width == 0 {
                return;
            }
            state.flow.wanted = Some(Instant::now());
            state.place.as_ref().map(|p| p.link.clone())
        };
        if let Some(link) = link {
            link.decoder.look_at(self.me.clone(), Instant::now() + STILL);
        }
    }

    /// Asks for one picture.
    fn capture(&self, place: &Place) {
        let (me, link, start) = (self.me.clone(), place.link.clone(), Instant::now());
        let params = json!({ "format": "png", "optimizeForSpeed": true });
        place.ask("Page.captureScreenshot", params, move |outcome| {
            let Some(page) = me.upgrade() else { return };
            let (at, misses) = {
                let mut state = page.state.lock();
                state.flow.misses += 1;
                (state.scroll, state.flow.misses)
            };
            let file = outcome.ok().and_then(|mut o| match o["data"].take() {
                Value::String(file) => Some(file),
                _ => None,
            });
            if let Some(file) = file {
                link.decoder.add(super::frames::Packed { page: me, file, at, taken: start, number: None });
            } else if misses < MISSES {
                page.want_picture();
            }
        });
    }

    /// Takes a picture from the thread that unpacks them.
    pub(super) fn show(&self, bitmap: Option<Bitmap>, at: (i32, i32), taken: Instant, number: Option<i64>) {
        let (place, turns, is_late, waiting) = {
            let mut state = self.state.lock();
            let Some(place) = state.place.clone() else { return };
            // One that came by itself shows all that was there when an older one was asked for.
            let is_late = state.flow.last.is_some_and(|last| last > taken);
            let turns = number.is_some() && state.flow.count(taken);
            state.flow.last = state.flow.last.max(Some(taken));
            state.flow.misses = 0;
            (place, turns, is_late, if is_late { Vec::new() } else { std::mem::take(&mut state.drawn) })
        };
        if let Some(number) = number {
            place.send("Page.screencastFrameAck", json!({ "sessionId": number }));
        }
        if let Some(bitmap) = bitmap.filter(|_| !is_late) {
            *self.picture.lock() = Picture::Pixels { bitmap, x: at.0, y: at.1 };
            self.client.redraw();
        }
        if turns {
            self.cast(&place);
        }
        waiting.into_iter().for_each(|reply| reply(()));
    }

    /// Looks after the pictures of the page: one that is wanted and did not come is asked for, and a page that is still after
    /// a movement gets a sharp one again. Gives the time for the next look, or None if everything is as it should be.
    pub(super) fn settle_picture(&self) -> Option<Instant> {
        let (place, turns) = {
            let mut state = self.state.lock();
            let flow = &mut state.flow;
            let now = Instant::now();
            let came = flow.last.is_some_and(|last| flow.wanted.is_some_and(|wanted| last > wanted));
            if came {
                flow.wanted = None;
            }
            if let Some(wanted) = flow.wanted {
                if now < wanted + STILL {
                    return Some(wanted + STILL);
                }
                (flow.wanted, flow.asked) = (None, Some(now));
                (state.place.clone()?, false)
            } else if flow.is_fast {
                let still_at = flow.last? + MOVEMENT;
                if now < still_at {
                    return Some(still_at);
                }
                *flow = Flow { last: flow.last, ..Flow::default() };
                (state.place.clone()?, true)
            } else {
                return None;
            }
        };
        if turns {
            self.cast(&place)
        } else {
            self.capture(&place)
        }
        None
    }

    // --- Scripts ---

    /// Asks `agent.js` in the main frame. The answer is null when there is no document.
    /// A call of the agent with a place of the view, in the units of the document's window.
    fn at_place(&self, name: &str, x: f32, y: f32) -> String {
        let density = self.state.lock().size.density.max(0.1);
        let (x, y) = (x / density, y / density);
        format!("{{const v=visualViewport;bareapk.{name}({x}/v.scale+v.offsetLeft,{y}/v.scale+v.offsetTop)}}")
    }

    pub(super) fn ask_agent(&self, script: String, reply: impl FnOnce(Value) + Send + 'static) {
        let (place, agent) = {
            let state = self.state.lock();
            (state.place.clone(), state.agent)
        };
        let (Some(place), Some(agent)) = (place, agent) else { return reply(Value::Null) };
        let params =
            json!({ "expression": script, "contextId": agent, "returnByValue": true, "silent": true });
        place.ask("Runtime.evaluate", params, move |outcome| {
            let value = outcome.map(|mut o| o["result"]["value"].take()).unwrap_or_default();
            reply(value);
        });
    }

    /// Calls a function of `objects.js` in a frame.
    fn call_objects(&self, context: Option<i64>, call: String) {
        self.when_there(move |me, place| {
            let (key, context) = {
                let state = me.state.lock();
                (state.key.clone(), context.or(state.main))
            };
            let mut params =
                json!({ "expression": format!("globalThis.{key}?.{call}"), "silent": true, "userGesture": true });
            if let Some(context) = context {
                params["contextId"] = context.into();
            }
            place.send("Runtime.evaluate", params);
        });
    }

    /// Answers a question that `objects.js` asked.
    pub(super) fn answer_script(&self, context: i64, id: u64, value: &Value) {
        self.call_objects(Some(context), format!("answer({id},{value})"));
    }

    /// A port for answers to the sender of a message.
    pub(super) fn answer_port(&self, context: i64, listener: u64) -> u64 {
        let channels = &mut self.state.lock().channels;
        if let Some((port, _)) = channels.answers.iter().find(|(_, to)| **to == (context, listener)) {
            return *port;
        }
        let port = ANSWERS + channels.answers.len() as u64 + context as u64 * 1000;
        channels.answers.insert(port, (context, listener));
        port
    }

    /// Goes to an address by order of the embedder.
    pub(super) fn navigate(&self, place: &Place, url: &str, own: Own) {
        {
            let mut state = self.state.lock();
            state.own = Some(own);
            state.pending = Some(url.to_owned());
        }
        self.emit(Event::Progress(10));
        match place.call("Page.navigate", json!({ "url": url, "transitionType": "typed" })) {
            // Errors of the network are also reported as events.
            Ok(answer) if answer["errorText"].is_null() => {}
            Ok(answer) => {
                let text = answer["errorText"].as_str().unwrap_or_default().to_owned();
                self.navigation_failed(url, &text);
            }
            Err(text) => self.navigation_failed(url, &format!("net::ERR_INVALID_URL ({text})")),
        }
    }

    fn load_data(&self, place: &Place, document: Document, base: Option<String>) {
        /// Addresses are cut above this size.
        const LONGEST: usize = 1 << 20;
        self.state.lock().arriving = Some(document.clone());
        match base.filter(|b| can_navigate(b)) {
            Some(base) => self.navigate(place, &base, Own::Data(document)),
            None if document.body.len() < LONGEST => {
                use base64::Engine;
                let body = base64::prelude::BASE64_STANDARD.encode(&*document.body);
                let url = format!("data:{};charset=utf-8;base64,{body}", document.mime);
                self.navigate(place, &url, Own::Url { headers: Vec::new() });
            }
            None => {
                self.navigate(place, "about:blank", Own::Url { headers: Vec::new() });
                let html = String::from_utf8_lossy(&document.body);
                let params = json!({ "frameId": place.target, "html": html });
                let _ = place.call("Page.setDocumentContent", params);
            }
        }
    }

    pub(super) fn go_to_entry(&self, place: &Place, id: i64) {
        self.state.lock().own = Some(Own::Entry(id));
        place.send("Page.navigateToHistoryEntry", json!({ "entryId": id }));
    }

    /// Leaves the browser.
    fn leave(&self, place: &Place) {
        place.link.remove_page(&place.session);
        place.link.connection.send(
            None,
            "Target.closeTarget",
            json!({ "targetId": place.target }),
            None::<fn(Outcome)>,
        );
        self.host.save_cookies(&place.link);
        self.host.count_page(false);
    }

    pub(super) fn window_opened(&self, session: String, target: Target) {
        let Some(link) = self.state.lock().place.as_ref().map(|p| p.link.clone()) else { return };
        let place = Place { link, session, target: target.target_id };
        let (url, has_gesture, settings) = {
            let mut state = self.state.lock();
            let (url, gesture) = state.window.take().unwrap_or((target.url, false));
            (url, gesture, state.settings.clone())
        };
        let refuse = {
            let place = place.clone();
            move || {
                let params = json!({ "targetId": place.target });
                place.link.connection.send(None, "Target.closeTarget", params, None::<fn(Outcome)>);
            }
        };
        if !has_gesture && !settings.opens_windows {
            return refuse();
        }
        if settings.can_have_windows {
            let reply: Reply<Option<Arc<dyn Page>>> = Box::new(move |page| match page {
                Some(page) => page.adopt(Window(Opened { place })),
                None => refuse(),
            });
            return self.client.ask(Question::Window { url, is_dialog: false, has_gesture, reply });
        }
        // Without support for windows, the page itself goes there.
        refuse();
        if url.is_empty() || url == "about:blank" {
            return;
        }
        let me = self.me.clone();
        let request = Request {
            url: url.clone(),
            method: "GET".into(),
            is_main_frame: true,
            is_document: true,
            has_gesture,
            ..Request::default()
        };
        let reply = Box::new(move |is_taken| {
            if let Some(me) = me.upgrade().filter(|_| !is_taken) {
                me.need(move |me, place| me.navigate(place, &url, Own::Url { headers: Vec::new() }));
            }
        });
        self.client.takes_over(request, reply);
    }
}

/// Whether the browser itself can go to an address, perhaps with a document that it gets from here.
pub(super) fn can_navigate(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default().to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "file")
}

impl Place {
    /// None for the browser itself.
    fn name(&self) -> Option<&str> {
        Some(self.session.as_str()).filter(|name| !name.is_empty())
    }

    /// Sends a command whose answer does not matter.
    pub fn send(&self, method: &str, params: Value) {
        self.link.connection.send(self.name(), method, params, None::<fn(Outcome)>);
    }

    pub fn ask(&self, method: &str, params: Value, reply: impl FnOnce(Outcome) + Send + 'static) {
        self.link.connection.send(self.name(), method, params, Some(reply));
    }

    pub fn call(&self, method: &str, params: Value) -> Outcome {
        self.link.connection.call(self.name(), method, params)
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        // The last user of a page that nobody closed.
        if let Some(place) = self.state.get_mut().place.take() {
            place.link.remove_page(&place.session);
            let params = json!({ "targetId": place.target });
            place.link.connection.send(None, "Target.closeTarget", params, None::<fn(Outcome)>);
            self.host.count_page(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_again_where_the_browser_may_have_left_one_out() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Each picture was taken long after the answer to the one before.
        let mut flow = Flow { last: Some(at(0)), answered: Some(at(20)), ..Flow::default() };
        assert!(!flow.count(at(100)));
        assert_eq!((flow.wanted, flow.close_ones), (None, 1));
        // This one was on its way together with the one before.
        let mut flow = Flow { last: Some(at(0)), answered: Some(at(120)), ..Flow::default() };
        flow.count(at(100));
        assert_eq!(flow.wanted, Some(at(100)));
        // The browser made this one because of a question, and another question would never end.
        let mut flow = Flow { asked: Some(at(90)), answered: Some(at(120)), ..Flow::default() };
        flow.count(at(100));
        assert_eq!((flow.wanted, flow.asked, flow.close_ones), (None, None, 0));
    }

    #[test]
    fn a_page_that_moves_gets_fast_pictures() {
        let start = Instant::now();
        let mut flow = Flow::default();
        let turns = (0..6).map(|i| {
            let taken = start + Duration::from_millis(i * 16);
            let turns = flow.count(taken);
            flow.last = Some(taken);
            turns
        });
        assert_eq!(turns.collect::<Vec<_>>(), [false, false, false, true, false, false]);
    }
}
