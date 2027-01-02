//! An embedder for tests, and a page with it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bareapk_web::browser::{Host, Options};
use bareapk_web::cookies::Jar;
use bareapk_web::page::*;

/// Longer than the engine itself waits for the first answer of a browser. A computer without free memory needs so long.
pub const PATIENCE: Duration = Duration::from_secs(120);

/// One test after the other. A browser for each of them at the same time is too much for a small computer.
static TURN: Mutex<()> = Mutex::new(());

/// An embedder that writes down what it hears and answers from tables.
#[derive(Default)]
pub struct Book {
    pub lines: Mutex<Vec<String>>,
    pub files: Mutex<HashMap<String, Response>>,
    /// The titles in the newest history.
    pub titles: Mutex<Vec<String>>,
    /// Addresses whose next request gets no answer, once for each time that they are here.
    pub slow: Mutex<Vec<String>>,
    /// Addresses that the embedder takes over.
    pub taken: Mutex<Vec<String>>,
    tell: Mutex<Option<Sender<()>>>,
    pub window: Mutex<Option<Arc<dyn Page>>>,
    /// How often the page had something new to show.
    pub draws: AtomicU32,
    pub has_network: AtomicBool,
    /// Certificates that nobody knows are good enough.
    pub has_trust: AtomicBool,
    has_refused: AtomicBool,
    pub refuses_location: AtomicBool,
    /// Dialogs stay open.
    pub ignores_dialogs: AtomicBool,
}

impl Book {
    pub fn write(&self, line: String) {
        self.lines.lock().unwrap().push(line);
        if let Some(tell) = &*self.tell.lock().unwrap() {
            let _ = tell.send(());
        }
    }

    pub fn file(&self, url: &str, mime: &str, body: &str) {
        let response = Response {
            status: 200,
            reason: "OK".into(),
            mime: Some(mime.into()),
            encoding: Some("utf-8".into()),
            body: body.into(),
            ..Response::default()
        };
        self.files.lock().unwrap().insert(url.into(), response);
    }
}

impl Client for Book {
    fn redraw(&self) {
        self.draws.fetch_add(1, Relaxed);
    }

    fn event(&self, event: Event) {
        self.write(match event {
            Event::Started { url } => format!("started {url}"),
            Event::Visited { url, is_reload } => format!("visited {url} {is_reload}"),
            Event::Visible { url } => format!("visible {url}"),
            Event::Finished { url } => format!("finished {url}"),
            Event::Title(title) => format!("title {title}"),
            Event::Resource { url } => format!("resource {url}"),
            Event::Error { request, error, text } => format!("error {} {error:?} {text}", request.url),
            Event::HttpError { request, response } => format!("http {} {}", response.status, request.url),
            Event::Console { level, text, source, line } => {
                format!("console {level:?} {text} {line} {source}")
            }
            Event::Scrolled { x, y } => format!("scrolled {x} {y}"),
            Event::Download { url, disposition, mime, length } => {
                format!("download {url} {disposition} {mime} {length}")
            }
            Event::Found { current, count, .. } => format!("found {current} {count}"),
            Event::Editing(Some(e)) => format!("editing {:?} {:?} {}", e.text, e.selection, e.kind),
            Event::Editing(None) => "editing ended".into(),
            Event::Selected(words) => format!("selected {:?}", words.map(|w| w.text).unwrap_or_default()),
            Event::History { entries, current } => {
                *self.titles.lock().unwrap() = entries.iter().map(|e| e.title.clone()).collect();
                let urls: Vec<_> = entries.iter().map(|e| e.url.as_str()).collect();
                format!("history {current} {}", urls.join(" "))
            }
            Event::Note(text) => format!("note {text}"),
            Event::NeedsBrowser { why } => format!("needs a browser: {why}"),
            Event::Gone { crashed } => format!("gone {crashed}"),
            Event::KeyDone { id, is_used } => format!("key {id} {is_used}"),
            Event::LoginOffer { realm, account, arguments } => {
                format!("offer {realm} {account:?} {arguments}")
            }
            Event::Certificate(der) => format!("secured {:?}", der.map(|der| der.len())),
            Event::Closed => "closed".into(),
            Event::Fullscreen(on) => format!("fullscreen {on}"),
            Event::Progress(_) | Event::Scale(_) | Event::ZoomRange(..) | Event::ContentSize { .. } => return,
            Event::Icon(_) | Event::TouchIcon { .. } => return,
        });
    }

    fn ask(&self, question: Question) {
        match question {
            Question::Dialog { kind, url, text, default, reply } => {
                self.write(format!("dialog {kind:?} {text} {default} {url}"));
                if !self.ignores_dialogs.load(Relaxed) {
                    reply(Some("typed".into()));
                }
            }
            Question::Login { host, realm, is_first, reply } => {
                self.write(format!("login {host} {realm} {is_first}"));
                reply(is_first.then(|| ("me".into(), "word".into())));
            }
            Question::Position { origin, reply } => {
                self.write(format!("position {origin}"));
                let at = Location { latitude: 52.5, longitude: 13.25, accuracy: 10.0, ..Location::default() };
                reply(if self.refuses_location.load(Relaxed) { Located::Refused } else { Located::At(at) });
            }
            Question::Window { url, has_gesture, reply, .. } => {
                self.write(format!("window {url} {has_gesture}"));
                reply(self.window.lock().unwrap().take());
            }
            Question::Files { accept, is_multiple, reply, .. } => {
                self.write(format!("files {accept:?} {is_multiple}"));
                reply(Some(vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")]));
            }
            Question::Certificate { url, problem, der, reply } => {
                self.write(format!("certificate {url} {problem:?} {}", der.len()));
                reply(self.has_trust.load(Relaxed));
            }
            // The first time no, and then yes.
            Question::Resubmit { reply } => {
                let is_sent = self.has_refused.swap(true, Relaxed);
                self.write(format!("resubmit {is_sent}"));
                reply(is_sent);
            }
            _ => self.write("another question".into()),
        }
    }

    fn takes_over(&self, request: Request, reply: Reply<bool>) {
        let is_taken = self.taken.lock().unwrap().iter().any(|t| request.url.starts_with(t.as_str()));
        self.write(format!("asks {} redirect={} taken={is_taken}", request.url, request.is_redirect));
        reply(is_taken);
    }

    fn load(&self, request: Request, reply: Reply<Decision>) {
        let slow = {
            let mut slow = self.slow.lock().unwrap();
            slow.iter().position(|url| *url == request.url).map(|at| slow.remove(at))
        };
        if slow.is_some() {
            return self.write(format!("nothing for {}", request.url));
        }
        let answer = self.files.lock().unwrap().get(&request.url).cloned();
        if let Some(header) = request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("x-own")) {
            self.write(format!("header {}", header.1));
        }
        let has_network = self.has_network.load(Relaxed);
        let other = if has_network { Decision::Continue } else { Decision::Fail(LoadError::NameNotResolved) };
        reply(answer.map_or(other, Decision::Respond));
    }

    fn call(&self, call: ObjectCall, reply: Reply<Result<ScriptValue, String>>) {
        self.write(format!("call {} {} {:?} {}", call.object, call.method, call.arguments, call.origin));
        if call.method == "slow" {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(40));
                reply(Ok(ScriptValue::Undefined));
            });
            return;
        }
        reply(match call.method.as_str() {
            "fail" => Err("no good".into()),
            "child" => Ok(ScriptValue::Object { id: 9, methods: vec!["name".into()] }),
            "name" => Ok(ScriptValue::Text("child nine".into())),
            _ => Ok(ScriptValue::Number(call.arguments.len() as f64 + 0.5)),
        });
    }

    fn message(&self, port: u64, message: Message) {
        self.write(format!(
            "message {port} {:?} {}",
            message.text.unwrap_or_default(),
            message.is_main_frame
        ));
    }
}

pub struct Session {
    pub book: Arc<Book>,
    pub page: Arc<dyn Page>,
    pub host: Arc<Host>,
    told: Receiver<()>,
    pub seen: usize,
    root: tempfile::TempDir,
    _turn: MutexGuard<'static, ()>,
}

/// A page of 400 x 600 pixels at twice the density of a page.
pub fn open(change: impl FnOnce(&mut Settings)) -> Option<Session> {
    open_with(|_| {}, change)
}

pub fn open_with(prepare: impl FnOnce(&mut Options), change: impl FnOnce(&mut Settings)) -> Option<Session> {
    // A test that failed says nothing about the next one.
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let folder = tempfile::tempdir().unwrap();
    let app = Some("com.test.app".into());
    let mut options =
        Options { folder: folder.path().join("browser"), density: 2.0, app, ..Options::default() };
    prepare(&mut options);
    let host = Host::new(options, Arc::new(Jar::open(None)));
    if host.program().is_none() {
        eprintln!("skipped: this computer has no browser");
        return None;
    }
    let book = Arc::new(Book::default());
    let (tell, told) = channel();
    *book.tell.lock().unwrap() = Some(tell);
    let page = host.open(book.clone());
    page.set_size(Size { width: 800, height: 1200, density: 2.0, screen: None });
    let mut settings = Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() };
    change(&mut settings);
    page.set_settings(settings);
    Some(Session { book, page, host, told, seen: 0, root: folder, _turn: turn })
}

/// The browser writes into its folder until it has ended, so that the folder would stay.
impl Drop for Session {
    fn drop(&mut self) {
        self.host.end();
    }
}

impl Session {
    /// Where the browser has its files.
    pub fn folder(&self) -> PathBuf {
        self.root.path().join("browser")
    }

    /// Waits for a line that begins so, after those that were seen before.
    pub fn wait(&mut self, start: &str) -> String {
        let end = Instant::now() + PATIENCE;
        loop {
            {
                let lines = self.book.lines.lock().unwrap();
                if let Some(at) = lines[self.seen..].iter().position(|l| l.starts_with(start)) {
                    self.seen += at + 1;
                    return lines[self.seen - 1].clone();
                }
            }
            let left = end.saturating_duration_since(Instant::now());
            if self.told.recv_timeout(left).is_err() {
                panic!("no line {start:?}. There is: {:#?}", self.book.lines.lock().unwrap());
            }
        }
    }

    pub fn show(&mut self, html: &str) {
        self.seen = self.book.lines.lock().unwrap().len();
        self.load(html);
        let start = self.seen;
        self.wait("finished https://own.test/dir/page.html");
        // What came while the page was loaded can be waited for after this.
        self.seen = start;
    }

    /// Begins to load a page.
    pub fn load(&self, html: &str) {
        self.page.load(Load::Data {
            body: html.into(),
            mime: "text/html".into(),
            base: Some("https://own.test/dir/page.html".into()),
            history: Some("https://own.test/shown".into()),
        });
    }

    pub fn evaluate(&self, script: &str) -> String {
        let (tell, told) = sync_channel(1);
        self.page.evaluate(script.into(), Some(Box::new(move |r| drop(tell.send(r)))));
        told.recv_timeout(PATIENCE).expect("the script has a result")
    }

    pub fn tap(&self, x: f32, y: f32) {
        let finger = Finger { id: 0, x, y, pressure: 1.0 };
        self.page.input(Input::Touch { action: TouchAction::Down, fingers: vec![finger] });
        self.page.input(Input::Touch { action: TouchAction::Up, fingers: vec![] });
    }

    /// Waits until the picture of the page has a colour at a place.
    pub fn until_colour(&self, x: u32, y: u32, wanted: u32) {
        let end = Instant::now() + PATIENCE;
        let mut last = None;
        while Instant::now() < end {
            if let Picture::Pixels { bitmap, .. } = self.page.picture() {
                last = bitmap.pixel(x, y).map(|color| (color.to_argb(), bitmap.width(), bitmap.height()));
                if last == Some((wanted, 800, 1200)) {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the picture has {last:x?} and not {wanted:x}");
    }

    /// Waits until the page is drawn at its first scale. A person taps what is there to see.
    pub fn until_drawn(&self) {
        self.evaluate("requestAnimationFrame(() => requestAnimationFrame(() => { window.isDrawn = true }))");
        self.until("window.isDrawn", "true");
    }

    /// Waits until a script gives a result.
    pub fn until(&self, script: &str, wanted: &str) {
        let end = Instant::now() + PATIENCE;
        let mut now = String::new();
        while Instant::now() < end {
            now = self.evaluate(script);
            if now == wanted {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        panic!("{script} is {now}, not {wanted}");
    }
}
