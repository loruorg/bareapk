//! A page in the browser: what the browser reports. Everything here runs on the thread that reads, so nothing waits.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::calls::Calls;
use super::cdp::read;
use super::frames::Packed;
use super::input::Inputs;
use super::memory::is_nameless;
use super::page::{Core, Left, Place, can_navigate};
use super::requests::error_of;
use super::trips::Own;
use super::{content, error_page};
use crate::page::*;
use crate::url::scheme;

/// The longest time for the browser to change from one document to the next, on a computer with much other work.
const SWAP: Duration = Duration::from_secs(10);
/// How long the browser and a page can tell about the same link.
const SAME: Duration = Duration::from_millis(300);
/// How long to wait before the next question in that time.
const PAUSE: Duration = Duration::from_millis(4);

/// Something for the embedder that waits until the history of the page is known. The first script of a document can call an
/// object before that, and on a phone the embedder has heard of the document by then.
pub(super) enum Held {
    Event(Event),
    /// A call of a script, with its number.
    Call(String, ObjectCall),
    /// For a port.
    Message(u64, Message),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cast {
    data: String,
    session_id: i64,
    #[serde(default)]
    metadata: CastFacts,
}

#[derive(Default, Deserialize)]
struct CastFacts {
    /// Seconds since 1970.
    timestamp: Option<f64>,
}

impl Cast {
    /// When the browser took the picture. Packing and sending it can take long on a busy computer.
    fn taken(&self) -> Instant {
        let now = Instant::now();
        let age = || {
            let taken = UNIX_EPOCH + Duration::try_from_secs_f64(self.metadata.timestamp?).ok()?;
            SystemTime::now().duration_since(taken).ok()
        };
        // The clock of the computer may have been set meanwhile.
        age().filter(|age| *age < SWAP).and_then(|age| now.checked_sub(age)).unwrap_or(now)
    }
}

pub(super) fn node(value: &Value, density: f32) -> Node {
    let text = |name: &str| value[name].as_str().unwrap_or_default().to_owned();
    let is = |name: &str| value[name].as_bool().unwrap_or_default();
    let edge = |i: usize| (value["bounds"][i].as_f64().unwrap_or_default() as f32 * density).round() as i32;
    let role = match value["role"].as_str().unwrap_or_default() {
        "Text" => Role::Text,
        "Heading" => Role::Heading,
        "Link" => Role::Link,
        "Button" => Role::Button,
        "Field" => Role::Field,
        "CheckBox" => Role::CheckBox,
        "RadioButton" => Role::RadioButton,
        "Switch" => Role::Switch,
        "Slider" => Role::Slider,
        "Choice" => Role::Choice,
        "Option" => Role::Option,
        "Picture" => Role::Picture,
        "List" => Role::List,
        "ListItem" => Role::ListItem,
        "Table" => Role::Table,
        "Row" => Role::Row,
        "Cell" => Role::Cell,
        "Progress" => Role::Progress,
        "Dialog" => Role::Dialog,
        "Frame" => Role::Frame,
        "Media" => Role::Media,
        _ => Role::Group,
    };
    Node {
        id: value["id"].as_i64().unwrap_or_default() as i32,
        role,
        text: text("text"),
        hint: text("hint"),
        name: text("name"),
        url: text("url"),
        bounds: [edge(0), edge(1), edge(2), edge(3)],
        is_clickable: is("click"),
        is_focusable: is("focus"),
        is_focused: is("focused"),
        is_disabled: is("disabled"),
        checked: value["checked"].as_bool(),
        is_selected: is("selected"),
        is_scrollable: is("scroll"),
        is_editable: is("edit"),
        is_password: is("password"),
        level: value["level"].as_u64().unwrap_or_default() as u8,
        children: value["children"].as_array().into_iter().flatten().map(|c| node(c, density)).collect(),
    }
}

impl Core {
    /// Reports something, after everything that still waits.
    pub(super) fn emit(&self, event: Event) {
        if self.is_closed() {
            return;
        }
        if let Some(event) = self.held_back(Held::Event(event)) {
            self.tell(event);
        }
    }

    /// Puts something behind that which waits. Gives it back if nothing waits.
    pub(super) fn held_back(&self, news: Held) -> Option<Held> {
        match &mut self.state.lock().held {
            Some(held) => {
                held.push_back(news);
                None
            }
            None => Some(news),
        }
    }

    pub(super) fn tell(&self, news: Held) {
        match news {
            Held::Event(event) => self.client.event(event),
            Held::Call(id, call) => self.make_now(id, call),
            Held::Message(port, message) => self.client.message(port, message),
        }
    }

    /// Reads the history and reports it before `then`.
    pub(super) fn read_history(&self, place: &Place, then: Vec<Event>) {
        self.hold(then);
        self.ask_history(place, Instant::now() + SWAP);
    }

    /// Keeps all events back until the history is known.
    fn hold(&self, first: Vec<Event>) {
        let first = first.into_iter().map(Held::Event);
        self.state.lock().held.get_or_insert_with(VecDeque::new).extend(first);
    }

    /// The document has its scripts, or it is too late for them.
    pub(super) fn greeted(&self, place: &Place) {
        let (was_greeting, ends_early) = {
            let mut state = self.state.lock();
            (std::mem::take(&mut state.is_greeting), std::mem::take(&mut state.ends_early))
        };
        if was_greeting {
            self.ask_history(place, Instant::now() + SWAP);
        }
        if ends_early {
            self.finished(place);
        }
    }

    fn ask_history(&self, place: &Place, end: Instant) {
        let (me, next) = (self.me.clone(), place.clone());
        place.ask("Page.getNavigationHistory", json!({}), move |outcome| {
            let Some(me) = me.upgrade() else { return };
            match outcome {
                Ok(history) => me.take_history(&history),
                // The browser changes from the old document to the new one at this moment.
                Err(_) if Instant::now() < end && !me.is_closed() => {
                    let page = Arc::downgrade(&me);
                    return me.host.later.run_at(Instant::now() + PAUSE, move || {
                        if let Some(page) = page.upgrade() {
                            page.ask_history(&next, end);
                        }
                    });
                }
                Err(text) => me.client.event(Event::Note(format!("the browser has no history: {text}"))),
            }
            // New events can come while the old ones are told, and they have to wait too.
            loop {
                let next = {
                    let mut state = me.state.lock();
                    if state.is_greeting {
                        // The history is asked again when the document can tell about itself.
                        return;
                    }
                    let next = state.held.as_mut().and_then(VecDeque::pop_front);
                    if next.is_none() {
                        state.held = None;
                    }
                    next
                };
                match next {
                    Some(news) if !me.is_closed() => me.tell(news),
                    Some(_) => {}
                    None => return,
                }
            }
        });
    }

    fn take_history(&self, history: &Value) {
        let event = {
            let mut state = self.state.lock();
            let state = &mut *state;
            let at = history["currentIndex"].as_u64().unwrap_or_default() as usize;
            let current_id = history["entries"][at]["id"].as_i64();
            let arrived = state.arrived.take();
            if let (Some((form, document)), Some(id)) = (arrived, current_id) {
                if let Some(document) = document {
                    state.documents.insert(id, document);
                }
                match form {
                    Some(form) => state.forms.insert(id, form),
                    None => state.forms.remove(&id),
                };
            }
            let first = state.first_entry;
            let list = history["entries"].as_array().into_iter().flatten();
            let entry = |e: &Value| {
                let id = e["id"].as_i64().unwrap_or_default();
                let own = e["url"].as_str().unwrap_or_default();
                // The place in a document is a part of its address, unless the embedder has named another one.
                let named = state.documents.get(&id).filter(|d| !is_nameless(own) || d.shown != d.known);
                let url = match named {
                    Some(document) => document.shown.clone(),
                    None => content::from_browser(&state.memory.known(own)).into_owned(),
                };
                let original_url = e["userTypedURL"]
                    .as_str()
                    .filter(|u| !u.is_empty() && !u.starts_with("data:") && !is_nameless(u));
                let original_url =
                    original_url.map_or_else(|| url.clone(), |url| content::from_browser(url).into_owned());
                (id, Entry { url, original_url, title: e["title"].as_str().unwrap_or_default().to_owned() })
            };
            state.entries = list.map(entry).filter(|(id, _)| Some(*id) != first).collect();
            let position = state.entries.iter().position(|(id, _)| Some(*id) == current_id);
            state.current = position.unwrap_or(state.entries.len().saturating_sub(1));
            if let (Some(title), Some((_, entry))) = (&state.title, state.entries.get_mut(state.current)) {
                entry.title.clone_from(title);
            }
            // After a greeting the history comes again.
            if !state.is_greeting {
                state.title = None;
            }
            let ids: Vec<i64> = state.entries.iter().map(|(id, _)| *id).collect();
            state.documents.retain(|id, _| ids.contains(id));
            state.forms.retain(|id, _| ids.contains(id));
            Event::History {
                entries: state.entries.iter().map(|(_, e)| e.clone()).collect(),
                current: state.current,
            }
        };
        if !self.is_closed() {
            self.client.event(event);
        }
    }

    pub(super) fn browser_ended(&self) {
        let (had, order) = {
            let mut state = self.state.lock();
            (state.agent, state.main, state.held) = (None, None, None);
            (state.inputs, state.calls) = (Inputs::default(), Calls::default());
            (state.unfinished, state.when_finished) = (0, None);
            state.told = None;
            state.forget_waiting();
            // Without a place, the order has not gone to a browser yet. It tells itself when it finds none.
            if state.place.take().is_some() { (true, state.order.take()) } else { (false, None) }
        };
        if had {
            self.host.count_page(false);
            if self.begin_again(order) {
                return;
            }
            // At the end of the app, it is meant to be gone.
            if !self.is_closed() && !self.host.is_over() {
                self.client.event(Event::Gone { crashed: true });
            }
        }
    }

    pub(super) fn event(&self, method: &str, params: &RawValue) {
        // A picture has no address in it, and it is long.
        if method != "Page.screencastFrame"
            && let Cow::Owned(text) = content::from_browser(params.get())
            && let Ok(params) = RawValue::from_string(text)
        {
            return self.event_told(method, &params);
        }
        self.event_told(method, params);
    }

    fn event_told(&self, method: &str, params: &RawValue) {
        match method {
            "Page.screencastFrame" => self.frame(params),
            "Fetch.requestPaused" => self.paused(params),
            "Runtime.bindingCalled" => self.told(params),
            "Debugger.paused" => self.stopped(params),
            "Debugger.resumed" => self.goes_on(),
            // It comes for each script, and nobody needs it.
            "Debugger.scriptParsed" => {}
            _ => {
                if let Some(value) = read::<Value>(params) {
                    self.report(method, &value);
                }
            }
        }
    }

    fn frame(&self, params: &RawValue) {
        let Some(cast) = read::<Cast>(params) else { return };
        let (link, at) = {
            let state = self.state.lock();
            let Some(place) = &state.place else { return };
            (place.link.clone(), state.scroll)
        };
        link.decoder.add(Packed {
            page: self.me.clone(),
            taken: cast.taken(),
            file: cast.data,
            at,
            number: Some(cast.session_id),
        });
    }

    fn report(&self, method: &str, value: &Value) {
        let text = |name: &str| value[name].as_str().unwrap_or_default();
        let Some(place) = self.state.lock().place.clone() else { return };
        let is_main = text("frameId") == place.target;
        match method {
            "Runtime.executionContextCreated" => {
                let context = &value["context"];
                let id = context["id"].as_i64();
                let is_page = context["auxData"]["isDefault"].as_bool() == Some(true);
                let mut state = self.state.lock();
                if is_page {
                    state.worlds.extend(id);
                }
                if context["auxData"]["frameId"].as_str() != Some(&place.target) {
                    return;
                }
                if is_page {
                    state.main = id;
                } else if context["name"].as_str() == Some(super::page::WORLD) {
                    state.agent = id;
                }
            }
            "Runtime.executionContextsCleared" => {
                let mut state = self.state.lock();
                (state.agent, state.main) = (None, None);
                state.worlds.clear();
                state.channels.answers.clear();
                // Scripts that waited are gone with their page.
                state.calls = Calls::default();
                state.inputs.forget_hurry();
                drop(state);
                self.go_on();
            }
            "Runtime.executionContextDestroyed" => {
                let id = value["executionContextId"].as_i64();
                let mut state = self.state.lock();
                if state.agent == id {
                    state.agent = None;
                }
                if state.main == id {
                    state.main = None;
                }
                state.calls.forget(id.unwrap_or_default());
                state.worlds.remove(&id.unwrap_or_default());
                drop(state);
                self.go_on();
            }
            "Page.frameStartedNavigating" if is_main && text("navigationType") == "differentDocument" => {
                self.state.lock().started = Some(text("loaderId").to_owned());
            }
            "Page.frameNavigated" => self.navigated(&place, &value["frame"]),
            "Page.navigatedWithinDocument" if is_main => {
                let url = self.known(text("url"));
                let is_fragment = text("navigationType") == "fragment";
                {
                    let mut state = self.state.lock();
                    state.url.clone_from(&url);
                    state.trips.moved();
                    if is_fragment && state.trips.is_empty() {
                        state.nothing_waits();
                    }
                }
                let mut then = vec![Event::Visited { url: url.clone(), is_reload: false }];
                if is_fragment {
                    then.push(Event::Finished { url });
                }
                self.read_history(&place, then);
            }
            "Page.domContentEventFired" => {
                if self.state.lock().is_loading {
                    self.emit(Event::Progress(70));
                }
            }
            "Page.loadEventFired" => self.finished(&place),
            // A document that was stopped ends without the event for the end of its load.
            "Page.frameStoppedLoading" if is_main => self.finished(&place),
            "Page.lifecycleEvent" if is_main && text("name") == "firstPaint" => self.became_visible(),
            "Page.frameRequestedNavigation" => self.wants_to_go(value, is_main),
            "Page.windowOpen" => {
                let gesture = value["userGesture"].as_bool().unwrap_or_default();
                self.state.lock().window = Some((text("url").to_owned(), gesture));
            }
            "Page.javascriptDialogOpening" => self.dialog(place, value),
            "Page.javascriptDialogClosed" => self.state.lock().has_dialog = false,
            "Page.fileChooserOpened" => self.choose_files(place, value),
            "Network.requestWillBeSent" => self.sent(&place, value),
            // It is no request that waits for an answer from here.
            "Network.webSocketCreated" => self.host.relay.want(value["url"].as_str().unwrap_or_default()),
            "Network.responseReceived" => self.responded(value),
            "Network.loadingFailed" => self.failed(value),
            "Network.loadingFinished" => {
                self.state.lock().requests.remove(text("requestId"));
            }
            "Fetch.authRequired" => self.login(place, value),
            "Security.certificateError" => self.certificate(place, value),
            "Runtime.consoleAPICalled" => self.console(value),
            "Runtime.exceptionThrown" => {
                let details = &value["exceptionDetails"];
                let words = details["exception"]["description"].as_str().unwrap_or_default();
                let first = words.lines().next().unwrap_or_default();
                let start = details["text"].as_str().unwrap_or("Uncaught");
                self.emit(Event::Console {
                    level: ConsoleLevel::Error,
                    text: format!("{start} {first}").trim_end().to_owned(),
                    source: self.known(details["url"].as_str().unwrap_or_default()),
                    line: details["lineNumber"].as_u64().unwrap_or_default() as u32 + 1,
                });
            }
            "Inspector.targetCrashed" => {
                self.emit(Event::Gone { crashed: true });
            }
            "Inspector.detached" => self.window_gone(text("reason") == "target_closed"),
            _ => {}
        }
    }

    /// The window of the page is no longer in the browser.
    pub(super) fn window_gone(&self, is_closed: bool) {
        let Some(place) = self.state.lock().place.take() else { return };
        place.link.remove_page(&place.session);
        self.host.count_page(false);
        if is_closed && !self.is_closed() {
            self.emit(Event::Closed);
        }
    }

    // --- Going to other documents ---

    fn navigated(&self, place: &Place, frame: &Value) {
        let origin = frame["securityOrigin"].as_str().unwrap_or_default();
        if !is_nameless(origin) {
            self.host.origins.add(origin);
        }
        if !frame["parentId"].is_null() {
            return;
        }
        let failed_url = frame["unreachableUrl"].as_str().filter(|u| !u.is_empty());
        let mut url = frame["url"].as_str().unwrap_or_default().to_owned();
        url += frame["urlFragment"].as_str().unwrap_or_default();
        let (then, why) = {
            let mut state = self.state.lock();
            // The empty document with which each window begins. It can come late, when the embedder wants another one already.
            if url == "about:blank" && state.entries.is_empty() && state.pending.as_deref() != Some(&*url) {
                return;
            }
            let entry = state.trips.entry.take();
            let is_reload = entry.is_some() && state.entries.get(state.current).map(|(id, _)| *id) == entry;
            if let Some(trip) = state.trips.arrived(failed_url.unwrap_or(&url)) {
                state.arriving = trip.document;
            }
            // The embedder may have ordered another document already, and the browser may be on its way to that.
            let is_last = state.trips.is_empty()
                && state.started.as_deref().is_none_or(|started| Some(started) == frame["loaderId"].as_str());
            if is_last {
                state.nothing_waits();
            }
            state.refused.clear();
            url = state.memory.known(&url).into_owned();
            state.arrived = Some((state.form.take(), state.arriving.take()));
            if let Some(failed) = failed_url {
                failed.clone_into(&mut url);
            }
            state.url.clone_from(&url);
            (state.is_error, state.title) = (failed_url.is_some(), None);
            (state.was_visible, state.scroll, state.is_loading) = (false, (0, 0), true);
            let visited = Event::Visited { url: url.clone(), is_reload };
            let started = Event::Started { url: url.clone() };
            let then =
                if state.is_error { vec![visited] } else { vec![started, visited, Event::Progress(30)] };
            let why = state.is_error.then(|| std::mem::take(&mut state.error));
            // Words for this page would come into the next one.
            (then, why.filter(|_| is_last))
        };
        self.hold(then);
        self.greet_document(place);
        self.tell_certificate(place, &url);
        // The browser would go on with pictures of the page before, if it was told to send some while it changed the pages.
        self.cast(place);
        if let Some(why) = why {
            let html = error_page(&url, &why);
            let params = json!({ "frameId": place.target, "html": html });
            place.send("Page.setDocumentContent", params);
        }
    }

    fn finished(&self, place: &Place) {
        let url = {
            let mut state = self.state.lock();
            if state.is_greeting {
                // What the document tells about itself comes before its end.
                state.ends_early = true;
                return;
            }
            state.requests.retain(|_, r| !r.is_main_frame);
            if !std::mem::take(&mut state.is_loading) || state.is_error {
                return;
            }
            state.url.clone()
        };
        self.became_visible();
        self.want_picture();
        self.emit(Event::Progress(100));
        self.emit(Event::Finished { url });
        // The title came after the entry in the history was made.
        self.read_history(place, Vec::new());
    }

    /// The end of a load that brought no document: it was stopped, or the server had nothing to show. The embedder may want
    /// something else by now, and then nobody waits for this one.
    pub(super) fn gave_up(&self, url: &str) {
        {
            let mut state = self.state.lock();
            if state.pending.as_deref() != Some(url) {
                return;
            }
            state.nothing_waits();
        }
        self.emit(Event::Progress(100));
        self.emit(Event::Finished { url: self.known(url) });
    }

    fn became_visible(&self) {
        let url = {
            let mut state = self.state.lock();
            if std::mem::replace(&mut state.was_visible, true) {
                return;
            }
            state.url.clone()
        };
        self.want_picture();
        self.emit(Event::Visible { url });
    }

    /// Reports that the main document could not be loaded, in the order of a phone.
    pub(super) fn navigation_failed(&self, url: &str, text: &str) {
        let text = &self.words_for(url, text);
        let error = error_of(text);
        if error == LoadError::Aborted {
            return self.gave_up(url);
        }
        let url = &*self.known(url);
        {
            let mut state = self.state.lock();
            state.is_loading = false;
            state.nothing_waits();
            // The event of the network may have told it already.
            if state.is_error && state.url == url {
                return;
            }
            state.is_error = true;
            text.clone_into(&mut state.error);
            url.clone_into(&mut state.url);
        }
        let request = Request {
            url: url.to_owned(),
            method: "GET".into(),
            is_main_frame: true,
            is_document: true,
            ..Request::default()
        };
        self.emit(Event::Started { url: url.to_owned() });
        self.emit(Event::Error { request, error, text: text.to_owned() });
        self.emit(Event::Progress(100));
        self.emit(Event::Finished { url: url.to_owned() });
    }

    /// The browser tells about an address that is not for it, such as `mailto:`. The scripts in the page stop most of them.
    fn wants_to_go(&self, value: &Value, is_main: bool) {
        let url = value["url"].as_str().unwrap_or_default().to_owned();
        let known = ["about", "data", "blob", "javascript", "chrome-error", "filesystem"];
        let kind = scheme(&url);
        let is_shown = can_navigate(&url) && kind.as_deref() != Some("content");
        if is_shown || kind.is_none_or(|k| known.contains(&k.as_str())) {
            return;
        }
        self.wants_to_leave(url, value["reason"].as_str() == Some("anchorClick"), is_main, false);
        // Some of these come before the page stops them.
        let me = self.me.clone();
        self.host.later.run_at(Instant::now() + SAME, move || {
            let Some(me) = me.upgrade().filter(|me| !me.is_closed()) else { return };
            let is_open = me.state.lock().left.take_if(|left| !left.is_stopped).is_some();
            if is_open {
                let text = "the browser asks if it may start another program, and the page gets no touch until it is \
                            loaded again. Frames without an origin cannot prevent it";
                me.client.event(Event::Note(text.into()));
            }
        });
    }

    /// Asks the embedder about an address that is not for the browser. Some of them are told by the browser and by the page.
    pub(super) fn wants_to_leave(
        &self,
        url: String,
        has_gesture: bool,
        is_main_frame: bool,
        is_stopped: bool,
    ) {
        let now = Instant::now();
        {
            let left = &mut self.state.lock().left;
            if let Some(old) = left
                && old.url == url
                && now < old.at + SAME
            {
                old.is_stopped |= is_stopped;
                return;
            }
            *left = Some(Left { url: url.clone(), at: now, is_stopped });
        }
        let request = Request {
            url,
            method: "GET".into(),
            is_main_frame,
            is_document: true,
            has_gesture,
            ..Request::default()
        };
        self.leave_to_embedder(request);
    }

    pub(super) fn leave_to_embedder(&self, request: Request) {
        let me = self.me.clone();
        let (url, is_main) = (request.url.clone(), request.is_main_frame);
        let reply = Box::new(move |is_taken| {
            let Some(me) = me.upgrade().filter(|_| !is_taken && is_main) else { return };
            if scheme(&url).as_deref() == Some("content") {
                let own = Own::Url { headers: Vec::new() };
                return me.when_there(move |me, place| me.navigate(place, &url, own, None));
            }
            me.navigation_failed(&url, "net::ERR_UNKNOWN_URL_SCHEME");
        });
        self.client.takes_over(request, reply);
    }

    fn console(&self, value: &Value) {
        let level = match value["type"].as_str().unwrap_or_default() {
            "error" | "assert" => ConsoleLevel::Error,
            "warning" => ConsoleLevel::Warning,
            "debug" => ConsoleLevel::Tip,
            _ => ConsoleLevel::Log,
        };
        let one = |v: &Value| match &v["value"] {
            Value::String(text) => text.clone(),
            Value::Null => {
                let named = v["description"].as_str().or(v["unserializableValue"].as_str());
                match (v["type"].as_str(), v["subtype"].as_str()) {
                    (_, Some("null")) => "null".into(),
                    (Some("undefined"), _) => "undefined".into(),
                    // As a script writes an object as text.
                    (Some("object"), None) => "[object Object]".into(),
                    _ => named.unwrap_or_default().to_owned(),
                }
            }
            other => other.to_string(),
        };
        let words: Vec<String> = value["args"].as_array().into_iter().flatten().map(one).collect();
        let caller = &value["stackTrace"]["callFrames"][0];
        self.emit(Event::Console {
            level,
            text: words.join(" "),
            source: self.known(caller["url"].as_str().unwrap_or_default()),
            line: caller["lineNumber"].as_u64().unwrap_or_default() as u32 + 1,
        });
    }

    pub(super) fn find_with(&self, script: String) {
        let me = self.me.clone();
        self.ask_in_turn(script, move |found| {
            let number = |i: usize| found[i].as_u64().unwrap_or_default() as u32;
            if let Some(me) = me.upgrade() {
                me.emit(Event::Found { current: number(0), count: number(1), is_done: true });
            }
        });
    }
}
