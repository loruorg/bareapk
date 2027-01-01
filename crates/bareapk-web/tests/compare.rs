//! The pages of `tests/pages` in the small engine and in the browser of this computer, element by element.
//!
//! Only on Linux can a browser use the fonts of the platform, so only there both must agree. The result says how far apart
//! they are. `PAGE=name` picks one page and prints every element of it.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bareapk_gfx::text::{BreakRules, SystemFonts};
use bareapk_web::browser::{Host, Options};
use bareapk_web::cookies::Jar;
use bareapk_web::page::*;
use bareapk_web::small::{Platform, Source};

const PATIENCE: Duration = Duration::from_secs(120);
const SIZE: Size = Size { width: 824, height: 1600, density: 2.0, screen: None };
/// Pixels of the screen. Browsers count in parts of a pixel that the small engine does not have.
const TOLERANCE: f64 = 3.0;
/// A page with letters that the browser of a computer takes from other fonts than a phone.
const OTHER_FONTS: (&str, f64) = ("languages", 60.0);

/// Hears what a page tells, as a short text for each event.
struct Ear(Mutex<Sender<String>>);

impl Client for Ear {
    fn redraw(&self) {}

    fn event(&self, event: Event) {
        let _ = self.0.lock().unwrap().send(format!("{event:?}"));
    }

    fn ask(&self, _: Question) {}

    fn takes_over(&self, _: Request, reply: Reply<bool>) {
        reply(false);
    }

    fn load(&self, _: Request, reply: Reply<Decision>) {
        reply(Decision::Fail(LoadError::FileNotFound));
    }

    fn call(&self, _: ObjectCall, reply: Reply<Result<ScriptValue, String>>) {
        reply(Ok(ScriptValue::Undefined));
    }

    fn message(&self, _: u64, _: Message) {}
}

/// Name and place of each element that is a box of its own, by its number in the document.
type Places = Vec<Option<(String, [f64; 4])>>;

fn in_browser(host: &Arc<Host>, html: &str) -> Places {
    let (tell, told) = channel();
    let page = host.open(Arc::new(Ear(Mutex::new(tell))));
    page.set_size(SIZE);
    page.set_settings(Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() });
    page.load(Load::Data {
        body: html.into(),
        mime: "text/html".into(),
        base: Some("https://own.test/".into()),
        history: None,
    });
    let mut heard = Vec::new();
    while !heard.last().is_some_and(|event: &String| event.starts_with("Finished")) {
        heard.push(
            told.recv_timeout(PATIENCE).unwrap_or_else(|_| panic!("the page does not end: {heard:#?}")),
        );
    }
    let script = "[...document.querySelectorAll('*')].map(e => {\
        const s = getComputedStyle(e), b = e.getBoundingClientRect();\
        const isBox = !['none', 'inline', 'contents'].includes(s.display) && !s.display.startsWith('table-row')\
            && !s.display.startsWith('table-header') && !s.display.startsWith('table-column');\
        return isBox ? [e.localName, b.left * 2, b.top * 2, b.right * 2, b.bottom * 2] : null })";
    let (tell, told) = sync_channel(1);
    page.evaluate(script.into(), Some(Box::new(move |r| drop(tell.send(r)))));
    let answer = told.recv_timeout(PATIENCE).expect("the script has a result");
    page.close();
    /// The name of an element, and where it is: left, top, right, bottom.
    type Place = (String, f64, f64, f64, f64);
    let all: Vec<Option<Place>> = serde_json::from_str(&answer).expect(&answer);
    all.into_iter().map(|e| e.map(|(name, l, t, r, b)| (name, [l, t, r, b]))).collect()
}

/// The largest distance of all elements, and the lines that tell about them.
fn compare(own: &Places, browser: &Places) -> (f64, Vec<String>) {
    let (mut most, mut lines) = (0.0f64, Vec::new());
    assert_eq!(own.len(), browser.len(), "both parsers find the same elements");
    for (number, (a, b)) in own.iter().zip(browser).enumerate() {
        let (Some((name, a)), Some((_, b))) = (a, b) else { continue };
        let apart = a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        most = most.max(apart);
        let mark = if apart > TOLERANCE { "!!" } else { "  " };
        let places = |p: &[f64; 4]| p.map(|v| format!("{v:.1}")).join(" ");
        lines.push(format!("{mark} {number:3} {name:10} own {:32} browser {:32}", places(a), places(b)));
    }
    (most, lines)
}

#[test]
fn both_engines_agree() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let options = Options {
        folder: folder.path().join("browser"),
        density: 2.0,
        fonts: Some(image.join("fonts")),
        ..Options::default()
    };
    let host = Host::new(options, Arc::new(Jar::open(None)));
    if host.program().is_none() {
        eprintln!("skipped: this computer has no browser");
        return;
    }
    if host.program().is_some_and(|program| program.snap.is_some()) {
        eprintln!("skipped: a browser in a snap has fonts of its own");
        return;
    }
    let fonts = Arc::new(SystemFonts::open(&image, None).unwrap());
    let platform = Arc::new(Platform { fonts, rules: Arc::new(BreakRules::open(&image)) });
    let settings = Settings { wide_viewport: true, ..Settings::default() };
    let only = std::env::var("PAGE").ok();
    let mut pages: Vec<PathBuf> =
        std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pages"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
    pages.sort();
    let mut failed = Vec::new();
    for path in pages {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        if only.as_ref().is_some_and(|only| *only != name) {
            continue;
        }
        let html = std::fs::read_to_string(&path).unwrap();
        // Pages without a viewport are as wide as on a computer, which the small engine leaves to a browser.
        let html = if html.contains("viewport") {
            html
        } else {
            html.replacen("<body", "<meta name=viewport content='width=device-width'><body", 1)
        };
        let source = Source::read(&html, "https://own.test/", &settings, &mut |_| Ok(None));
        let mut drawn = source.draw(&platform, SIZE, &settings, "");
        assert!(drawn.doubts.is_empty(), "{name}: {:?}", drawn.doubts);
        let own = source.places(&mut drawn);
        let allowed = if name == OTHER_FONTS.0 { OTHER_FONTS.1 } else { TOLERANCE };
        let (most, lines) = compare(&own, &in_browser(&host, &html));
        eprintln!("{name}: {} elements, at most {most:.1} pixels apart", lines.len());
        if only.is_some() {
            lines.iter().for_each(|l| eprintln!("{l}"));
        } else if most > allowed {
            lines.iter().filter(|l| l.starts_with("!!")).take(6).for_each(|l| eprintln!("{l}"));
        }
        if most > allowed {
            failed.push(name);
        }
    }
    host.end();
    assert!(failed.is_empty(), "not alike: {failed:?}");
}
