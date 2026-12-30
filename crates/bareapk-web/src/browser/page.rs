//! A page in the browser: what the embedder orders. What the browser reports is in `events.rs`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_gfx::bitmap::Bitmap;
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::cdp::Outcome;
use super::setup::css_size;
use super::{Host, Link, Target, values};
use crate::page::*;

/// The world of `agent.js`.
pub(super) const WORLD: &str = "bareapk";
/// Numbers of ports that answer a message to a listener. Those of pages and embedders are lower.
const ANSWERS: u64 = 1 << 60;
/// Pictures that come closer than this belong to a movement.
const MOVEMENT: Duration = Duration::from_millis(120);
/// The browser sends no picture of a page that does not change. After this time it is asked for one.
const STILL: Duration = Duration::from_millis(80);

/// Where a page lives in a browser.
#[derive(Clone)]
pub struct Place {
    pub link: Arc<Link>,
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
    pub is_loading: bool,
    /// The browser has begun with what the embedder wants to see.
    pub has_begun: bool,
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
    last: Option<Instant>,
    close_ones: u32,
    /// Since when a new picture is wanted.
    wanted: Option<Instant>,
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
        let (width, height) = css_size(self.state.lock().size);
        let made = link.connection.call(
            None,
            "Target.createTarget",
            json!({ "url": "about:blank", "width": width, "height": height }),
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

    /// Asks for one picture. One that came meanwhile by itself is newer.
    fn capture(&self, place: &Place) {
        let (me, link, start) = (self.me.clone(), place.link.clone(), Instant::now());
        let params = json!({ "format": "png", "optimizeForSpeed": true });
        place.ask("Page.captureScreenshot", params, move |outcome| {
            let Some(page) = me.upgrade() else { return };
            let (is_old, at) = {
                let state = page.state.lock();
                (state.flow.last.is_some_and(|last| last > start), state.scroll)
            };
            let file = outcome.ok().and_then(|mut o| match o["data"].take() {
                Value::String(file) => Some(file),
                _ => None,
            });
            if let Some(file) = file.filter(|_| !is_old) {
                link.decoder.add(super::frames::Packed { page: me, file, at, number: None });
            }
        });
    }

    /// Takes a picture from the thread that unpacks them.
    pub(super) fn show(&self, bitmap: Option<Bitmap>, at: (i32, i32), number: Option<i64>) {
        let (place, turns, waiting) = {
            let mut state = self.state.lock();
            let Some(place) = state.place.clone() else { return };
            let flow = &mut state.flow;
            let is_close = flow.last.is_some_and(|t| t.elapsed() < MOVEMENT);
            flow.last = Some(Instant::now());
            flow.close_ones = if is_close { flow.close_ones + 1 } else { 0 };
            let turns = !flow.is_fast && flow.close_ones >= 3;
            flow.is_fast |= turns;
            (place, turns, std::mem::take(&mut state.drawn))
        };
        if let Some(number) = number {
            place.send("Page.screencastFrameAck", json!({ "sessionId": number }));
        }
        if let Some(bitmap) = bitmap {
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
                flow.wanted = None;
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
            (state.is_loading, state.has_begun) = (true, false);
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

fn message_json(message: &Message) -> Value {
    use base64::Engine;
    let bytes = message.bytes.as_ref().map(|b| base64::prelude::BASE64_STANDARD.encode(b));
    json!({ "text": message.text, "bytes": bytes, "ports": message.ports })
}

impl Place {
    /// Sends a command whose answer does not matter.
    pub fn send(&self, method: &str, params: Value) {
        self.link.connection.send(Some(&self.session), method, params, None::<fn(Outcome)>);
    }

    pub fn ask(&self, method: &str, params: Value, reply: impl FnOnce(Outcome) + Send + 'static) {
        self.link.connection.send(Some(&self.session), method, params, Some(reply));
    }

    pub fn call(&self, method: &str, params: Value) -> Outcome {
        self.link.connection.call(Some(&self.session), method, params)
    }
}

impl Page for Core {
    fn engine(&self) -> EngineKind {
        EngineKind::Browser
    }

    fn load(&self, load: Load) {
        self.need(move |me, place| match load {
            Load::Url { url, .. } if url.get(..11).is_some_and(|s| s.eq_ignore_ascii_case("javascript:")) => {
                place.send(
                    "Runtime.evaluate",
                    json!({ "expression": decode_percent(&url[11..]), "userGesture": true }),
                );
            }
            Load::Url { url, headers } => me.navigate(place, &url, Own::Url { headers }),
            Load::Post { url, body } => me.navigate(place, &url, Own::Post(body)),
            Load::Data { body, mime, base, history } => {
                let shown = history.unwrap_or_else(|| "about:blank".into());
                me.load_data(place, Document { body: Arc::new(body), mime, shown }, base);
            }
        });
    }

    fn reload(&self) {
        self.need(|me, place| {
            let entry = {
                let state = me.state.lock();
                state.entries.get(state.current).map(|(id, _)| *id)
            };
            if let Some(id) = entry {
                me.state.lock().own = Some(Own::Entry(id));
            }
            place.send("Page.reload", json!({}));
        });
    }

    fn stop(&self) {
        self.when_there(|_, place| place.send("Page.stopLoading", json!({})));
    }

    fn go(&self, steps: i32) {
        self.when_there(move |me, place| {
            let target = {
                let state = me.state.lock();
                let at = usize::try_from(state.current as i64 + i64::from(steps));
                at.ok().and_then(|at| state.entries.get(at)).map(|(id, _)| *id)
            };
            if let Some(id) = target {
                me.go_to_entry(place, id);
            }
        });
    }

    fn clear_history(&self, done: Reply<()>) {
        self.when_there(move |me, place| {
            // The current entry stays, also in the browser.
            let _ = place.call("Page.resetNavigationHistory", json!({}));
            me.state.lock().first_entry = None;
            done(());
            me.read_history(place, Vec::new());
        });
    }

    fn restore(&self, entries: Vec<Entry>, current: usize) {
        // The browser cannot take a history, so the pages before the current one are loaded when somebody goes back.
        if let Some(entry) = entries.get(current) {
            self.load(Load::Url { url: entry.url.clone(), headers: Vec::new() });
        }
    }

    fn set_settings(&self, settings: Settings) {
        let is_new = {
            let mut state = self.state.lock();
            let is_new = state.settings != settings;
            state.settings = settings;
            is_new && state.place.is_some()
        };
        if is_new {
            self.when_there(|me, place| {
                me.apply_settings(place);
                me.apply_size(place);
                me.install_scripts(place);
            });
        }
    }

    fn set_size(&self, size: Size) {
        let is_new = std::mem::replace(&mut self.state.lock().size, size) != size;
        if is_new {
            self.when_there(|me, place| {
                me.apply_size(place);
                me.cast(place);
            });
        }
    }

    fn set_visible(&self, visible: bool) {
        let was = std::mem::replace(&mut self.state.lock().is_visible, visible);
        if was != visible {
            self.when_there(|me, place| me.cast(place));
        }
    }

    fn set_focused(&self, focused: bool) {
        let was = std::mem::replace(&mut self.state.lock().is_focused, focused);
        if was != focused {
            self.when_there(move |_, place| {
                place.send("Emulation.setFocusEmulationEnabled", json!({ "enabled": focused }));
            });
        }
    }

    fn picture(&self) -> Picture {
        self.picture.lock().clone()
    }

    fn input(&self, input: Input) {
        self.when_there(move |me, place| me.send_input(place, input));
    }

    fn scroll_to(&self, x: i32, y: i32) {
        let density = self.state.lock().size.density.max(0.1);
        let (x, y) = (x as f32 / density, y as f32 / density);
        // The visible part can be smaller than the window when the page is zoomed.
        self.ask_agent(
            format!(
                "scrollTo({{left:{x}/visualViewport.scale,top:{y}/visualViewport.scale,behavior:'instant'}})"
            ),
            |_| {},
        );
    }

    fn zoom_by(&self, factor: f32, around: Option<(f32, f32)>) {
        self.when_there(move |me, place| {
            let (size, density) = {
                let state = me.state.lock();
                (state.size, state.size.density.max(0.1))
            };
            let (x, y) = around.unwrap_or((size.width as f32 / 2.0, size.height as f32 / 2.0));
            let params = json!({ "x": x / density, "y": y / density, "scaleFactor": factor,
                "relativeSpeed": 8000, "gestureSourceType": "touch" });
            place.send("Input.synthesizePinchGesture", params);
        });
    }

    fn evaluate(&self, script: String, reply: Option<Reply<String>>) {
        self.need(move |_, place| {
            let params = json!({ "expression": script, "returnByValue": true, "userGesture": true });
            place.ask("Runtime.evaluate", params, move |outcome| {
                let Some(reply) = reply else { return };
                let value = outcome.ok().filter(|o| o["exceptionDetails"].is_null());
                reply(value.map_or("null".into(), |o| values::as_result(&o["result"]["value"])));
            });
        });
    }

    fn add_object(&self, name: String, id: u64, methods: Vec<String>) {
        self.state.lock().objects.insert(name, (id, methods));
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn remove_object(&self, name: String) {
        self.state.lock().objects.remove(&name);
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn add_script(&self, id: u64, script: String, origins: Vec<String>) {
        self.state.lock().scripts.insert(id, (script, origins));
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn remove_script(&self, id: u64) {
        self.state.lock().scripts.remove(&id);
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn listen(&self, id: u64, name: String, origins: Vec<String>) {
        self.state.lock().listeners.insert(name, (id, origins));
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn stop_listening(&self, name: String) {
        self.state.lock().listeners.remove(&name);
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn open_channel(&self, first: u64, second: u64) {
        let peers = &mut self.state.lock().channels.peers;
        peers.insert(first, second);
        peers.insert(second, first);
    }

    fn post_to_port(&self, port: u64, message: Message) {
        let (context, target) = {
            let channels = &mut self.state.lock().channels;
            channels.moved.extend(&message.ports);
            if let Some((context, listener)) = channels.answers.get(&port) {
                (Some(*context), *listener)
            } else if let Some(peer) = channels.peers.get(&port).copied() {
                if !channels.moved.contains(&peer) {
                    // Both ends belong to the embedder.
                    let client = self.client.clone();
                    return self.host.run(move |_| client.message(peer, message));
                }
                (None, peer)
            } else {
                (None, port)
            }
        };
        self.call_objects(context, format!("post({target},{})", message_json(&message)));
    }

    fn close_port(&self, port: u64) {
        let target = self.state.lock().channels.peers.remove(&port).unwrap_or(port);
        self.call_objects(None, format!("close({target})"));
    }

    fn post_to_window(&self, message: Message, origin: String) {
        self.state.lock().channels.moved.extend(&message.ports);
        self.call_objects(None, format!("window({},{})", message_json(&message), json!(origin)));
    }

    fn find(&self, text: String) {
        self.find_with(format!("bareapk.find({})", json!(text)));
    }

    fn find_next(&self, forward: bool) {
        self.find_with(format!("bareapk.findNext({forward})"));
    }

    fn clear_find(&self) {
        self.ask_agent("bareapk.clearFind()".into(), |_| {});
    }

    fn hit(&self, x: f32, y: f32, reply: Reply<Hit>) {
        self.ask_agent(self.at_place("hit", x, y), move |hit| {
            let text = |name: &str| hit[name].as_str().map(str::to_owned);
            reply(Hit {
                link: text("link"),
                link_text: text("text").unwrap_or_default(),
                picture: text("picture"),
                is_editable: hit["edit"].as_bool().unwrap_or_default(),
            });
        });
    }

    fn has_pictures(&self, reply: Reply<bool>) {
        self.ask_agent("bareapk.hasPictures()".into(), move |v| reply(v.as_bool().unwrap_or_default()));
    }

    fn tree(&self, reply: Reply<Vec<Node>>) {
        let density = self.state.lock().size.density.max(0.1);
        self.ask_agent("bareapk.tree()".into(), move |root| {
            reply(if root.is_null() { Vec::new() } else { vec![super::events::node(&root, density)] });
        });
    }

    fn act(&self, node: i32, action: NodeAction) {
        let (name, value) = match &action {
            NodeAction::SetText(text) => ("SetText".into(), json!(text)),
            NodeAction::SetSelection(start, end) => ("SetSelection".into(), json!([start, end])),
            NodeAction::LongClick => ("Click".into(), Value::Null),
            other => (format!("{other:?}"), Value::Null),
        };
        let me = self.me.clone();
        self.ask_agent(format!("bareapk.act({node},{name:?},{value})"), move |at| {
            // A tap goes the way of a finger, so that the page sees what it expects.
            let (Some(x), Some(y), Some(me)) = (at[0].as_f64(), at[1].as_f64(), me.upgrade()) else { return };
            let hold =
                if action == NodeAction::LongClick { Duration::from_millis(700) } else { Duration::ZERO };
            me.when_there(move |_, place| {
                let point = json!([{ "x": x, "y": y, "id": 0 }]);
                let touch = |kind: &str, points: &Value| {
                    place.send("Input.dispatchTouchEvent", json!({ "type": kind, "touchPoints": points }));
                };
                touch("touchStart", &point);
                std::thread::sleep(hold);
                touch("touchEnd", &json!([]));
            });
        });
    }

    fn when_drawn(&self, reply: Reply<()>) {
        let me = self.me.clone();
        // Two frames later the document of this moment is in a picture, if it looks different at all.
        self.ask_agent("1".into(), move |_| {
            let Some(me) = me.upgrade() else { return reply(()) };
            me.when_there(move |me, place| {
                let script = "new Promise(d=>requestAnimationFrame(()=>requestAnimationFrame(()=>d(1))))";
                let _ = place.call("Runtime.evaluate", json!({ "expression": script, "awaitPromise": true }));
                me.state.lock().drawn.push(reply);
                me.cast(place);
            });
        });
    }

    fn archive(&self, reply: Reply<Option<Vec<u8>>>) {
        self.when_there(move |_, place| {
            let done = place.call("Page.captureSnapshot", json!({ "format": "mhtml" }));
            reply(done.ok().and_then(|d| Some(d["data"].as_str()?.as_bytes().to_vec())));
        });
    }

    fn print(&self, (width, height): (f32, f32), reply: Reply<Option<Vec<u8>>>) {
        self.when_there(move |_, place| {
            let params = json!({ "paperWidth": width, "paperHeight": height, "printBackground": false });
            let done = place.call("Page.printToPDF", params);
            use base64::Engine;
            let file =
                done.ok().and_then(|d| base64::prelude::BASE64_STANDARD.decode(d["data"].as_str()?).ok());
            reply(file);
        });
    }

    fn is_touch_free(&self, reply: Reply<bool>) {
        self.ask_agent("bareapk.isTouchFree()".into(), move |is_free| {
            reply(is_free.as_bool().unwrap_or(true))
        });
    }

    fn select_at(&self, x: f32, y: f32, reply: Reply<bool>) {
        self.ask_agent(self.at_place("selectAt", x, y), move |is_there| {
            reply(is_there.as_bool().unwrap_or_default())
        });
    }

    fn select_to(&self, x: f32, y: f32) {
        self.ask_agent(self.at_place("selectTo", x, y), |_| {});
    }

    fn select_all(&self) {
        self.ask_agent("bareapk.selectAll()".into(), |_| {});
    }

    fn clear_selection(&self) {
        self.ask_agent("bareapk.clearSelection()".into(), |_| {});
    }

    fn exit_fullscreen(&self) {
        self.evaluate("document.exitFullscreen()".into(), None);
    }

    fn adopt(&self, window: Window) {
        let place = window.0.place;
        let me = self.me.clone();
        self.host.run(move |_| {
            if let Some(me) = me.upgrade() {
                me.settle(&place);
            }
        });
    }

    fn clear_cache(&self) {
        self.when_there(|_, place| place.send("Network.clearBrowserCache", json!({})));
    }

    fn close(&self) {
        if self.is_closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let place = self.state.lock().place.take();
        *self.picture.lock() = Picture::None;
        if let (Some(place), Some(me)) = (place, self.me.upgrade()) {
            self.host.run(move |_| me.leave(&place));
        }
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

pub(super) fn decode_percent(text: &str) -> String {
    crate::url::decode_percent(text.as_bytes())
        .map_or_else(|| text.to_owned(), |bytes| String::from_utf8(bytes).unwrap_or_else(|_| text.to_owned()))
}
