//! Pages in the browser of this computer. Without one, each test says so and ends.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_web::browser::{Host, Options};
use bareapk_web::cookies::Jar;
use bareapk_web::page::*;

const PATIENCE: Duration = Duration::from_secs(20);

/// An embedder that writes down what it hears and answers from tables.
#[derive(Default)]
struct Book {
    lines: Mutex<Vec<String>>,
    files: Mutex<HashMap<String, Response>>,
    /// Addresses that the embedder takes over.
    taken: Mutex<Vec<String>>,
    tell: Mutex<Option<Sender<()>>>,
    window: Mutex<Option<Arc<dyn Page>>>,
    has_network: std::sync::atomic::AtomicBool,
}

impl Book {
    fn write(&self, line: String) {
        self.lines.lock().unwrap().push(line);
        if let Some(tell) = &*self.tell.lock().unwrap() {
            let _ = tell.send(());
        }
    }

    fn file(&self, url: &str, mime: &str, body: &str) {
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
    fn redraw(&self) {}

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
            Event::Console { level, text, line, .. } => format!("console {level:?} {text} {line}"),
            Event::Scrolled { x, y } => format!("scrolled {x} {y}"),
            Event::Download { url, disposition, mime, length } => {
                format!("download {url} {disposition} {mime} {length}")
            }
            Event::Found { current, count, .. } => format!("found {current} {count}"),
            Event::Editing(Some(e)) => format!("editing {:?} {:?} {}", e.text, e.selection, e.kind),
            Event::Editing(None) => "editing ended".into(),
            Event::History { entries, current } => {
                let urls: Vec<_> = entries.iter().map(|e| e.url.as_str()).collect();
                format!("history {current} {}", urls.join(" "))
            }
            Event::Note(text) => format!("note {text}"),
            Event::Gone { crashed } => format!("gone {crashed}"),
            Event::Closed => "closed".into(),
            Event::Fullscreen(on) => format!("fullscreen {on}"),
            Event::Progress(_) | Event::Scale(_) | Event::ContentSize { .. } => return,
            Event::Icon(_) | Event::TouchIcon { .. } => return,
        });
    }

    fn ask(&self, question: Question) {
        match question {
            Question::Dialog { kind, text, default, reply, .. } => {
                self.write(format!("dialog {kind:?} {text} {default}"));
                reply(Some("typed".into()));
            }
            Question::Login { host, realm, is_first, reply } => {
                self.write(format!("login {host} {realm} {is_first}"));
                reply(is_first.then(|| ("me".into(), "word".into())));
            }
            Question::Position { origin, reply } => {
                self.write(format!("position {origin}"));
                reply(Some((52.5, 13.25, 10.0)));
            }
            Question::Window { url, has_gesture, reply, .. } => {
                self.write(format!("window {url} {has_gesture}"));
                reply(self.window.lock().unwrap().take());
            }
            Question::Files { accept, is_multiple, reply, .. } => {
                self.write(format!("files {accept:?} {is_multiple}"));
                reply(Some(vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")]));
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
        let answer = self.files.lock().unwrap().get(&request.url).cloned();
        if let Some(header) = request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("x-own")) {
            self.write(format!("header {}", header.1));
        }
        let has_network = self.has_network.load(std::sync::atomic::Ordering::Relaxed);
        let other = if has_network { Decision::Continue } else { Decision::Fail(LoadError::NameNotResolved) };
        reply(answer.map_or(other, Decision::Respond));
    }

    fn call(&self, call: ObjectCall, reply: Reply<Result<ScriptValue, String>>) {
        self.write(format!("call {} {} {:?} {}", call.object, call.method, call.arguments, call.origin));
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

struct Session {
    book: Arc<Book>,
    page: Arc<dyn Page>,
    host: Arc<Host>,
    told: Receiver<()>,
    seen: usize,
    _folder: tempfile::TempDir,
}

/// A page of 400 x 600 pixels at twice the density of a page.
fn open(change: impl FnOnce(&mut Settings)) -> Option<Session> {
    let folder = tempfile::tempdir().unwrap();
    let options = Options { folder: folder.path().join("browser"), density: 2.0, ..Options::default() };
    let host = Host::new(options, Arc::new(Jar::open(None)));
    if host.program().is_none() {
        eprintln!("skipped: this computer has no browser");
        return None;
    }
    let book = Arc::new(Book::default());
    let (tell, told) = channel();
    *book.tell.lock().unwrap() = Some(tell);
    let page = host.open(book.clone());
    page.set_size(Size { width: 800, height: 1200, density: 2.0 });
    let mut settings = Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() };
    change(&mut settings);
    page.set_settings(settings);
    Some(Session { book, page, host, told, seen: 0, _folder: folder })
}

impl Session {
    /// Waits for a line that begins so, after those that were seen before.
    fn wait(&mut self, start: &str) -> String {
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

    fn show(&mut self, html: &str) {
        self.seen = self.book.lines.lock().unwrap().len();
        self.page.load(Load::Data {
            body: html.into(),
            mime: "text/html".into(),
            base: Some("https://own.test/dir/page.html".into()),
            history: Some("https://own.test/shown".into()),
        });
        let start = self.seen;
        self.wait("finished https://own.test/dir/page.html");
        // What came while the page was loaded can be waited for after this.
        self.seen = start;
    }

    fn evaluate(&self, script: &str) -> String {
        let (tell, told) = sync_channel(1);
        self.page.evaluate(script.into(), Some(Box::new(move |r| drop(tell.send(r)))));
        told.recv_timeout(PATIENCE).expect("the script has a result")
    }

    fn tap(&self, x: f32, y: f32) {
        let finger = Finger { id: 0, x, y, pressure: 1.0 };
        self.page.input(Input::Touch { action: TouchAction::Down, fingers: vec![finger] });
        self.page.input(Input::Touch { action: TouchAction::Up, fingers: vec![] });
    }

    /// Waits until a script gives a result.
    fn until(&self, script: &str, wanted: &str) {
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

#[test]
fn a_document_from_memory_has_its_base() {
    let Some(mut s) = open(|s| s.wide_viewport = false) else { return };
    s.book.file("https://own.test/dir/style.css", "text/css", "h1 { color: rgb(1, 2, 3) }");
    s.show("<title>One</title><link rel=stylesheet href=style.css><h1>Hello</h1><script>console.log('a', 1)</script>");
    assert_eq!(s.evaluate("getComputedStyle(document.querySelector('h1')).color"), "\"rgb(1, 2, 3)\"");
    assert_eq!(
        s.evaluate("[location.href, origin, innerWidth, devicePixelRatio]"),
        "[\"https://own.test/dir/page.html\",\"https://own.test\",400,2]"
    );
    assert_eq!(s.evaluate("nothing.at.all"), "null");
    let lines = s.book.lines.lock().unwrap().clone();
    let order = ["history", "started", "visited", "console Log a 1", "title One", "visible", "finished"];
    let places: Vec<_> = order.iter().map(|o| lines.iter().position(|l| l.starts_with(o))).collect();
    assert!(places.is_sorted() && places[0].is_some(), "{lines:#?}");
    assert!(lines.contains(&"history 0 https://own.test/shown".to_owned()), "{lines:#?}");
}

#[test]
fn scripts_call_objects_and_wait() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.add_object("App".into(), 7, vec!["add".into(), "fail".into(), "child".into()]);
    s.show("<script>window.early = App.add(1, 'x', [true, null])</script><iframe srcdoc='<script>parent.inner = App.add()</script>'></iframe>");
    s.wait("call 7 add [Number(1.0), Text(\"x\"), List([Bool(true), Null])] https://own.test");
    assert_eq!(s.evaluate("early"), "3.5");
    assert_eq!(s.evaluate("(() => { try { App.fail() } catch (e) { return e.message } })()"), "\"no good\"");
    assert_eq!(s.evaluate("App.child().name()"), "\"child nine\"");
    s.until("window.inner", "0.5");
    // Each call gets its own answer, also right after a new document came.
    for _ in 0..10 {
        s.show(
            "<script>window.all = []; for (let i = 0; i < 12; i++) all.push(App.add(...Array(i)))</script>",
        );
        let wanted: Vec<String> = (0..12).map(|i| format!("{i}.5")).collect();
        assert_eq!(s.evaluate("all"), format!("[{}]", wanted.join(",")));
    }
    let start = Instant::now();
    assert_eq!(
        s.evaluate("(() => { let x = 0; for (let i = 0; i < 100; i++) x += App.add(i); return x })()"),
        "150"
    );
    eprintln!("a call takes {:?}", start.elapsed() / 100);
    // A statement of the page itself does not stop it.
    assert_eq!(s.evaluate("(() => { debugger; return 5 })()"), "5");
}

#[test]
fn links_go_through_the_embedder() {
    let Some(mut s) = open(|_| {}) else { return };
    s.book.file(
        "https://own.test/dir/two.html",
        "text/html",
        "<title>Two</title><p style='height:5000px'>two",
    );
    s.book.taken.lock().unwrap().push("https://taken.test".into());
    s.book.taken.lock().unwrap().push("myapp:".into());
    s.show("<a id=a href=two.html>a</a><a id=b href=https://taken.test/x>b</a><a id=c href=myapp://do>c</a><a id=d href=two.html target=_blank>d</a>");
    s.evaluate("document.getElementById('b').click()");
    s.wait("asks https://taken.test/x redirect=false taken=true");
    s.evaluate("document.getElementById('c').click()");
    s.wait("asks myapp://do redirect=false taken=true");
    assert_eq!(s.evaluate("location.pathname"), "\"/dir/page.html\"");
    s.evaluate("document.getElementById('a').click()");
    s.wait("asks https://own.test/dir/two.html redirect=false taken=false");
    s.wait("history 1 https://own.test/shown https://own.test/dir/two.html");
    s.wait("finished https://own.test/dir/two.html");
    s.page.scroll_to(0, 500);
    s.wait("scrolled 0 500");
    s.page.go(-1);
    s.wait("finished https://own.test/dir/page.html");
    assert_eq!(s.evaluate("document.links.length"), "4");
    // Without windows, a link for a new one uses this one.
    s.evaluate("document.getElementById('d').click()");
    s.wait("asks https://own.test/dir/two.html");
    s.wait("finished https://own.test/dir/two.html");
}

#[test]
fn what_cannot_be_loaded_is_told() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page
        .load(Load::Url { url: "https://gone.test/".into(), headers: vec![("X-Own".into(), "yes".into())] });
    s.wait("header yes");
    s.wait("started https://gone.test/");
    s.wait("error https://gone.test/ NameNotResolved net::ERR_NAME_NOT_RESOLVED");
    s.wait("finished https://gone.test/");
    s.until("document.title", "\"Webpage not available\"");
    s.show("<img src=missing.png>");
    s.wait("error https://own.test/dir/missing.png");
    let lines = s.book.lines.lock().unwrap().clone();
    assert!(!lines.iter().any(|l| l.contains("favicon") || l.starts_with("asks")), "{lines:#?}");
}

#[test]
fn a_person_uses_a_page() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<style>*{margin:0}</style><meta name=viewport content='width=device-width'>\
         <button style='width:200px;height:50px' onclick='this.textContent=prompt(\"Name?\",\"x\")'>press</button>\
         <input id=i style='display:block;width:200px;height:40px' placeholder=City><a href=#end>To the end</a>\
         <p>needle</p><p style='height:3000px'></p><p>nee<b>dle</b></p><p id=end>end</p>",
    );
    s.tap(100.0, 50.0);
    s.wait("dialog Prompt Name? x");
    s.until("document.querySelector('button').textContent", "\"typed\"");
    s.tap(100.0, 140.0);
    s.wait("editing \"\" (0, 0) text");
    s.page.input(Input::Compose { text: "Zo".into(), cursor: 2 });
    s.page.input(Input::Text("Zoë".into()));
    s.wait("editing \"Zoë\" (3, 3) text");
    s.page.input(Input::Delete { before: 1, after: 0 });
    s.wait("editing \"Zo\" (2, 2) text");
    let (tell, told) = sync_channel(1);
    s.page.tree(Box::new(move |t| drop(tell.send(t))));
    let tree = told.recv_timeout(PATIENCE).unwrap();
    let parts = &tree[0].children;
    let button = parts.iter().find(|n| n.role == Role::Button).unwrap();
    assert_eq!((button.text.as_str(), button.bounds, button.is_clickable), ("typed", [0, 0, 400, 100], true));
    let field = parts.iter().find(|n| n.role == Role::Field).unwrap();
    assert_eq!((field.text.as_str(), field.hint.as_str(), field.name.as_str()), ("Zo", "City", "i"));
    let link = parts.iter().find(|n| n.role == Role::Link).unwrap();
    assert_eq!((link.text.as_str(), link.url.as_str()), ("To the end", "https://own.test/dir/page.html#end"));
    assert_eq!(parts.iter().filter(|n| n.text == "needle").count(), 2, "{parts:#?}");
    s.page.find("NEEDLE".into());
    s.wait("found 0 2");
    s.page.find_next(true);
    s.wait("found 1 2");
    s.page.act(link.id, NodeAction::Click);
    s.wait("visited https://own.test/dir/page.html#end false");
    s.wait("scrolled 0");
}

#[test]
fn pictures_come() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<style>*{margin:0}</style><body style='background:rgb(10,200,30)'><p style='height:2000px'>");
    let end = Instant::now() + PATIENCE;
    let color = loop {
        if let Picture::Pixels { bitmap, .. } = s.page.picture()
            && let Some(color) = bitmap.pixel(400, 600)
            && color.to_argb() != 0xffff_ffff
        {
            assert_eq!((bitmap.width(), bitmap.height()), (800, 1200));
            break color.to_argb();
        }
        assert!(Instant::now() < end, "no picture came");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(color, 0xff0a_c81e);
}

#[test]
fn messages_go_both_ways() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.listen(50, "bridge".into(), vec!["https://own.test".into()]);
    s.page.listen(51, "hidden".into(), vec!["https://other.test".into()]);
    s.page.add_script(1, "window.first = document.readyState".into(), vec!["*".into()]);
    s.page.add_script(2, "window.second = 1".into(), vec!["https://other.test".into()]);
    s.show("<script>bridge.onmessage = e => bridge.postMessage('got ' + e.data);bridge.postMessage('hi');\
            onmessage = e => { window.data = e.data; e.ports[0].onmessage = m => e.ports[0].postMessage('port ' + m.data) }</script>");
    s.wait("message 50 \"hi\" true");
    assert_eq!(
        s.evaluate("[typeof hidden, first, typeof second]"),
        "[\"undefined\",\"loading\",\"undefined\"]"
    );
    s.page.open_channel(1, 2);
    let to_window = Message { text: Some("start".into()), ports: vec![2], ..Message::default() };
    s.page.post_to_window(to_window, "*".into());
    s.page.post_to_port(1, Message { text: Some("ping".into()), ..Message::default() });
    s.wait("message 1 \"port ping\"");
    assert_eq!(s.evaluate("data"), "\"start\"");
}

#[test]
fn a_page_asks_for_things() {
    let Some(mut s) = open(|s| s.can_have_windows = true) else { return };
    s.show("<input type=file accept='image/*,.pdf' id=f><div id=d style='width:100px;height:100px'>");
    s.evaluate("navigator.geolocation.getCurrentPosition(p => window.at = p.coords.latitude)");
    s.wait("position https://own.test");
    s.until("window.at", "52.5");
    s.evaluate("f.click()");
    s.wait("files [\"image/*\", \".pdf\"] false");
    s.until("f.files[0] && f.files[0].name", "\"Cargo.toml\"");
    let book = Arc::new(Book::default());
    book.file("https://own.test/new", "text/html", "<script>opener.child = document.URL</script>");
    let other = s.host.open(book.clone());
    other.set_size(Size { width: 800, height: 1200, density: 2.0 });
    other.set_settings(Settings { runs_scripts: true, ..Settings::default() });
    *s.book.window.lock().unwrap() = Some(other.clone());
    s.evaluate("open('https://own.test/new')");
    s.wait("window https://own.test/new true");
    s.until("window.child", "\"https://own.test/new\"");
    other.close();
}

#[test]
fn pages_without_scripts_are_seen_too() {
    let Some(mut s) = open(|s| s.runs_scripts = false) else { return };
    s.show("<title>Quiet</title><script>document.title='loud'</script><p style='height:3000px'>text");
    s.page.scroll_to(0, 700);
    s.wait("scrolled 0 700");
    assert!(s.book.lines.lock().unwrap().contains(&"title Quiet".to_owned()));
}

#[test]
fn the_browser_keeps_no_secret_from_the_jar() {
    let Some(mut s) = open(|_| {}) else { return };
    s.host.cookies().set("https://own.test/", "before=1");
    s.show("<script>document.cookie = 'after=2; max-age=1000'</script>");
    assert_eq!(s.evaluate("document.cookie"), "\"after=2; before=1\"");
    s.host.read_cookies();
    assert_eq!(s.host.cookies().get("https://own.test/dir/").as_deref(), Some("after=2; before=1"));
}

/// A server for one test. It answers each request with a function of its first line and its headers.
fn serve(answer: impl Fn(&str, &str, &str) -> String + Send + 'static) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (mut text, mut part) = (String::new(), [0; 4096]);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            // The body is as long as the header says.
            let rest = loop {
                let Ok(count) = stream.read(&mut part) else { break String::new() };
                text.push_str(&String::from_utf8_lossy(&part[..count]));
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    if count == 0 {
                        break String::new();
                    }
                    continue;
                };
                let head = head.to_ascii_lowercase();
                let length =
                    head.split("content-length: ").nth(1).and_then(|l| l.lines().next()?.parse().ok());
                if count == 0 || body.len() >= length.unwrap_or(0) {
                    break body.to_owned();
                }
            };
            let (line, head) = text.split_once("\r\n").unwrap_or((&text, ""));
            // The browser may open a connection before it needs one.
            if !line.is_empty() {
                let _ = stream.write_all(answer(line, head, &rest).as_bytes());
            }
        }
    });
    port
}

fn http(status: &str, headers: &str, body: &str) -> String {
    let length = body.len();
    format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n{headers}\r\n{body}")
}

/// Lets requests for the network through.
fn open_with_network() -> Option<Session> {
    let s = open(|_| {})?;
    s.book.has_network.store(true, std::sync::atomic::Ordering::Relaxed);
    Some(s)
}

#[test]
fn servers_ask_for_passwords() {
    let Some(mut s) = open_with_network() else { return };
    let port = serve(|_, head, _| {
        // `me:word`.
        if head.contains("Basic bWU6d29yZA==") {
            http("200 OK", "Content-Type: text/html\r\n", "<title>Inside</title>")
        } else {
            http("401 Unauthorized", "WWW-Authenticate: Basic realm=\"Club\"\r\n", "no")
        }
    });
    s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/"), headers: Vec::new() });
    s.wait("login 127.0.0.1 Club true");
    s.wait("title Inside");
}

#[test]
fn forms_redirects_and_downloads() {
    let Some(mut s) = open_with_network() else { return };
    s.book.taken.lock().unwrap().push("myapp:".into());
    let port = serve(|line, head, body| {
        let page = |text: &str| http("200 OK", "Content-Type: text/html\r\n", text);
        let path = line.split(' ').nth(1).unwrap_or_default();
        match path {
            "/form" => page(&format!("<title>{} {body}</title>", line.split(' ').next().unwrap_or_default())),
            "/headers" => {
                page(&format!("<title>{}</title>", if head.contains("X-Own: yes") { "own" } else { "none" }))
            }
            "/away" => http("302 Found", "Location: /form\r\n", ""),
            "/app" => http("302 Found", "Location: myapp://code?x=1\r\n", ""),
            "/file" => http(
                "200 OK",
                "Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\n",
                "12345",
            ),
            _ => http("404 Not Found", "Content-Type: text/html\r\n", "<title>Nothing</title>"),
        }
    });
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    s.page.load(Load::Post { url: url("/form"), body: b"a=1&b=2".to_vec() });
    s.wait("title POST a=1&b=2");
    s.page.load(Load::Url { url: url("/headers"), headers: vec![("X-Own".into(), "yes".into())] });
    s.wait("title own");
    s.page.load(Load::Url { url: url("/away"), headers: Vec::new() });
    s.wait(&format!("asks {} redirect=true taken=false", url("/form")));
    s.wait("title GET ");
    s.page.load(Load::Url { url: url("/app"), headers: Vec::new() });
    s.wait("asks myapp://code?x=1 redirect=true taken=true");
    s.page.load(Load::Url { url: url("/file"), headers: Vec::new() });
    s.wait(&format!("download {} attachment; filename=\"a.pdf\" application/pdf 5", url("/file")));
    s.page.load(Load::Url { url: url("/none"), headers: Vec::new() });
    s.wait(&format!("http 404 {}", url("/none")));
    s.wait("title Nothing");
}

#[test]
fn settings_change_the_page() {
    let Some(mut s) = open(|s| s.wide_viewport = false) else { return };
    s.show("<!doctype html><meta name=viewport content='width=device-width'><p id=p style='font-size:16px'>text</p>");
    let height = "Math.round(p.getBoundingClientRect().height * 10) / 10";
    let before: f64 = s.evaluate(height).parse().unwrap();
    let mut settings = Settings { runs_scripts: true, text_zoom: 200, is_dark: true, ..Settings::default() };
    settings.user_agent =
        Some("Mozilla/5.0 (Linux; Android 14; Test Build/1; wv) Chrome/120.0.0.0 Mobile".into());
    s.page.set_settings(settings);
    s.until("matchMedia('(prefers-color-scheme: dark)').matches", "true");
    assert_eq!(
        s.evaluate("[navigator.userAgentData.platform, navigator.userAgentData.mobile]"),
        "[\"Android\",true]"
    );
    assert!(s.evaluate("navigator.userAgent").contains("Test Build/1; wv"));
    let end = Instant::now() + PATIENCE;
    while s.evaluate(height).parse::<f64>().unwrap() < before * 1.8 {
        assert!(Instant::now() < end, "the letters stay {before} high");
        std::thread::sleep(Duration::from_millis(50));
    }
}
