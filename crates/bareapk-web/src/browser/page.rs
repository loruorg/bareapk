//! A page in the browser: what the embedder orders. What the browser reports is in `events.rs`.

mod orders;
mod sight;
mod watch;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_gfx::bitmap::Bitmap;
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::calls::Calls;
use super::cdp::{ENDED, Outcome};
use super::content;
use super::events::Held;
use super::flow::{self, Flow, Questions, Step};
use super::input::Inputs;
use super::late::Late;
use super::memory::Memory;
use super::phone;
use super::rest::{Release, Rest};
use super::second::Order;
use super::setup::css_size;
use super::trips::{Document, Form, Own, Trips};
use super::{Host, Link, Target, twins};
use crate::page::*;
use watch::Watch;

/// The world of `agent.js`.
pub(super) const WORLD: &str = "bareapk";
/// Numbers of ports that answer a message to a listener. Those of pages and embedders are lower.
const ANSWERS: u64 = 1 << 60;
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

#[derive(Default)]
pub(super) struct Channels {
    /// The other end of each port of the embedder.
    pub peers: HashMap<u64, u64>,
    /// Ends that a page has.
    pub moved: HashSet<u64>,
    /// Ports that answer a listener: the context of the script and the listener.
    pub answers: HashMap<u64, (i64, u64)>,
}

/// An address for another program, to which a page wants to go.
pub(super) struct Left {
    pub url: String,
    pub at: Instant,
    /// The browser does not know of it.
    pub is_stopped: bool,
}

#[derive(Default)]
pub(super) struct State {
    pub place: Option<Place>,
    pub settings: Settings,
    pub size: Size,
    /// How often the browser has heard of a size.
    pub sizes: u32,
    /// Pictures of another size that came since this one is wanted.
    pub old_sizes: u32,
    pub sight: Sight,
    pub motion: Motion,
    /// Somebody has allowed the page to know where the phone is.
    pub knows_location: bool,
    /// What the browser has heard of it.
    pub told_motion: Option<Motion>,
    /// Whether the view has the focus, if somebody has told.
    pub focus: Option<bool>,
    /// The browser treats the page as the one that has the keys, as it has heard last.
    pub has_focus: bool,
    /// The window of the browser in which the page is, once somebody has asked.
    pub own_window: Option<i64>,
    pub objects: BTreeMap<String, (u64, Vec<String>)>,
    pub scripts: BTreeMap<u64, (String, Vec<String>)>,
    pub listeners: BTreeMap<String, (u64, Vec<String>)>,
    /// Names that the browser gave the scripts for new documents.
    pub installed: Vec<String>,
    /// The name by which scripts of the embedder reach `objects.js`.
    pub key: String,
    pub trips: Trips,
    /// The name of the last load of a document that the browser has begun. Older browsers do not tell it.
    pub started: Option<String>,
    /// A document from memory that is on its way.
    pub arriving: Option<Document>,
    /// Documents from memory, by their entry in the history.
    pub documents: HashMap<i64, Document>,
    /// Those of them that have no address.
    pub memory: Memory,
    /// The entry of the empty page with which each window begins.
    pub first_entry: Option<i64>,
    /// Forms that would be sent again with their entries in the history.
    pub forms: HashMap<i64, Form>,
    /// The one that is sent for the document on its way.
    pub form: Option<Form>,
    /// Both for the document that has come, until its entry in the history is known.
    pub arrived: Option<(Option<Form>, Option<Document>)>,
    pub entries: Vec<(i64, Entry)>,
    pub current: usize,
    /// Address of the document as the embedder sees it.
    pub url: String,
    /// What the document calls itself, until its entry in the history has come.
    pub title: Option<String>,
    pub is_error: bool,
    /// Why, in the words of the browser, until the page that says so is there.
    pub error: String,
    /// The document that is there has not finished.
    pub is_loading: bool,
    /// Addresses that were refused here, and the name of the error.
    pub refused: HashMap<String, &'static str>,
    /// Pictures that the settings did not allow.
    pub kept_back: HashSet<String>,
    /// The last address that was not for the browser.
    pub left: Option<Left>,
    /// Address of a document that is on its way.
    pub pending: Option<String>,
    /// The order of the embedder for it.
    pub order: Option<Order>,
    pub was_visible: bool,
    pub requests: HashMap<String, Request>,
    /// Contexts of `agent.js` and of the page in the main frame.
    pub agent: Option<i64>,
    pub main: Option<i64>,
    /// Those of the pages in all frames.
    pub worlds: HashSet<i64>,
    pub channels: Channels,
    pub calls: Calls,
    pub inputs: Inputs,
    /// How many scripts of the embedder the page has not finished, and who waits for the last one.
    pub unfinished: u32,
    pub when_finished: Option<Sender<()>>,
    /// A dialog of the page is open, and its script waits for the answer.
    pub has_dialog: bool,
    /// Events wait until the scripts for a new document have run.
    pub is_greeting: bool,
    /// The document has finished before they had.
    pub ends_early: bool,
    /// Events that wait for the history, so that the embedder sees both together.
    pub held: Option<VecDeque<Held>>,
    /// Address and gesture of a window that is about to open.
    pub window: Option<(String, bool)>,
    /// Headers of the last document that is no page, for its download.
    pub download: Option<(String, Headers)>,
    /// Where the visible part begins, in pixels.
    pub scroll: (i32, i32),
    pub flow: Flow,
    /// The app has not drawn the last picture of a cursor.
    pub is_held_back: bool,
    late: Late,
    rest: Rest,
    watch: Watch,
    streams: Streams,
    asked: Questions,
    drawn: Vec<Reply<()>>,
    /// When the last answer to such a question has come, and when that one was asked.
    answered: Option<Instant>,
    sure: Option<Instant>,
    /// When the page has told its parts the last time. Its picture can be older.
    pub told: Option<Instant>,
    /// Who waits for a picture that is newer than this.
    behind: Vec<(Instant, Sender<()>)>,
}

/// The streams of pictures that a page has had. A picture of the last one can come after the next one has begun: an unsharp one
/// over a sharp one, for example.
#[derive(Default)]
struct Streams {
    newest: i64,
    /// The last one before the present one, and when that began.
    before: Option<(i64, Instant)>,
}

impl Streams {
    fn starts(&mut self, now: Instant) {
        self.before = Some((self.newest, now));
    }

    fn is_old(&mut self, number: i64, now: Instant) -> bool {
        /// Longer than a picture is on its way. A browser could also give each stream the same number.
        const LATEST: Duration = Duration::from_secs(2);
        self.newest = self.newest.max(number);
        self.before.is_some_and(|(last, start)| number <= last && now < start + LATEST)
    }
}

impl State {
    pub fn is_seen(&self) -> bool {
        self.sight == Sight::Seen
    }

    /// One unit of the page in pixels. By so much, two pictures of the same page can differ in their size.
    pub fn edge(&self) -> u32 {
        self.size.density.ceil() as u32
    }

    /// No picture comes any more.
    pub fn forget_waiting(&mut self) {
        self.behind.clear();
    }
}

pub(crate) struct Core {
    pub(super) host: Arc<Host>,
    pub(super) client: Arc<dyn Client>,
    pub(super) state: Mutex<State>,
    /// Held by whoever sends a size or asks for a picture, because their order decides which size the browser keeps.
    pub(super) sending: Mutex<()>,
    pub(super) picture: Mutex<Picture>,
    is_closed: AtomicBool,
    pub(super) me: Weak<Core>,
}

impl Core {
    pub fn new(host: Weak<Host>, client: Arc<dyn Client>) -> Arc<Self> {
        let host = host.upgrade().expect("the caller has the host");
        Arc::new_cyclic(|me: &Weak<Self>| {
            let mut state = State::default();
            let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let seed = time.map_or(0, |t| t.as_nanos() as u64) ^ me.as_ptr() as u64;
            state.key = format!("_{:x}", seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            Self {
                host,
                client,
                state: Mutex::new(state),
                sending: Mutex::new(()),
                picture: Mutex::new(Picture::None),
                is_closed: AtomicBool::new(false),
                me: me.clone(),
            }
        })
    }

    pub(super) fn is_closed(&self) -> bool {
        self.is_closed.load(Ordering::Acquire)
    }

    /// Its size, and whether somebody can see it.
    pub(super) fn look(&self) -> (Size, bool) {
        let state = self.state.lock();
        (state.size, state.is_seen())
    }

    pub(super) fn has_target(&self, target: &str) -> bool {
        self.state.lock().place.as_ref().is_some_and(|p| p.target == target)
    }

    /// Runs work that needs the browser, which starts if necessary.
    fn need(&self, work: impl FnOnce(&Core, &Place) + Send + 'static) {
        let me = self.me.clone();
        self.host.run(move |host| {
            let Some(me) = me.upgrade().filter(|me| !me.is_closed()) else { return };
            let place = me.enter(host).or_else(|text| {
                // Without memory a browser can end before it has begun.
                if host.link().is_some() || host.is_over() {
                    return Err(text);
                }
                me.client.event(Event::Note(format!("{text}, so it starts again")));
                me.enter(host)
            });
            match place {
                Ok(place) => work(&me, &place),
                Err(_) if host.is_over() => {}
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
        if let Some(agent) = &self.state.lock().settings.user_agent {
            host.name(agent);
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
        place.link.add_page(&place.session, self.me.clone());
        {
            let mut state = self.state.lock();
            state.place = Some(place.clone());
            state.installed.clear();
            (state.agent, state.main, state.first_entry) = (None, None, None);
            state.worlds.clear();
            state.knows_location = false;
            (state.flow, state.late) = (Flow::default(), Late::default());
            (state.rest, state.watch) = (Rest::default(), Watch::default());
            (state.answered, state.sure, state.streams) = (None, None, Streams::default());
            (state.asked, state.has_dialog) = (Questions::default(), false);
            (state.has_focus, state.own_window) = (true, None);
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
        place.send("Target.setAutoAttach", phone::attach_workers());
        self.install_scripts(place);
        self.apply_settings(place);
        self.apply_size(place);
        self.apply_sight(place);
        self.open_sensors(place);
        // The page waits until everything above is in force.
        let _ = place.call("Runtime.runIfWaitingForDebugger", json!({}));
        self.knock(place);
        if let Ok(history) = place.call("Page.getNavigationHistory", json!({})) {
            let first = &history["entries"][0];
            if first["url"].as_str().is_none_or(|url| url.is_empty() || url == "about:blank") {
                self.state.lock().first_entry = first["id"].as_i64();
            }
        }
    }

    // --- Pictures ---

    /// Lets the browser send pictures, or stops them.
    pub(super) fn cast(&self, place: &Place) {
        let is_on = {
            let mut state = self.state.lock();
            state.streams.starts(Instant::now());
            state.is_seen() && state.size.width > 0
        };
        place.send("Page.stopScreencast", json!({}));
        if is_on {
            place.send("Page.startScreencast", self.form());
            self.want_picture();
        }
    }

    /// Makes sure that a picture of the present state comes, also when nothing on the page moves.
    pub(super) fn want_picture(&self) {
        self.want(|flow, now| Some(flow.want(now)));
    }

    fn want(&self, wish: impl FnOnce(&mut Flow, Instant) -> Option<Instant>) {
        let (link, due) = {
            let mut state = self.state.lock();
            if !state.is_seen() || state.size.width == 0 {
                return;
            }
            (state.place.as_ref().map(|p| p.link.clone()), wish(&mut state.flow, Instant::now()))
        };
        if let (Some(link), Some(due)) = (link, due) {
            link.decoder.look_at(self.me.clone(), due);
        }
    }

    /// Asks for one picture.
    fn capture(&self, place: &Place) {
        let (me, link, asked) = (self.me.clone(), place.link.clone(), Instant::now());
        // The number of sizes must be that of the orders before the question.
        let _sending = self.sending.lock();
        let sizes = {
            let mut state = self.state.lock();
            // A closed window shows nothing, and its page would draw for this question until somebody opens it again.
            if state.sight == Sight::Hidden {
                return;
            }
            state.asked.begins(asked);
            state.sizes
        };
        let params = json!({ "format": "png", "optimizeForSpeed": true });
        place.ask("Page.captureScreenshot", params, move |outcome| {
            let Some(page) = me.upgrade() else { return };
            let (at, is_set_back, is_hidden) = {
                let mut state = page.state.lock();
                state.asked.is_told(asked);
                (state.scroll, state.sizes != sizes, state.sight == Sight::Hidden)
            };
            if is_hidden {
                page.hide_again();
            }
            // The browser changes the size for the picture, and then it sets back the one from before the question.
            if is_set_back {
                page.when_there(|me, place| {
                    me.apply_size(place);
                    me.cast(place);
                });
            }
            let file = outcome.ok().and_then(|mut o| match o["data"].take() {
                Value::String(file) => Some(file),
                _ => None,
            });
            match file {
                Some(file) => {
                    link.decoder.add(super::frames::Packed { page: me, file, at, taken: asked, number: None })
                }
                None => {
                    page.state.lock().asked.ends(asked);
                    page.want(Flow::want_again);
                }
            }
        });
    }

    /// Takes a picture from the thread that unpacks them.
    pub(super) fn show(&self, bitmap: Option<Bitmap>, at: (i32, i32), taken: Instant, number: Option<i64>) {
        let is_same = bitmap.as_ref().is_some_and(|new| self.shows(new, at));
        let is_blink = !is_same && bitmap.as_ref().is_some_and(|new| self.is_blink(new, at, taken));
        if !is_same && bitmap.is_some() {
            self.state.lock().flow.differs(taken);
        }
        // The browser cannot always give a picture.
        let (now, is_answer) = (Instant::now(), number.is_none() && bitmap.is_some());
        let (place, turns, is_newest, is_awaited) = {
            let mut state = self.state.lock();
            if number.is_none() {
                state.asked.ends(taken);
            }
            let Some(place) = state.place.clone() else { return };
            let is_newest = state.flow.is_newest(taken);
            if is_answer {
                let is_awaited = state.behind.iter().any(|(since, _)| *since <= taken);
                state.flow.answered(taken);
                state.answered = Some(now);
                (place, false, is_newest, is_awaited)
            } else {
                let is_late = number.is_some_and(|number| state.streams.is_old(number, now));
                // One from before the answer can be older than it, whatever its time says.
                let is_newest = is_newest && !is_late && state.answered.is_none_or(|at| taken > at);
                let is_new = !is_same && !flow::is_echo(taken, state.asked.newest, state.answered);
                let counts = number.is_some() && !is_late;
                let release = number.map(|stream| match is_late {
                    true => Release { stream, answers: 1, looks: false },
                    false => state.rest.came(stream, is_same, now),
                });
                let is_rest = is_blink || state.rest.is_on();
                if counts && is_rest {
                    state.flow.blinked(taken, now);
                }
                let turns = counts && !is_rest && state.flow.came(taken, now, is_new);
                drop(state);
                if let Some(release) = release {
                    self.release(&place, &release);
                }
                (place, turns, is_newest, false)
            }
        };
        if turns {
            self.cast(&place);
        }
        match bitmap {
            Some(bitmap) if is_same && !is_answer && self.has_old_size(&bitmap) => {
                self.want(Flow::want_again);
            }
            // The app has nothing to draw then.
            Some(_) if is_same => {
                let mut state = self.state.lock();
                state.flow.is_right();
                if is_answer {
                    state.late.confirm();
                    state.sure = Some(taken);
                }
            }
            // Somebody waits for what an answer certainly shows, also when another picture may be newer.
            Some(bitmap) if is_newest || is_awaited => {
                let is_old_size = !is_answer && self.has_old_size(&bitmap);
                *self.picture.lock() = Picture::Pixels { bitmap, x: at.0, y: at.1 };
                self.redraw(is_blink);
                {
                    let mut state = self.state.lock();
                    if is_answer {
                        state.sure = Some(taken);
                    }
                    if is_answer && is_newest {
                        state.late.confirm();
                    } else {
                        state.late.doubt(now, !is_blink);
                    }
                }
                if is_old_size || is_answer && !is_newest {
                    self.want(Flow::want_again);
                }
            }
            // Only another look says which of the two is the present one.
            Some(_) => {
                self.state.lock().late.doubt(now, is_answer);
                if is_answer {
                    self.want(Flow::want_again);
                }
                return;
            }
            None => self.state.lock().flow.is_right(),
        }
        let (waiting, behind) = {
            let mut state = self.state.lock();
            let behind: Vec<_> =
                state.behind.extract_if(.., |(since, _)| is_answer && *since <= taken).collect();
            (std::mem::take(&mut state.drawn), behind)
        };
        waiting.into_iter().for_each(|reply| reply(()));
        for (_, tell) in behind {
            // Whoever waited may have given up.
            let _ = tell.send(());
        }
    }

    /// Lets the browser send more pictures.
    fn release(&self, place: &Place, release: &Release) {
        for _ in 0..release.answers {
            place.send("Page.screencastFrameAck", json!({ "sessionId": release.stream }));
        }
        self.follow_rest(place);
        if release.looks {
            self.want_picture();
        }
    }

    /// The page can look different from now on.
    pub(super) fn wake(&self, place: &Place) {
        let release = self.state.lock().rest.end();
        self.release(place, &release);
    }

    /// Tells when the picture is as new as what the page has told about its parts. False if it is already.
    pub(super) fn catch_up(&self, tell: Sender<()>) -> bool {
        let place = {
            let mut state = self.state.lock();
            let is_shown = state.told.is_none_or(|told| state.sure.is_some_and(|sure| sure > told));
            if is_shown || !state.is_seen() || state.size.width == 0 {
                return false;
            }
            let Some(place) = state.place.clone() else { return false };
            let now = Instant::now();
            state.behind.push((now, tell));
            state.flow.asks(now);
            place
        };
        self.capture(&place);
        true
    }

    /// Whether a picture is on its way that the page needs.
    pub(super) fn is_drawing(&self) -> bool {
        /// A browser that takes longer for a picture may never have one.
        const LONGEST: Duration = Duration::from_secs(5);
        let state = self.state.lock();
        let is_open = |at: Instant| at.elapsed() < LONGEST && !state.flow.rests_since(at);
        let is_asked = state.asked.open().is_some_and(is_open);
        state.is_seen() && state.size.width > 0 && (state.flow.is_awaited() || is_asked)
    }

    /// What the page knows of its pictures, for the message of a failed test.
    pub(super) fn describe(&self) -> String {
        let shown = match &*self.picture.lock() {
            Picture::Pixels { bitmap, x, y } => format!("{}x{} at {x},{y}", bitmap.width(), bitmap.height()),
            _ => "none".into(),
        };
        let state = self.state.lock();
        let State { flow, asked, answered, late, rest, sizes, old_sizes, .. } = &*state;
        format!(
            "shows {shown}, {sizes} sizes, {old_sizes} old, {flow:?}, {asked:?}, answered {answered:?}, {late:?}, {rest:?}"
        )
    }

    /// Whether a picture that came by itself is from before a new size. The browser does not always send another one.
    fn has_old_size(&self, bitmap: &Bitmap) -> bool {
        /// So often after one change, in case that a browser never sends the right size.
        const TRIES: u32 = 5;
        let mut state = self.state.lock();
        let size = state.size;
        // Parts of a pixel of the page count as one.
        let more = size.density.ceil() as u32 + 1;
        let fits = |own: u32, wanted: u32| own + 2 >= wanted && own <= wanted + more;
        if state.old_sizes >= TRIES || fits(bitmap.width(), size.width) && fits(bitmap.height(), size.height)
        {
            return false;
        }
        state.old_sizes += 1;
        true
    }

    /// Whether this is the picture that shows, at this place of the document.
    fn shows(&self, bitmap: &Bitmap, at: (i32, i32)) -> bool {
        let (size, edge) = {
            let state = self.state.lock();
            (state.size, state.edge())
        };
        let picture = self.picture.lock();
        let Picture::Pixels { bitmap: shown, x, y } = &*picture else { return false };
        if at != (*x, *y) {
            return false;
        }
        // After a small change of the size, the one that shows can be too small for the view.
        let lacks = |own: u32, new: u32, wanted: u32| own < wanted && own < new;
        let is_short = lacks(shown.width(), bitmap.width(), size.width)
            || lacks(shown.height(), bitmap.height(), size.height);
        !is_short && twins::are_same(shown, bitmap, edge)
    }

    /// Looks after the pictures of the page: one that is wanted and did not come is asked for, and a page that is still after
    /// a movement gets a sharp one again. Gives the time for the next look, or None if everything is as it should be.
    pub(super) fn settle_picture(&self) -> Option<Instant> {
        let (place, rest, release) = {
            let mut state = self.state.lock();
            let (rest, release) = state.rest.next(Instant::now());
            (state.place.clone()?, rest, release)
        };
        self.release(&place, &release);
        let flow = self.settle_flow(&place);
        rest.into_iter().chain(flow).min()
    }

    fn settle_flow(&self, place: &Place) -> Option<Instant> {
        let step = self.state.lock().flow.next(Instant::now());
        match step {
            Step::Wait(until) => return Some(until),
            Step::Ask => {
                self.capture(place);
                return self.settle_flow(place);
            }
            Step::Start => self.cast(place),
            Step::Nothing => return self.look_late(place),
        }
        None
    }

    fn look_late(&self, place: &Place) -> Option<Instant> {
        let step = {
            let mut state = self.state.lock();
            // Nobody sees it, and the browser does not draw it.
            if !state.is_seen() {
                return None;
            }
            state.late.next(Instant::now())
        };
        match step {
            Step::Wait(until) => Some(until),
            Step::Ask => {
                self.capture(place);
                self.look_late(place)
            }
            Step::Start | Step::Nothing => None,
        }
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
            let mut params = json!({ "expression": format!("globalThis.{key}?.{call}"), "silent": true });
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
    pub(super) fn navigate(&self, place: &Place, url: &str, own: Own, document: Option<Document>) {
        self.finish_scripts();
        let number = {
            let mut state = self.state.lock();
            state.pending = Some(url.to_owned());
            state.trips.entry = None;
            state.trips.add(url, own, document)
        };
        self.emit(Event::Progress(10));
        let (me, target) = (self.me.clone(), url.to_owned());
        let params = json!({ "url": content::to_browser(url), "transitionType": "typed" });
        // Nothing waits for the answer, because a server can be slow.
        place.ask("Page.navigate", params, move |outcome| {
            let Some(me) = me.upgrade() else { return };
            let given_up = outcome.as_ref().ok().filter(|answer| !answer["errorText"].is_null());
            let name = given_up.and_then(|answer| answer["loaderId"].as_str());
            let is_last = me.state.lock().trips.finish(number, name);
            match outcome {
                Ok(answer) if answer["errorText"].is_null() => {}
                // Another order has taken its place.
                _ if !is_last => {}
                // Errors of the network are also reported as events.
                Ok(answer) => {
                    me.navigation_failed(&target, answer["errorText"].as_str().unwrap_or_default());
                }
                Err(text) if text == ENDED => me.lost_browser(&target),
                Err(text) => me.navigation_failed(&target, &format!("net::ERR_INVALID_URL ({text})")),
            }
        });
    }

    pub(super) fn go_to_entry(&self, place: &Place, id: i64) {
        self.finish_scripts();
        self.go_or_load(id, Own::Entry(id));
        place.send("Page.navigateToHistoryEntry", json!({ "entryId": id }));
    }

    /// Notes that an entry of the history comes, for the first time or again.
    pub(super) fn go_or_load(&self, id: i64, own: Own) {
        let mut state = self.state.lock();
        let url = state.entries.iter().find(|(entry, _)| *entry == id).map(|(_, e)| e.url.clone());
        state.trips.entry = Some(id);
        // Another browser does not have this entry.
        state.order = None;
        state.trips.add(&url.unwrap_or_default(), own, None);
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
        self.leave_window(place);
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
            // Both can be in one window of the browser, which shows only one of them.
            let own = self.state.lock().place.clone();
            if let Some(own) = own {
                self.find_window(&own);
            }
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
                me.need(move |me, place| me.navigate(place, &url, Own::Url { headers: Vec::new() }, None));
            }
        });
        self.client.takes_over(request, reply);
    }
}

/// Whether the browser itself can go to an address, perhaps with a document that it gets from here.
pub(super) fn can_navigate(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default().to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "file" | "content")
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
