//! Pages in a browser of the computer. It has no window and no port, and it keeps its files in the profile of the app.
//!
//! The browser starts with the first page that shows something and ends when no page has needed it for a while. One thread
//! runs everything that has to wait for an answer of the browser, in order. A second one reads what the browser says and
//! never waits. A third one unpacks pictures.

mod asks;
mod blink;
mod calls;
mod cdp;
mod certificate;
mod content;
mod devtools;
mod events;
mod find;
mod flow;
mod frames;
mod home;
mod input;
mod late;
mod loopback;
mod makers;
mod memory;
mod origins;
mod page;
mod pipe;
mod preferences;
mod process;
mod proxy;
mod relay;
mod requests;
mod rest;
mod second;
mod service;
mod setup;
mod snap;
mod still;
mod trips;
mod twins;
mod values;
mod way;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use parking_lot::{Condvar, Mutex};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) use crate::common::error_page;
pub use crate::common::{Loopback, Options, Program, ServiceLoad, Stream};
use crate::cookies::Jar;
use crate::page::{Client, Page};
use crate::worker::Worker;
pub use blink::StillCursors;
use cdp::{Connection, Listener};
pub use find::{USED, find, hold, version_of_spare};
use page::Core;
pub(crate) use page::Opened;
use process::Process;
pub use process::end_leftover;
use relay::Relay;
use way::Way;

/// The first start reads a large program from the disk, on a computer that may be busy with other things.
const FIRST_START: Duration = Duration::from_secs(90);
/// How long the browser stays after the last page is gone.
const REST: Duration = Duration::from_secs(10);
/// How long a browser may take to write its files and to end while the app goes on.
const QUIET_END: Duration = Duration::from_secs(10);
/// The same at the end of the app, when somebody waits.
const LAST_END: Duration = Duration::from_secs(2);

type Work = Box<dyn FnOnce(&Host) + Send>;

/// Starts and ends the browser of a session.
pub struct Host {
    options: Mutex<Options>,
    program: OnceLock<Option<Program>>,
    work: Mutex<Queue>,
    more: Condvar,
    link: Mutex<Option<Arc<Link>>>,
    /// Those of the last browser that was started, also before it answers.
    process: Mutex<Option<Arc<Process>>>,
    /// The app has ended. No browser starts any more.
    is_over: AtomicBool,
    cookies: Arc<Jar>,
    /// Work for a later time that does not wait for the browser.
    pub(crate) later: Worker,
    /// Where pages came from that may have stored something.
    origins: origins::Origins,
    service_load: Mutex<Option<ServiceLoad>>,
    /// The way to servers, for each browser that starts.
    relay: Relay,
    /// The next browser starts without the files that pages have stored.
    forgets: AtomicBool,
    /// A page may play sound and films before anybody has touched it. The browser has one rule for all its pages.
    plays_alone: AtomicBool,
    is_open_to_tools: AtomicBool,
    /// A browser has ended by itself. Most often its graphics are the reason, so the next ones draw on the processor.
    is_without_card: AtomicBool,
    waiters: blink::Waiters,
    is_paused: Mutex<bool>,
    me: Weak<Host>,
}

#[derive(Default)]
struct Queue {
    work: VecDeque<Work>,
    has_thread: bool,
    /// Pages that are open in the browser.
    pages: usize,
}

/// A browser that runs.
pub(crate) struct Link {
    pub connection: Arc<Connection>,
    /// Pages by the name of their session.
    pages: Mutex<HashMap<String, Weak<Core>>>,
    /// Sessions by the page that they belong to, as the browser announces them.
    sessions: Mutex<HashMap<String, String>>,
    announced: Condvar,
    /// Sessions of service workers.
    services: Mutex<HashSet<String>>,
    /// Sessions of tools.
    guests: Mutex<HashMap<String, devtools::Guest>>,
    /// Windows that are closed because nobody sees their pages.
    closed: Mutex<HashSet<i64>>,
    /// Pages for which a tool gets a session now.
    expected: Mutex<Vec<String>>,
    has_ended: AtomicBool,
    /// It knows the password of the relay.
    has_knocked: AtomicBool,
    pub decoder: frames::Decoder,
    pub version: OnceLock<String>,
    /// The folder of a browser in a snap.
    snap: Option<PathBuf>,
    plays_alone: bool,
    host: Weak<Host>,
}

impl Host {
    pub fn new(options: Options, cookies: Arc<Jar>) -> Arc<Self> {
        let origins = origins::Origins::open(options.folder.with_extension("origins"));
        Arc::new_cyclic(|me| Self {
            origins,
            options: Mutex::new(options),
            program: OnceLock::new(),
            work: Mutex::default(),
            more: Condvar::new(),
            link: Mutex::default(),
            process: Mutex::default(),
            is_over: AtomicBool::new(false),
            cookies,
            later: Worker::new("web-later"),
            service_load: Mutex::default(),
            // Each start sets the right one.
            relay: Relay::new(Way::Off),
            forgets: AtomicBool::new(false),
            plays_alone: AtomicBool::new(false),
            is_open_to_tools: AtomicBool::new(false),
            is_without_card: AtomicBool::new(false),
            waiters: blink::Waiters::default(),
            is_paused: Mutex::default(),
            me: me.clone(),
        })
    }

    /// The browser that this host uses, if the computer has one.
    pub fn program(&self) -> Option<&Program> {
        let Options { folder, program, spare, .. } = self.options.lock().clone();
        self.program.get_or_init(|| installed(&folder, program.as_deref(), spare.as_deref())).as_ref()
    }

    /// The origins of all pages that this host has shown, also in earlier sessions.
    pub fn origins(&self) -> Vec<String> {
        self.origins.all()
    }

    fn keep_version(&self, version: &str) {
        let Some(program) = self.program().filter(|p| p.version.as_deref() != Some(version)) else { return };
        if let Some(stamp) = stamp_of(&program.path) {
            // Without the file, pages see the usual version at the next start too.
            let _ = std::fs::write(version_file(&self.options.lock().folder), format!("{version}\n{stamp}"));
        }
    }

    /// Who answers the requests of service workers. Without one, they go to the network.
    pub fn set_service_load(&self, load: Option<ServiceLoad>) {
        *self.service_load.lock() = load;
    }

    /// The way that the options name.
    fn way(&self) -> Result<Way, String> {
        let options = self.options.lock();
        Way::read(options.proxy.as_deref(), options.is_offline)
    }

    pub(super) fn time_zone(&self) -> Option<String> {
        self.options.lock().time_zone.clone()
    }

    /// The network of the device has changed. When this returns, nothing of a page goes the old way any more: its connections
    /// are cut. Pages stay and hear whether there is a network. After an error the pages have none.
    pub fn set_network(&self, proxy: Option<String>, is_offline: bool) -> Result<(), String> {
        let (way, problem) = match Way::read(proxy.as_deref(), is_offline) {
            Ok(way) => (way, None),
            Err(text) => (Way::Off, Some(text)),
        };
        {
            let mut options = self.options.lock();
            (options.proxy, options.is_offline) = (proxy, way == Way::Off);
        }
        if self.relay.change(way).is_err() {
            // Without its browser, no connection has anything to say.
            self.stop(LAST_END);
            self.relay.finish_change()?;
        }
        self.open_pages().iter().for_each(|page| page.network_changed());
        problem.map_or(Ok(()), Err)
    }

    /// A page may play sound without a touch. False when the browser runs already and has the other rule.
    fn allow_sound(&self) -> bool {
        self.plays_alone.store(true, Ordering::Relaxed);
        self.link().is_none_or(|link| link.plays_alone)
    }

    pub(crate) fn page_without_browser(&self) -> String {
        self.options.lock().page_without_browser()
    }

    fn app(&self) -> Option<String> {
        self.options.lock().app.clone()
    }

    /// Pixels of the screen for each pixel of a page, as they were at the start.
    fn density(&self) -> f32 {
        self.options.lock().density
    }

    fn is_offline(&self) -> bool {
        self.options.lock().is_offline
    }

    /// Makes a page. The browser starts when the page gets something to show.
    pub fn open(&self, client: Arc<dyn Client>) -> Arc<dyn Page> {
        Core::new(self.me.clone(), client)
    }

    /// The same for the switch, which must know when there is no browser at all.
    pub(crate) fn page_for(&self, client: Arc<dyn Client>) -> Option<Arc<dyn Page>> {
        Some(self.open(client))
    }

    /// The cookies of all pages. Those that pages have made since are there after [`read_cookies`](Self::read_cookies).
    pub fn cookies(&self) -> &Arc<Jar> {
        &self.cookies
    }

    /// Reads the cookies of a running browser into the jar. It waits for the browser.
    pub fn read_cookies(&self) {
        if let Some(link) = self.link() {
            self.save_cookies(&link);
        }
    }

    /// Adds a cookie for an address, also in a running browser. False if a browser would refuse it.
    pub fn set_cookie(&self, url: &str, header: &str) -> bool {
        self.read_cookies();
        let is_set = self.cookies.set(url, header);
        if is_set {
            self.write_cookies();
        }
        is_set
    }

    /// Removes all cookies, or those that end with the session. True if there were some.
    pub fn clear_cookies(&self, only_of_session: bool) -> bool {
        self.read_cookies();
        let had = self.cookies.clear(only_of_session);
        self.write_cookies();
        // A profile that cannot be written loses this at the end.
        let _ = self.cookies.save();
        had
    }

    /// Writes the cookies of the jar into a running browser, after a change.
    fn write_cookies(&self) {
        let Some(link) = self.link() else { return };
        // The answers do not matter, but the order does.
        let _ = link.connection.call(None, "Storage.clearCookies", json!({}));
        for cookie in self.cookies.for_browser() {
            let _ = link.connection.call(None, "Storage.setCookies", json!({ "cookies": [cookie] }));
        }
    }

    /// Forgets what pages have stored, except cookies: those of one origin, or all.
    pub fn clear_storage(&self, origin: Option<&str>) {
        const KINDS: &str = "cache_storage,file_systems,indexeddb,local_storage,service_workers,websql";
        // The browser does it only for the session of a page.
        let page = self.link().and_then(|link| {
            let session = link.pages.lock().keys().next().cloned()?;
            Some((link, session))
        });
        match page {
            Some((link, session)) => {
                // There is no name for all origins together.
                let origins = match origin {
                    Some(one) => vec![one.trim_end_matches('/').to_owned()],
                    None => self.origins.all(),
                };
                for origin in origins {
                    let params = json!({ "origin": origin, "storageTypes": KINDS });
                    let none = None::<fn(cdp::Outcome)>;
                    link.connection.send(Some(&session), "Storage.clearDataForOrigin", params, none);
                }
            }
            // The next browser starts without it. It cannot tell the origins apart before that.
            None if origin.is_none() => {
                self.forgets.store(true, Ordering::Release);
                self.run(|host| host.stop(QUIET_END));
            }
            None => {}
        }
    }

    /// Ends the browser at once and keeps the cookies. The next page that shows something starts another one.
    pub fn shut_down(&self) {
        self.stop(LAST_END);
    }

    /// Ends the browser at the end of the app. No process of it is left when this returns, and none starts later.
    pub fn end(&self) {
        self.is_over.store(true, Ordering::Release);
        self.stop(LAST_END);
        self.relay.end();
        self.more.notify_all();
    }

    fn is_over(&self) -> bool {
        self.is_over.load(Ordering::Acquire)
    }

    fn open_pages(&self) -> Vec<Arc<Core>> {
        let Some(link) = self.link() else { return Vec::new() };
        let pages = link.pages.lock();
        pages.values().filter_map(Weak::upgrade).collect()
    }

    /// Waits until each visible page shows at least what it has told about its parts, which come faster than its pictures.
    /// False if all did.
    pub fn wait_for_pictures(&self, patience: Duration) -> bool {
        let end = Instant::now() + patience;
        let (tell, told) = channel();
        let count = self.open_pages().iter().filter(|page| page.catch_up(tell.clone())).count();
        drop(tell);
        // One that has closed never answers, and at the end nobody can.
        (0..count).any(|_| told.recv_timeout(end.saturating_duration_since(Instant::now())).is_err());
        count > 0
    }

    /// Whether a picture of a visible page is on its way.
    pub fn is_drawing(&self) -> bool {
        self.open_pages().iter().any(|page| page.is_drawing())
    }

    /// Changes how the next browser starts. One that runs goes on as it is.
    pub fn set_options(&self, change: impl FnOnce(&mut Options)) {
        change(&mut self.options.lock());
    }

    /// The browser, if it runs.
    pub(crate) fn link(&self) -> Option<Arc<Link>> {
        self.link.lock().clone().filter(|l| !l.has_ended.load(Ordering::Acquire))
    }

    /// Runs work in order on the thread that may wait for the browser.
    pub(crate) fn run(&self, work: impl FnOnce(&Host) + Send + 'static) {
        if self.is_over() {
            return;
        }
        let mut queue = self.work.lock();
        queue.work.push_back(Box::new(work));
        self.more.notify_one();
        if !queue.has_thread
            && let Some(me) = self.me.upgrade()
        {
            let thread = std::thread::Builder::new().name("web-work".into()).stack_size(512 << 10);
            queue.has_thread = thread.spawn(move || me.work()).is_ok();
        }
    }

    fn work(&self) {
        let mut idle_since = Instant::now();
        loop {
            let mut queue = self.work.lock();
            if self.is_over() {
                queue.has_thread = false;
                let rest = std::mem::take(&mut queue.work);
                drop(queue);
                // It can have the last copy of a page, which counts itself out.
                drop(rest);
                // The system ends a browser with the thread that has started it, and it may be busy with its files.
                return self.end();
            }
            if let Some(work) = queue.work.pop_front() {
                drop(queue);
                work(self);
                idle_since = Instant::now();
                continue;
            }
            let left = REST.saturating_sub(idle_since.elapsed());
            if queue.pages > 0 {
                self.more.wait(&mut queue);
                idle_since = Instant::now();
            } else if left > Duration::ZERO && self.link.lock().is_some() {
                self.more.wait_for(&mut queue, left);
            } else {
                queue.has_thread = false;
                drop(queue);
                self.stop(QUIET_END);
                return;
            }
        }
    }

    pub(crate) fn count_page(&self, is_new: bool) {
        let mut queue = self.work.lock();
        queue.pages = if is_new { queue.pages + 1 } else { queue.pages.saturating_sub(1) };
        self.more.notify_one();
    }

    /// Ends the browser, within this time if it can. Its cookies stay in the jar.
    fn stop(&self, patience: Duration) {
        let until = Instant::now() + patience;
        let left = || until.saturating_duration_since(Instant::now());
        let link = self.link.lock().take();
        if let Some(link) = link {
            if let Some(process) = &*self.process.lock() {
                process.asks();
            }
            if !link.has_ended.load(Ordering::Acquire) {
                self.save_cookies_within(left(), &link);
                // It writes its files and closes the pipe. The answer does not matter.
                let _ = link.connection.call_within(left(), None, "Browser.close", json!({}));
            }
            link.connection.close();
        }
        // Without a link, it is about to start, or another thread has asked it to close.
        let process = self.process.lock().clone();
        if let Some(process) = process {
            process.end(until);
        }
    }

    /// Copies the cookies of the browser into the jar, which outlives it.
    pub(crate) fn save_cookies(&self, link: &Link) {
        self.save_cookies_within(cdp::PATIENCE, link);
    }

    fn save_cookies_within(&self, patience: Duration, link: &Link) {
        if let Ok(answer) = link.connection.call_within(patience, None, "Storage.getCookies", json!({})) {
            self.cookies.replace_from_browser(&answer["cookies"]);
        }
    }

    /// The browser, started if necessary. Only for work.
    pub(crate) fn start(&self) -> Result<Arc<Link>, String> {
        if let Some(link) = self.link() {
            return Ok(link);
        }
        // Two of them cannot share the folder.
        self.stop(QUIET_END);
        let program = self.program().ok_or("this computer has no browser")?.clone();
        let mut options = self.options.lock().clone();
        options.is_without_card |= self.is_without_card.load(Ordering::Relaxed);
        // The browser and its font library have a working folder of their own.
        options.folder = std::path::absolute(&options.folder)
            .map_err(|e| format!("cannot use the folder {}: {e}", options.folder.display()))?;
        let folder = options.folder.clone();
        if let Some(name) = &program.snap {
            options.folder = snap::folder(name, &options.folder)
                .map_err(|e| format!("cannot make a folder in the snap {name}: {e}"))?;
            // It has a list of its own.
            options.fonts = None;
        }
        if self.forgets.swap(false, Ordering::AcqRel) {
            for name in ["Local Storage", "Session Storage", "IndexedDB", "Service Worker", "databases"] {
                // Most of them do not exist.
                let _ = std::fs::remove_dir_all(options.folder.join("Default").join(name));
            }
        }
        std::fs::create_dir_all(&options.folder)
            .map_err(|e| format!("cannot make the folder {}: {e}", options.folder.display()))?;
        preferences::prepare(&options.folder)
            .map_err(|e| format!("cannot write into the folder {}: {e}", options.folder.display()))?;
        let mut command = std::process::Command::new(&program.path);
        let port = self
            .way()
            .and_then(|way| self.relay.change(way))
            .and_then(|()| self.relay.port().map_err(|e| e.to_string()))
            .map_err(|e| format!("there is no way to servers for pages: {e}"))?;
        command.args(arguments(&options, port)).arg(format!("--user-data-dir={}", options.folder.display()));
        let plays_alone = self.plays_alone.load(Ordering::Relaxed);
        if plays_alone {
            command.arg("--autoplay-policy=no-user-gesture-required");
        }
        if program.snap.is_none() {
            home::prepare(&mut command, &options.folder)
                .map_err(|e| format!("cannot write into the folder {}: {e}", options.folder.display()))?;
        }
        command.stdin(std::process::Stdio::null());
        command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if let Some(list) = options
            .fonts
            .as_deref()
            .filter(|_| cfg!(target_os = "linux"))
            .and_then(|fonts| font_list(fonts, &options.folder))
        {
            command.env("FONTCONFIG_FILE", list);
        }
        #[cfg(target_os = "linux")]
        if program.snap.is_none() {
            let path = quiet_programs(&options.folder)
                .map_err(|e| format!("cannot write into the folder {}: {e}", options.folder.display()))?;
            command.env("PATH", path);
        }
        process::wait_for_leftover(&folder);
        let (started, process) = {
            let mut last = self.process.lock();
            if self.is_over() {
                return Err("the app has ended".into());
            }
            let started =
                pipe::start(command).map_err(|e| format!("cannot start {}: {e}", program.path.display()))?;
            let process = Arc::new(Process::new(started.child, &folder));
            *last = Some(process.clone());
            ((started.reader, started.writer), process)
        };
        let mut made = Err(std::io::Error::other("no thread"));
        let link = Arc::new_cyclic(|me: &Weak<Link>| {
            made = Connection::new(started.0, started.1, me.clone() as Weak<dyn Listener>);
            Link {
                connection: match &made {
                    Ok(connection) => connection.clone(),
                    Err(_) => Connection::dead(),
                },
                pages: Mutex::default(),
                sessions: Mutex::default(),
                announced: Condvar::new(),
                services: Mutex::default(),
                guests: Mutex::default(),
                closed: Mutex::default(),
                expected: Mutex::default(),
                has_ended: AtomicBool::new(made.is_err()),
                has_knocked: AtomicBool::new(false),
                decoder: frames::Decoder::default(),
                version: OnceLock::new(),
                snap: program.snap.is_some().then(|| options.folder.clone()),
                plays_alone,
                host: self.me.clone(),
            }
        });
        let ready = made
            .map_err(|e| format!("cannot read from the browser: {e}"))
            .and_then(|_| self.prepare(&link))
            .and_then(|()| {
                let mut slot = self.link.lock();
                if self.is_over() {
                    return Err("the app has ended".into());
                }
                *slot = Some(link.clone());
                Ok(())
            });
        if let Err(text) = ready {
            if link.has_ended.load(Ordering::Acquire) {
                self.is_without_card.store(true, Ordering::Relaxed);
            }
            link.connection.close();
            process.end(Instant::now());
            return Err(text);
        }
        Ok(link)
    }

    /// Asks a new browser who it is, and tells it what all pages need.
    fn prepare(&self, link: &Link) -> Result<(), String> {
        let version = link.connection.call_within(FIRST_START, None, "Browser.getVersion", json!({}))?;
        let product = version["product"].as_str().unwrap_or_default();
        let version = product.rsplit('/').next().unwrap_or_default().to_owned();
        self.keep_version(&version);
        let _ = link.version.set(version);
        let attach = json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
            "filter": [{ "type": "page" }, { "type": "service_worker" }] });
        link.connection.call(None, "Target.setAutoAttach", attach)?;
        // The first script of a service worker is of this type. Pages tell about their own requests.
        let scripts = json!({ "patterns": [{ "urlPattern": "*", "resourceType": "Other", "requestStage": "Request" }] });
        link.connection.call(None, "Fetch.enable", scripts)?;
        let deny = json!({ "behavior": "deny", "eventsEnabled": true });
        link.connection.call(None, "Browser.setDownloadBehavior", deny)?;
        // One that the browser refuses must not take the others with it.
        for cookie in self.cookies.for_browser() {
            let one = json!({ "cookies": [cookie] });
            link.connection.send(None, "Storage.setCookies", one, None::<fn(cdp::Outcome)>);
        }
        Ok(())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let link = self.link.get_mut().take();
        if let Some(process) = self.process.get_mut().take() {
            if let Some(link) = link {
                process.asks();
                link.connection.close();
            }
            process.end(Instant::now() + LAST_END);
        }
    }
}

/// Changes when a program is replaced.
/// The browser for a host that has its files in `folder`: `program` when somebody has named it, else the first that is installed, else
/// `spare`.
pub fn installed(folder: &Path, program: Option<&Path>, spare: Option<&Path>) -> Option<Program> {
    let at =
        |path: Option<&Path>| path.filter(|path| path.is_file()).map(|path| Program::at(path.to_owned()));
    let mut found = if program.is_some() { at(program)? } else { find().or_else(|| at(spare))? };
    if found.version.is_none() {
        found.version = last_version(folder, &found.path);
    }
    Some(found)
}

fn version_file(folder: &Path) -> PathBuf {
    folder.with_extension("version")
}

/// The version that the browser told when it ran the last time, if it is still the same program.
fn last_version(folder: &Path, program: &Path) -> Option<String> {
    let text = std::fs::read_to_string(version_file(folder)).ok()?;
    let (version, stamp) = text.split_once('\n')?;
    (stamp == stamp_of(program)?).then(|| version.to_owned())
}

fn stamp_of(program: &Path) -> Option<String> {
    let data = std::fs::metadata(program).ok()?;
    let time = data.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{} {} {}", program.display(), data.len(), time.as_secs()))
}

fn arguments(options: &Options, relay: u16) -> Vec<String> {
    const RELAY: &str = "relay.bareapk.invalid";
    // Features of a browser for people that a page in an app does not have, or that talk to the maker of the browser. One of
    // them goes back to the page before when a finger moves to the side. The last ones keep two pages for the list below the
    // address bar ready in each window, in a process of their own.
    const OFF: &str = "--disable-features=IsolateOrigins,site-per-process,Translate,OptimizationHints,MediaRouter,\
        BackForwardCache,DialMediaRouteProvider,AutofillServerCommunication,CertificateTransparencyComponentUpdater,\
        InterestFeedContentSuggestions,GlobalMediaControls,HttpsUpgrades,HttpsFirstBalancedModeAutoEnable,\
        PaintHolding,LocalNetworkAccessChecks,NetworkTimeServiceQuerying,\
        OverscrollHistoryNavigation,AsyncDns,WebUIOmniboxPopup,WebUIOmniboxAimPopup,WebUIOmniboxFullPopup";
    // What a browser for people has and the pages of an app on a phone do not. A page that finds such an object uses it, or
    // it makes one of its own with this name, and the browser refuses that.
    const ABSENT: &str = "--disable-blink-features=ScriptedSpeechSynthesis,Notifications,PushMessaging,SharedWorker,\
        Presentation,RemotePlayback,MediaSession,FileSystemAccessLocal,WebShare,WebUSB,WebHID,Serial,WebBluetooth,\
        EyeDropperAPI,DocumentPictureInPictureAPI,FontAccess,GetDisplayMedia,BackgroundFetch,PeriodicBackgroundSync,\
        InstalledApp,WebAppLaunchQueue,TranslationAPI,AIPromptAPI,AISummarizationAPI,AIWriterAPI,AIRewriterAPI";
    const FIXED: [&str; 35] = [
        "--headless=new",
        // Each page has a setting for this, which is obeyed where its requests are looked at.
        "--allow-file-access-from-files",
        "--no-first-run",
        "--no-default-browser-check",
        "--no-startup-window",
        "--no-pings",
        "--disable-auto-reload",
        "--disable-background-networking",
        "--disable-breakpad",
        "--disable-client-side-phishing-detection",
        "--disable-component-extensions-with-background-pages",
        "--disable-component-update",
        "--disable-crash-reporter",
        "--disable-default-apps",
        "--disable-domain-reliability",
        "--disable-extensions",
        "--disable-popup-blocking",
        "--disable-prompt-on-repost",
        "--disable-search-engine-choice-screen",
        "--disable-site-isolation-trials",
        "--disable-sync",
        "--metrics-recording-only",
        "--password-store=basic",
        "--use-mock-keychain",
        "--use-fake-ui-for-media-stream",
        // Every phone has WebGL. Without a graphics card, the browser draws it on the processor. Its process for graphics has
        // a sandbox, so it must not be a part of the main one.
        "--enable-unsafe-swiftshader",
        "--renderer-process-limit=1",
        // It asks its maker for parts and for accounts at each start, whatever the arguments above say. No browser connects to
        // this port.
        "--component-updater=url-source=http://127.0.0.1:9/",
        "--gaia-url=http://127.0.0.1:9/",
        // Everything that does not go through a proxy.
        "--disable-quic",
        "--dns-prefetch-disable",
        "--webrtc-ip-handling-policy=disable_non_proxied_udp",
        // Without this rule, it would connect to the computer itself.
        "--proxy-bypass-list=<-loopback>",
        OFF,
        ABSENT,
    ];
    let mut out: Vec<String> = FIXED.iter().map(|s| s.to_string()).collect();
    out.push(format!("--force-device-scale-factor={}", options.density.max(0.5)));
    // Its only name is that of the relay, so it asks no server for any other.
    out.push(format!("--proxy-server=http://{RELAY}:{relay}"));
    out.push(format!("--host-resolver-rules=MAP {RELAY} 127.0.0.1:{relay},MAP * ~NOTFOUND"));
    if !options.authorities.is_empty() {
        let hashes = options.authorities.iter().map(|key| BASE64_STANDARD.encode(Sha256::digest(key)));
        let hashes: Vec<String> = hashes.collect();
        out.push(format!("--ignore-certificate-errors-spki-list={}", hashes.join(",")));
    }
    if options.is_without_card {
        out.push("--disable-gpu".into());
    } else if cfg!(target_os = "linux") && has_card() {
        // Without a window, the browser takes the processor on Linux when nobody names another way. A card is many times faster.
        out.push("--use-angle=gl-egl".into());
    }
    // The sandbox of the browser needs rights that a container or a process of the administrator does not have.
    #[cfg(target_os = "linux")]
    {
        // SAFETY: the call has no conditions.
        if unsafe { libc::geteuid() } == 0 {
            out.push("--no-sandbox".into());
        }
    }
    out
}

/// Whether this user can draw with a graphics card of a Linux computer.
fn has_card() -> bool {
    let devices = std::fs::read_dir("/dev/dri").into_iter().flatten().flatten();
    let mut devices = devices.filter(|d| d.file_name().to_string_lossy().starts_with("renderD"));
    devices.any(|d| std::fs::File::options().read(true).write(true).open(d.path()).is_ok())
}

/// A search path whose first programs do nothing. With these names, the browser would start others for a link, and that is
/// for the app to decide.
#[cfg(target_os = "linux")]
fn quiet_programs(folder: &Path) -> std::io::Result<std::ffi::OsString> {
    use std::os::unix::fs::PermissionsExt;
    let own = folder.join("bin");
    std::fs::create_dir_all(&own)?;
    for name in ["xdg-open", "xdg-email", "xdg-settings"] {
        let file = own.join(name);
        if !file.exists() {
            std::fs::write(&file, "#!/bin/sh\nexit 1\n")?;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(own).chain(std::env::split_paths(&old)))
        .map_err(std::io::Error::other)
}

/// A list for the font library of Linux that names the fonts of the platform first and those of the computer after them.
fn font_list(fonts: &std::path::Path, folder: &std::path::Path) -> Option<PathBuf> {
    let file = folder.join("fonts.conf");
    let alias = |generic: &str, family: &str| {
        format!(
            "<match target=\"pattern\"><test name=\"family\"><string>{generic}</string></test>\
                 <edit name=\"family\" mode=\"prepend\" binding=\"strong\"><string>{family}</string></edit></match>"
        )
    };
    // It takes a while to read all fonts for the first time, so every profile uses the same list.
    let cache = fonts.with_file_name("fontconfig");
    let cache = std::fs::create_dir_all(&cache).map(|()| format!("<cachedir>{}</cachedir>", cache.display()));
    let text = format!(
        "<?xml version=\"1.0\"?><!DOCTYPE fontconfig SYSTEM \"fonts.dtd\"><fontconfig><dir>{}</dir>{}\
         <include ignore_missing=\"yes\">/etc/fonts/fonts.conf</include>{}{}{}{}{}</fontconfig>",
        fonts.display(),
        // Without a place for it, each profile makes its own.
        cache.unwrap_or_default(),
        alias("sans-serif", "Roboto"),
        alias("serif", "Noto Serif"),
        alias("monospace", "Droid Sans Mono"),
        alias("cursive", "Dancing Script"),
        alias("Arial", "Roboto"),
    );
    std::fs::write(&file, text).ok().map(|()| file)
}

impl Link {
    /// The place where the browser can read a file.
    pub fn readable(&self, file: PathBuf) -> PathBuf {
        let copy = self.snap.as_deref().and_then(|folder| snap::copy_for(folder, &file).ok());
        copy.unwrap_or(file)
    }

    /// The session of a page, which the browser announces after it made the page.
    pub fn session_of(&self, target: &str) -> Option<String> {
        let mut sessions = self.sessions.lock();
        let end = Instant::now() + cdp::PATIENCE;
        loop {
            if let Some(session) = sessions.remove(target) {
                return Some(session);
            }
            if self.announced.wait_until(&mut sessions, end).timed_out() {
                return None;
            }
        }
    }

    pub fn add_page(&self, session: &str, page: Weak<Core>) {
        self.pages.lock().insert(session.to_owned(), page);
    }

    pub fn remove_page(&self, session: &str) {
        self.pages.lock().remove(session);
    }

    fn page(&self, session: &str) -> Option<Arc<Core>> {
        self.pages.lock().get(session).and_then(Weak::upgrade)
    }

    fn page_of_frame(&self, frame: &str) -> Option<Arc<Core>> {
        self.living().into_iter().find(|page| page.has_target(frame))
    }

    fn living(&self) -> Vec<Arc<Core>> {
        self.pages.lock().values().filter_map(Weak::upgrade).collect()
    }

    /// Notes whether a window is closed. True if this is new.
    fn closes_window(&self, window: i64, is_closed: bool) -> bool {
        let mut closed = self.closed.lock();
        if is_closed { closed.insert(window) } else { closed.remove(&window) }
    }

    /// The address of a document as its embedder knows it.
    fn known(&self, url: &str) -> String {
        let known =
            self.living().into_iter().map(|page| page.known(url)).find(|known| known != memory::BLANK);
        known.unwrap_or_else(|| memory::BLANK.into())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attached {
    session_id: String,
    target_info: Target,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Target {
    pub target_id: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    pub opener_id: Option<String>,
    #[serde(default)]
    pub url: String,
}

impl Listener for Link {
    fn event(&self, session: Option<&str>, method: &str, params: &RawValue) {
        if self.guest_event(session, method, params) {
            return;
        }
        if let Some(session) = session
            && let Some(page) = self.page(session)
        {
            return page.event(method, params);
        }
        let me = self.host.upgrade().and_then(|host| host.link());
        if let Some(me) = &me
            && me.service_event(session.unwrap_or_default(), method, params)
        {
            return;
        }
        match method {
            "Target.attachedToTarget" => {
                let Some(new) = cdp::read::<Attached>(params) else { return };
                if new.target_info.kind == "service_worker" {
                    if let Some(me) = me {
                        me.service_begins(new.session_id);
                    }
                    return;
                }
                // A window that a page opens belongs to that page until the embedder has decided.
                match new.target_info.opener_id.as_deref().and_then(|id| self.page_of_frame(id)) {
                    Some(opener) => opener.window_opened(new.session_id, new.target_info),
                    None => {
                        self.sessions.lock().insert(new.target_info.target_id, new.session_id);
                        self.announced.notify_all();
                    }
                }
            }
            // A script has closed a window. The page itself hears nothing then.
            "Target.detachedFromTarget" => {
                let Some(value) = cdp::read::<Value>(params) else { return };
                if let Some(page) = value["sessionId"].as_str().and_then(|session| self.page(session)) {
                    page.window_gone(true);
                }
            }
            "Browser.downloadWillBegin" => {
                let Some(value) = cdp::read::<Value>(params) else { return };
                let frame = value["frameId"].as_str().unwrap_or_default();
                if let Some(page) = self.page_of_frame(frame) {
                    page.download(value["url"].as_str().unwrap_or_default());
                }
            }
            _ => {}
        }
    }

    fn closed(&self) {
        self.has_ended.store(true, Ordering::Release);
        self.announced.notify_all();
        let host = self.host.upgrade();
        // One that was asked to end is not in its place any more.
        if let Some(host) = &host
            && host.link.lock().as_ref().is_some_and(|link| std::ptr::eq(&**link, self))
        {
            host.is_without_card.store(true, Ordering::Relaxed);
        }
        let pages: Vec<_> = self.pages.lock().drain().filter_map(|(_, p)| p.upgrade()).collect();
        for page in pages {
            page.browser_ended();
        }
        if let Some(host) = host {
            host.more.notify_all();
        }
    }
}
