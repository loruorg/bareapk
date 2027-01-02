//! Pages that begin in the small engine and go to a browser when they need one.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_gfx::text::{BreakRules, SystemFonts};
use bareapk_web::browser::{Host, Options};
use bareapk_web::cookies::Jar;
use bareapk_web::page::*;
use bareapk_web::small::Platform;
use bareapk_web::switch::Engines;

const PATIENCE: Duration = Duration::from_secs(120);

struct Ear {
    tell: Mutex<Sender<String>>,
}

impl Ear {
    fn say(&self, line: String) {
        // The test does not listen any more when it has all it wants.
        let _ = self.tell.lock().unwrap().send(line);
    }
}

impl Client for Ear {
    fn redraw(&self) {}

    fn event(&self, event: Event) {
        self.say(match event {
            Event::Started { url } => format!("started {url}"),
            Event::Finished { url } => format!("finished {url}"),
            Event::Title(title) => format!("title {title}"),
            Event::Scrolled { y, .. } => format!("scrolled {y}"),
            Event::Found { current, count, .. } => format!("found {current} {count}"),
            Event::Error { request, error, .. } => format!("error {} {error:?}", request.url),
            Event::Note(note) => format!("note {note}"),
            Event::NeedsBrowser { why } => format!("needs a browser: {why}"),
            Event::History { entries, current } => {
                let urls: Vec<_> = entries.iter().map(|e| e.url.as_str()).collect();
                format!("history {current} {}", urls.join(" "))
            }
            _ => return,
        });
    }

    fn ask(&self, _: Question) {}

    fn takes_over(&self, request: Request, reply: Reply<bool>) {
        self.say(format!("asks {}", request.url));
        reply(request.url.starts_with("app:"));
    }

    fn load(&self, request: Request, reply: Reply<Decision>) {
        let body = match request.url.as_str() {
            "file:///android_asset/help.html" => {
                "<!doctype html><title>Help</title><link rel=stylesheet href=s.css><h1 id=top>Help</h1>\
                 <p><a href='more.html#part'>More</a> and <a href='app:go'>go</a></p><p style='height:3000px'>"
            }
            "file:///android_asset/s.css" => "h1 { margin: 0; height: 100px }",
            "file:///android_asset/more.html" => {
                "<!doctype html><title>More</title><p style='height:2000px'>x</p><h2 id=part>Part</h2><p style='height:3000px'>"
            }
            _ => return reply(Decision::Fail(LoadError::FileNotFound)),
        };
        let mime = if request.url.ends_with("css") { "text/css" } else { "text/html" };
        reply(Decision::Respond(Response {
            status: 200,
            mime: Some(mime.into()),
            body: body.into(),
            ..Response::default()
        }));
    }

    fn call(&self, _: ObjectCall, reply: Reply<Result<ScriptValue, String>>) {
        reply(Ok(ScriptValue::Number(5.0)));
    }

    fn message(&self, _: u64, _: Message) {}
}

struct Session {
    page: Arc<dyn Page>,
    told: Receiver<String>,
    seen: Vec<String>,
    engines: Arc<Engines>,
    _folder: tempfile::TempDir,
}

/// `program` is a browser that does not exist, for a computer without one.
fn open(has_browser: bool) -> Option<Session> {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let folder = tempfile::tempdir().unwrap();
    let program = (!has_browser).then(|| folder.path().join("nothing"));
    let help = Some("<b>Ask me.</b>".to_owned());
    let options =
        Options { folder: folder.path().join("browser"), density: 1.0, program, help, ..Options::default() };
    let host = Host::new(options, Arc::new(Jar::open(None)));
    if has_browser && host.program().is_none() {
        eprintln!("skipped: this computer has no browser");
        return None;
    }
    let engines = Engines::new(host, move || {
        let fonts = Arc::new(SystemFonts::open(&image, None).ok()?);
        Some(Arc::new(Platform { fonts, rules: Arc::new(BreakRules::open(&image)) }))
    });
    let (tell, told) = channel();
    let page = engines.open(Arc::new(Ear { tell: Mutex::new(tell) }));
    page.set_settings(Settings { runs_scripts: true, ..Settings::default() });
    page.set_size(Size { width: 400, height: 600, density: 1.0, screen: None });
    Some(Session { page, told, seen: Vec::new(), engines, _folder: folder })
}

/// The browser writes into its folder until it has ended, so that the folder would stay.
impl Drop for Session {
    fn drop(&mut self) {
        self.engines.browser().end();
    }
}

impl Session {
    fn wait(&mut self, line: &str) {
        let end = Instant::now() + PATIENCE;
        while let Ok(next) = self.told.recv_timeout(end.saturating_duration_since(Instant::now())) {
            self.seen.push(next.clone());
            if next.starts_with(line) {
                return;
            }
        }
        panic!("no line {line:?}. There is: {:#?}", self.seen);
    }

    fn load(&self, url: &str) {
        self.page.load(Load::Url { url: url.into(), headers: Vec::new() });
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

    fn tree(&self) -> Vec<Node> {
        let (tell, told) = sync_channel(1);
        self.page.tree(Box::new(move |t| drop(tell.send(t))));
        told.recv_timeout(PATIENCE).unwrap().remove(0).children
    }
}

#[test]
fn help_needs_no_browser() {
    let Some(mut s) = open(false) else { return };
    let start = Instant::now();
    s.load("file:///android_asset/help.html");
    s.wait("finished file:///android_asset/help.html");
    eprintln!("the first page took {:?}", start.elapsed());
    assert_eq!(
        s.seen,
        [
            "history 0 file:///android_asset/help.html",
            "started file:///android_asset/help.html",
            "title Help",
            "finished file:///android_asset/help.html",
        ]
    );
    assert_eq!(s.page.engine(), EngineKind::Small);
    assert!(matches!(s.page.picture(), Picture::Drawing { .. }));
    s.page.scroll_to(0, 50);
    s.wait("scrolled 50");
    let link = s.tree().into_iter().find(|n| n.text == "More").unwrap();
    let center = (link.bounds[0] + 5, (link.bounds[1] + link.bounds[3]) / 2);
    s.tap(center.0 as f32, center.1 as f32);
    s.wait("asks file:///android_asset/more.html#part");
    s.wait("history 1 file:///android_asset/help.html file:///android_asset/more.html#part");
    s.wait("finished file:///android_asset/more.html#part");
    s.wait("scrolled 20");
    s.page.go(-1);
    s.wait("finished file:///android_asset/help.html");
    // It is where it was left.
    s.wait("scrolled 50");
    s.page.find("GO".into());
    s.wait("found 0 1");
    s.load("file:///android_asset/none.html");
    s.wait("error file:///android_asset/none.html FileNotFound");
}

#[test]
fn a_finger_moves_the_page() {
    let Some(mut s) = open(false) else { return };
    s.load("file:///android_asset/help.html");
    s.wait("finished");
    let at = |y: f32| vec![Finger { id: 0, x: 200.0, y, pressure: 1.0 }];
    // How far the page flies depends on how fast the finger was. A busy computer can make it slow, and then it comes again.
    for _ in 0..20 {
        s.page.input(Input::Touch { action: TouchAction::Down, fingers: at(500.0) });
        let mut longest = Duration::ZERO;
        for i in 1..=5 {
            let start = Instant::now();
            s.page.input(Input::Touch { action: TouchAction::Move, fingers: at(500.0 - 80.0 * i as f32) });
            std::thread::sleep(Duration::from_millis(8));
            longest = longest.max(start.elapsed());
        }
        if longest < Duration::from_millis(80) {
            break;
        }
        for i in (0..=5).rev() {
            s.page.input(Input::Touch { action: TouchAction::Move, fingers: at(500.0 - 80.0 * i as f32) });
        }
        s.page.input(Input::Touch { action: TouchAction::Cancel, fingers: Vec::new() });
        std::thread::sleep(Duration::from_millis(200));
    }
    s.page.input(Input::Touch { action: TouchAction::Up, fingers: Vec::new() });
    std::thread::sleep(Duration::from_millis(1500));
    let last: i32 =
        s.told.try_iter().filter_map(|l| l.strip_prefix("scrolled ")?.parse().ok()).last().unwrap();
    // The page follows the finger for 320 pixels, and then it flies on.
    assert!(last > 400, "the page is at {last}, and at 0 no finger was fast");
}

#[test]
fn a_page_with_a_script_goes_to_the_browser() {
    let Some(mut s) = open(true) else { return };
    s.load("file:///android_asset/help.html");
    s.wait("finished file:///android_asset/help.html");
    assert_eq!(s.page.engine(), EngineKind::Small);
    // The browser takes over what is on the screen, and nobody hears of a second load.
    s.page.scroll_to(0, 120);
    s.page.add_object("App".into(), 1, vec!["five".into()]);
    assert_eq!(
        s.evaluate("[document.title, location.href, App.five()]"),
        "[\"Help\",\"file:///android_asset/help.html\",5]"
    );
    assert_eq!(s.page.engine(), EngineKind::Browser);
    let more: Vec<String> = s.told.try_iter().collect();
    assert!(!more.iter().any(|l| l.starts_with("started") || l.starts_with("finished")), "{more:#?}");
    let data = |body: &str| Load::Data {
        body: body.into(),
        mime: "text/html".into(),
        base: Some("https://own.test/".into()),
        history: None,
    };
    s.page.load(data("<title>Script</title><script>document.title += ' ran'</script>"));
    s.wait("title Script ran");
    s.wait("finished https://own.test/");
    s.page.close();
    s.engines.browser().shut_down();
}

#[test]
fn a_page_for_tools_is_in_the_browser() {
    let Some(mut s) = open(true) else { return };
    s.engines.browser().set_debugging(true);
    s.load("file:///android_asset/help.html");
    s.wait("note a browser shows file:///android_asset/help.html: tools may look into it");
    s.wait("title Help");
    s.page.close();
}

#[test]
fn a_page_without_a_browser_is_shown_as_well_as_possible() {
    let Some(mut s) = open(false) else { return };
    s.page.load(Load::Data {
        body: "<title>Grid</title><div style='display:grid'>text</div>".into(),
        mime: "text/html".into(),
        base: None,
        history: None,
    });
    s.wait("needs a browser: about:blank may look wrong: display: grid");
    s.wait("finished about:blank");
    assert_eq!(s.tree()[0].text, "text");
    // Nobody waits for ever, and the page stays.
    let (tell, told) = std::sync::mpsc::channel();
    let next = tell.clone();
    s.page.evaluate("1 + 1".into(), Some(Box::new(move |result| tell.send(result).unwrap())));
    s.page.print((8.0, 11.0), Box::new(move |file| next.send(format!("{file:?}")).unwrap()));
    assert_eq!([told.recv().unwrap(), told.recv().unwrap()], ["null", "None"]);
    assert_eq!(s.tree()[0].text, "text");
}

#[test]
fn a_game_without_a_browser_says_what_is_missing() {
    let Some(mut s) = open(false) else { return };
    let page = "<title>Game</title><body style='background:black'><script>start()</script>";
    s.page.load(Load::Data {
        body: page.into(),
        mime: "text/html".into(),
        base: Some("app://game/".into()),
        history: None,
    });
    s.wait("needs a browser: app://game/ is not shown: the page has scripts");
    s.wait("title Game");
    s.wait("finished app://game/");
    let help = "This page needs a browser. Ask me.";
    let text = |s: &Session| s.tree().iter().map(|part| part.text.clone()).collect::<String>();
    assert_eq!(text(&s), help);

    // A page from the network is no error for the app, because the network is not what is missing.
    s.page.load(Load::Url { url: "https://bareapk.test/".into(), headers: Vec::new() });
    s.wait("needs a browser: https://bareapk.test/ is not shown: it comes from the network");
    s.wait("finished https://bareapk.test/");
    assert_eq!(text(&s), help);
}
