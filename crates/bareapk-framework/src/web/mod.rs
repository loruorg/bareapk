//! `android.webkit`: the classes behind `WebView`. On a phone they come from a package of their own. Here they are made at
//! run time, and the pages are those of `bareapk-web`.

mod background;
mod callbacks;
mod delegate;
mod door;
mod editing;
mod factory;
mod history;
mod keys;
mod messages;
mod motion;
mod nodes;
mod objects;
mod phone;
mod place;
mod ports;
mod printing;
mod questions;
mod requests;
mod screen;
mod selecting;
mod settings;
mod stores;
mod support;
mod trust;
mod view;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_control::{LogLevel, Need, Network};
use bareapk_os::NetworkPolicy;
use bareapk_vm::{Env, Ref, Registry, Thrown, Vm};
pub(crate) use bareapk_web::browser::hold as hold_browser;
use bareapk_web::browser::{Host, Options, installed};
use bareapk_web::cookies::Jar;
use bareapk_web::page::Phone;
use bareapk_web::small::Platform;
use bareapk_web::switch::Engines;
use parking_lot::Mutex;
use place::Place;
pub use place::browser_folders;
pub(crate) use place::erase;

use crate::device::State;
use crate::natives::os::looper::{self, Looper};
use crate::session::Session;
use crate::worker::Worker;

/// The version that a page sees when no browser tells its own.
const VERSION: &str = "113.0.5672.136";
const TIME_ZONE: &str = "persist.sys.timezone";

/// What all web views of a process share.
pub(crate) struct Web {
    vm: Weak<Vm>,
    pub host: Arc<Host>,
    pub engines: Arc<Engines>,
    pub session: Arc<Session>,
    place: Arc<Place>,
    views: Mutex<Vec<Weak<view::View>>>,
    /// The name for servers that a page has without one of the app.
    agent: OnceLock<String>,
    /// Hears how the phone moves, from the first view on.
    ear: OnceLock<Arc<motion::Ear>>,
    /// What pages hear of the processor and the memory.
    platform: String,
    memory: u64,
    /// Answers requests of pages, one after the other as on a phone.
    pub requests: Worker,
    /// The thread for methods that scripts call. It has a queue for messages as on a phone, because plugins make handlers there.
    pub bridge: OnceLock<Arc<Looper>>,
    pub stores: stores::Stores,
    /// Why pages need a browser that is not there, as far as somebody has heard it.
    reasons: Mutex<HashSet<String>>,
    /// Where tools reach the pages.
    door: door::Door,
}

#[derive(Default)]
struct Slot {
    web: OnceLock<Arc<Web>>,
    /// What the app has said about tools for developers before its first page.
    is_debugged: Mutex<Option<bool>>,
}

/// The pages of this process, which begin with the first call. It fails when another process has the folder for them.
fn web(env: &Env) -> Result<Arc<Web>, Thrown> {
    let slot = env.vm().extension::<Slot>();
    if let Some(web) = slot.web.get() {
        return Ok(web.clone());
    }
    let place = Place::take(env, &crate::session::session(env))?;
    let start = || {
        let web = Arc::new(Web::new(env, place, *slot.is_debugged.lock()));
        door::follow(&web, env.vm().os());
        let (host, place) = (web.host.clone(), web.place.clone());
        // The browser writes into the profile, so it must be gone before anybody hears of the end.
        web.session.at_end(move || leave(&host, &place));
        web
    };
    let web = slot.web.get_or_init(start).clone();
    // The network can have changed while this was made.
    if let Err(e) = network_changed(env.vm()) {
        web.session.log_error("chromium", &format!("pages have no network: {e}"));
    }
    Ok(web)
}

/// Ends the pages of a process whose runtime goes on.
pub(crate) fn end(vm: &Vm) {
    if let Some(web) = vm.extension::<Slot>().web.get() {
        leave(&web.host, &web.place);
    }
}

/// Nothing of the pages writes into their folder after this.
fn leave(host: &Host, place: &Place) {
    host.end();
    place.free();
}

/// The version of the engine, as the package of a phone would have it. This needs no page and no folder for pages.
fn version(env: &Env) -> Result<String, Thrown> {
    if let Some(web) = env.vm().extension::<Slot>().web.get() {
        return Ok(web.version());
    }
    let session = crate::session::session(env);
    let folder = place::of_browser(&place::known(env, &session)?);
    Ok(env.blocking(|| version_in(&session, &folder)))
}

/// The same for the browser that the pages of a folder would have.
fn version_in(session: &Session, folder: &Path) -> String {
    #[derive(Default)]
    struct Known(OnceLock<String>);
    if let Some(given) = session.device.phone().web.browser_version.clone() {
        return given;
    }
    let known = session.state::<Known>();
    let find = || installed(folder, None, session.options.browser.as_deref())?.version;
    known.0.get_or_init(|| find().unwrap_or_else(|| VERSION.into())).clone()
}

/// The version of the package that has the web view of a phone, as a name and a number. The first look for the browser takes time.
pub(crate) fn package_version(session: &Session) -> (String, i32) {
    let version = version_in(session, &place::of_browser(&place::usual(session)));
    let code = factory::code_of(&version);
    (version, code)
}

/// Opens the pages of this process to tools for developers.
fn set_debugging(vm: &Vm, is_on: bool) {
    let slot = vm.extension::<Slot>();
    *slot.is_debugged.lock() = Some(is_on);
    if let Some(web) = slot.web.get() {
        web.host.set_debugging(is_on);
        door::follow(web, vm.os());
    }
}

/// Waits until the pages show what they have told about their parts. True if there was something to wait for.
pub(crate) fn wait_for_pictures(vm: &Vm) -> bool {
    /// A page that draws nothing for so long shows what it has.
    const PATIENCE: Duration = Duration::from_secs(5);
    vm.extension::<Slot>().web.get().is_some_and(|web| web.host.wait_for_pictures(PATIENCE))
}

/// Whether a picture of a page is on its way.
pub(crate) fn is_drawing(vm: &Vm) -> bool {
    vm.extension::<Slot>().web.get().is_some_and(|web| web.host.is_drawing())
}

/// The pages stand still, as the app does.
pub(crate) fn pause(vm: &Vm) {
    if let Some(web) = vm.extension::<Slot>().web.get() {
        web.host.pause();
    }
}

pub(crate) fn resume(vm: &Vm) {
    if let Some(web) = vm.extension::<Slot>().web.get() {
        web.host.resume();
    }
}

/// Keeps the cursors in the fields of pages as they are until the answer is dropped.
pub(crate) fn hold_cursors(vm: &Vm) -> Option<bareapk_web::browser::StillCursors> {
    vm.extension::<Slot>().web.get().map(|web| web.host.hold_cursors())
}

/// The proxy for pages, and whether they have no network at all.
fn way_out(session: &Session) -> (Option<String>, bool) {
    // Each request of a page is looked at, but workers in the background have their own way.
    // A phone without a connection has none for its pages either.
    let is_offline = !session.app.has_permission("android.permission.INTERNET")
        || session.os.network_policy() == NetworkPolicy::Off;
    match session.network() {
        Network::Host => (None, is_offline),
        Network::Off => (None, true),
        Network::Proxy { url } => (Some(url), is_offline),
    }
}

/// The network of the device has changed. Pages go only the new way after this. An error says that they have none.
pub(crate) fn network_changed(vm: &Vm) -> Result<(), String> {
    let slot = vm.extension::<Slot>();
    let Some(web) = slot.web.get() else { return Ok(()) };
    let (proxy, is_offline) = way_out(&web.session);
    web.host.set_network(proxy, is_offline)
}

/// Something of the phone has changed: its battery, its network, its languages or its time zone. True if there are web views.
pub(crate) fn phone_changed(vm: &Arc<Vm>) -> bool {
    let slot = vm.extension::<Slot>();
    let Some(web) = slot.web.get() else { return false };
    web.host.set_languages(&languages(&web.session.device.state()));
    web.host.set_time_zone(vm.os().property(TIME_ZONE));
    web.host.cookies().set_clock_offset(vm.os().clock_offset());
    let views = web.open_views();
    views.iter().for_each(|view| view.tell_settings());
    !views.is_empty()
}

/// The phone is at another place. An app without the permission has none for its pages.
pub(crate) fn moved(env: &Env) {
    let slot = env.vm().extension::<Slot>();
    let views = slot.web.get().map(|web| web.open_views()).unwrap_or_default();
    if views.is_empty() {
        return;
    }
    let at = env.ignore(questions::last_position(env)).flatten();
    for page in views.iter().filter_map(|view| view.open_page()) {
        page.set_location(at);
    }
}

/// The name of the program for servers and the version of the engine, when the app has web views.
pub(crate) fn names(vm: &Arc<Vm>) -> Option<(String, String)> {
    let slot = vm.extension::<Slot>();
    let web = slot.web.get()?;
    Some((web.agent.get()?.clone(), web.version()))
}

/// The languages that pages and servers hear of. A web view always names American English at the end.
fn languages(state: &State) -> String {
    const LAST: &str = "en-US";
    let all = state.languages();
    let mut out: Vec<&str> = Vec::new();
    for tag in all.split(',').map(str::trim).chain([LAST]) {
        if !tag.is_empty() && !out.contains(&tag) {
            out.push(tag);
        }
    }
    out.join(",")
}

impl Web {
    fn new(env: &Env, place: Place, is_debugged: Option<bool>) -> Self {
        let session = crate::session::session(env);
        let (proxy, is_offline) = way_out(&session);
        let options = Options {
            density: session.device.state().display.density as f32 / 160.0,
            proxy,
            is_offline,
            time_zone: env.vm().os().property(TIME_ZONE),
            languages: Some(languages(&session.device.state())),
            fonts: Some(session.options.image.join("fonts")),
            authorities: trust::authorities(env, &session.options.image),
            app: Some(session.app.manifest.package.clone()),
            program: None,
            spare: session.options.browser.clone(),
            is_without_card: session.options.software_graphics,
            help: if cfg!(target_family = "wasm") {
                Some("BareAPK on your computer can show it.".to_owned())
            } else {
                let command = "Get one with <b>bareapk setup --browser</b>, then start the app again.";
                session.options.has_commands.then(|| command.to_owned())
            },
            folder: place::of_browser(&place.folder),
        };
        let vm = env.vm();
        let jar = Jar::open(Some(place.folder.join("cookies.json")));
        jar.set_clock_offset(vm.os().clock_offset());
        let host = Host::new(options, Arc::new(jar));
        host.set_loopback(ports::Ports::new(vm.os()));
        host.set_debugging(is_debugged.unwrap_or(session.app.manifest.application.debuggable));
        let (texts, platform) = (crate::natives::text::shared(env), OnceLock::new());
        let engines = Engines::new(host.clone(), move || {
            platform
                .get_or_init(|| texts.for_pages().map(|(fonts, rules)| Arc::new(Platform { fonts, rules })))
                .clone()
        });
        Self {
            vm: Arc::downgrade(vm),
            views: Mutex::default(),
            agent: OnceLock::new(),
            ear: OnceLock::new(),
            platform: {
                let name = vm.os().uname();
                // An app without machine code runs as a program of the computer, and no page knows a phone with such a processor.
                let machine = if name.machine.contains("86") { "aarch64" } else { &name.machine };
                format!("{} {machine}", name.sysname)
            },
            memory: vm.os().sysinfo().total_ram,
            host,
            engines,
            session,
            place: Arc::new(place),
            requests: Worker::new(vm, "ThreadPoolForeg"),
            bridge: OnceLock::new(),
            stores: stores::Stores::default(),
            reasons: Mutex::default(),
            door: door::Door::default(),
        }
    }

    /// Starts the thread for methods that scripts call, before a page can call the first one.
    fn open_bridge(&self, env: &Env) -> Result<(), Thrown> {
        if self.bridge.get().is_some() {
            return Ok(());
        }
        let name = env.new_string("JavaBridge")?;
        let thread = env.new_object("android/os/HandlerThread", "(Ljava/lang/String;)V", (name,))?;
        env.call::<()>(thread, "start", "()V", ())?;
        let looper: Ref = env.call(thread, "getLooper", "()Landroid/os/Looper;", ())?;
        let queue = env.call(looper, "getQueue", "()Landroid/os/MessageQueue;", ())?;
        let looper = looper::of_queue(env, queue)?;
        // Only one thread of the app may use its views, so nobody else has made one meanwhile.
        self.bridge.get_or_init(|| looper);
        Ok(())
    }

    /// Says that a page needs a browser that is not there: to a developer for each reason, and to the host once. An app can
    /// ask its page for something many times in a second.
    pub fn needs_browser(&self, why: String) {
        /// An app with more addresses than this says nothing new with the next one.
        const MOST: usize = 100;
        const MESSAGE: &str = "This app shows web pages, and this computer has no browser for them. Get one with \
            `bareapk setup --browser`, or install Chrome, Chromium, Edge or Brave. Then start the app again.";
        self.session.needs(Need::Browser, MESSAGE);
        let text = format!("this computer has no browser, so {why}");
        let mut reasons = self.reasons.lock();
        if reasons.len() < MOST && reasons.insert(why) {
            self.session.log.write(0, LogLevel::Warn, "chromium".into(), text);
        }
    }

    pub fn vm(&self) -> Weak<Vm> {
        self.vm.clone()
    }

    fn open_views(&self) -> Vec<Arc<view::View>> {
        self.views.lock().iter().filter_map(Weak::upgrade).collect()
    }

    /// What pages find out about the phone.
    fn phone(&self) -> Phone {
        let known = self.vm.upgrade().map(|vm| phone::facts(&vm, &self.session, &self.platform, self.memory));
        known.unwrap_or_default()
    }

    /// The version of the engine, as the package of a phone would have it.
    pub fn version(&self) -> String {
        let given = self.session.device.phone().web.browser_version.clone();
        let own = || self.host.program().and_then(|p| p.version.clone());
        given.or_else(own).unwrap_or_else(|| VERSION.into())
    }
}

pub(crate) fn register(reg: &mut Registry) {
    factory::register(reg);
}

/// `android.net.Uri` of an address.
fn uri(env: &Env, url: &str) -> Result<Ref, Thrown> {
    let text = env.new_string(url)?;
    env.call_static("android/net/Uri", "parse", "(Ljava/lang/String;)Landroid/net/Uri;", (text,))
}

/// Runs work on the main thread, if the program still runs.
fn on_main(vm: &Weak<Vm>, work: impl FnOnce(&Env) -> Result<(), Thrown> + Send + 'static) {
    if let Some(main) = vm.upgrade().and_then(|vm| looper::main(&vm)) {
        main.post(work);
    }
}

/// Gives a value to a `ValueCallback`, which can be null.
fn give(env: &Env, callback: Ref, value: Ref) -> Result<(), Thrown> {
    if callback.is_null() {
        return Ok(());
    }
    env.call(callback, "onReceiveValue", "(Ljava/lang/Object;)V", (value,))
}

fn boolean(env: &Env, value: bool) -> Result<Ref, Thrown> {
    env.call_static("java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", (value,))
}
