//! A page, its workers and its servers hear of a phone, and never of the computer.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bareapk_web::browser::Options;
use bareapk_web::page::*;

use crate::book::{Session, open_with};
use crate::servers::{http, serve};

const AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Some Phone Build/AB1C.123456.789; wv) AppleWebKit/537.36 (KHTML, \
    like Gecko) Version/4.0 Chrome/128.0.6613.88 Mobile Safari/537.36";
const LANGUAGES: &str = "de-DE,en-US";

/// What both a page and a worker can ask, as one text.
const ASK: &str = "navigator.userAgentData.getHighEntropyValues(['bitness', 'platformVersion', 'formFactors', \
    'fullVersionList', 'model']).then(hints => JSON.stringify([navigator.userAgent, navigator.platform, \
    navigator.languages, navigator.deviceMemory, hints, (1234.5).toLocaleString(), \
    Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.connection.type !== undefined]))";

fn region(options: &mut Options) {
    options.languages = Some(LANGUAGES.into());
    options.time_zone = Some("Pacific/Kiritimati".into());
}

fn phone(settings: &mut Settings) {
    settings.user_agent = Some(AGENT.into());
    settings.languages = LANGUAGES.into();
    settings.phone = Phone { memory: 12 << 30, battery_percent: 76, is_charging: false, ..Phone::default() };
}

fn open() -> Option<Session> {
    open_with(region, phone)
}

/// The text of a promise.
fn answer(s: &Session, script: &str) -> String {
    s.evaluate(&format!(
        "window.said = null; ({script}).then(text => said = text, e => said = String(e)); 1"
    ));
    s.until("said !== null", "true");
    let text: serde_json::Value = serde_json::from_str(&s.evaluate("said")).unwrap();
    text.as_str().map_or_else(|| text.to_string(), ToOwned::to_owned)
}

/// A worker with a script of its own, and what it says first.
fn from_worker(script: &str) -> String {
    let script = serde_json::json!(script);
    format!(
        "new Promise(r => {{ new Worker(URL.createObjectURL(new Blob([{script}]))).onmessage = e => r(e.data) }})"
    )
}

#[test]
fn a_page_and_its_workers_say_the_same() {
    let Some(mut s) = open() else { return };
    s.show("<p><iframe srcdoc='<p>'></iframe>");
    let page = answer(&s, ASK);
    let value: serde_json::Value = serde_json::from_str(&page).unwrap();
    assert_eq!(value[0], AGENT);
    assert_eq!((&value[1], &value[3]), (&"Linux aarch64".into(), &8.into()));
    assert_eq!(value[2], serde_json::json!(["de-DE", "en-US"]));
    let hints = &value[4];
    assert_eq!((&hints["model"], &hints["platform"]), (&"Some Phone".into(), &"Android".into()));
    assert_eq!((&hints["platformVersion"], &hints["bitness"]), (&"14.0.0".into(), &"".into()));
    assert_eq!(hints["brands"][1]["brand"], "Not;A=Brand");
    assert_eq!((&value[5], &value[6]), (&"1.234,5".into(), &"Pacific/Kiritimati".into()));
    assert_eq!(value[7], true);
    let tell = format!("{ASK}.then(text => postMessage(text))");
    assert_eq!(answer(&s, &from_worker(&tell)), page);
    // A worker can have workers.
    let inner = from_worker(&tell);
    assert_eq!(answer(&s, &from_worker(&format!("{inner}.then(text => postMessage(text))"))), page);
    assert_eq!(answer(&s, &format!("frames[0].eval({})", serde_json::json!(ASK))), page);
    assert_eq!(s.evaluate("navigator.webdriver"), "false");
}

#[test]
fn an_app_with_another_name_gives_no_details() {
    const HINTS: &str = "navigator.userAgentData.getHighEntropyValues(['model', 'platformVersion', 'fullVersionList', 'formFactors'])\
        .then(all => JSON.stringify([all.brands.length, all.mobile, all.platform, all.model, all.platformVersion, \
        all.fullVersionList.length, all.formFactors]))";
    for (name, wanted) in [
        (format!("{AGENT} App/2.0"), "[3,true,\"Android\",\"Some Phone\",\"14.0.0\",3,[\"Mobile\"]]"),
        ("Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0".into(), "[3,true,\"Android\",\"\",\"\",0,[]]"),
    ] {
        let own = |settings: &mut Settings| {
            phone(settings);
            settings.usual_agent = settings.user_agent.replace(name.clone());
        };
        let Some(mut s) = open_with(region, own) else { return };
        s.show("<p>");
        assert_eq!(answer(&s, HINTS), wanted);
        assert_eq!(answer(&s, &from_worker(&format!("{HINTS}.then(text => postMessage(text))"))), wanted);
        assert_eq!(s.evaluate("navigator.userAgent"), serde_json::json!(name).to_string());
    }
}

#[test]
fn a_page_finds_what_a_web_view_has() {
    let Some(mut s) = open() else { return };
    s.show("<p>");
    let absent = "['chrome', 'PaymentRequest', 'PressureObserver', 'XRSystem', 'FencedFrameConfig', 'PublicKeyCredential', \
        'IdentityCredential', 'OTPCredential', 'WindowControlsOverlay', 'CaptureController', 'SharedWorker', 'Notification', \
        'webkitRequestFileSystem', 'LanguageDetector', 'FileSystemObserver'].filter(name => name in window)";
    assert_eq!(s.evaluate(absent), "[]");
    let absent = "['xr', 'login', 'windowControlsOverlay', 'registerProtocolHandler', 'joinAdInterestGroup', 'usb', 'share']\
        .filter(name => name in navigator)";
    assert_eq!(s.evaluate(absent), "[]");
    assert_eq!(s.evaluate("[navigator.plugins.length, navigator.pdfViewerEnabled]"), "[0,false]");
    assert_eq!(
        s.evaluate("['orientation', 'onorientationchange', 'ontouchstart'].every(n => n in window)"),
        "true"
    );
    // What is changed looks as before.
    let own = "(() => { const own = Object.getOwnPropertyDescriptor(Navigator.prototype, 'platform').get;\
        return [own.name, own.length, String(own).includes('[native code]')] })()";
    assert_eq!(s.evaluate(own), "[\"get platform\",0,true]");
}

#[test]
fn the_screen_turns_with_the_phone() {
    const FACTS: &str = "[screen.orientation.type, screen.orientation.angle, orientation, screen.width, screen.height, \
        innerWidth, innerHeight, outerWidth, screenX, screenY]";
    let Some(mut s) = open() else { return };
    let size = |width, height, screen| Size { width, height, density: 2.0, screen: Some(screen) };
    s.page.set_size(size(800, 1100, Screen { width: 800, height: 1200, turn: 0 }));
    s.show("<meta name=viewport content='width=device-width'><script>turns = 0; onorientationchange = () => turns++</script>");
    assert_eq!(s.evaluate(FACTS), "[\"portrait-primary\",0,0,400,600,400,550,400,0,0]");
    s.page.set_size(size(1200, 700, Screen { width: 1200, height: 800, turn: 1 }));
    s.until(FACTS, "[\"landscape-primary\",90,90,600,400,600,350,600,0,0]");
    s.until("turns", "1");
    s.page.set_size(size(1200, 700, Screen { width: 1200, height: 800, turn: 3 }));
    s.until("[screen.orientation.type, orientation]", "[\"landscape-secondary\",-90]");
    // The usual position of a tablet is the wide one.
    s.page.set_size(size(1200, 700, Screen { width: 1200, height: 800, turn: 0 }));
    s.until("[screen.orientation.type, orientation]", "[\"landscape-primary\",0]");
}

#[test]
fn the_battery_is_that_of_the_phone() {
    const BATTERY: &str =
        "navigator.getBattery().then(b => [b.level, b.charging, b.chargingTime, b.dischargingTime].join())";
    let Some(mut s) = open() else { return };
    s.show("<p><iframe srcdoc='<p>'></iframe>");
    let frame = format!("frames[0].eval({})", serde_json::json!(BATTERY));
    assert_eq!(answer(&s, BATTERY), "0.76,false,Infinity,Infinity");
    assert_eq!(answer(&s, &frame), "0.76,false,Infinity,Infinity");
    let hear = "navigator.getBattery().then(b => { window.heard = []; for (const kind of ['levelchange', 'chargingchange', \
        'chargingtimechange']) b.addEventListener(kind, e => heard.push(e.type + ' ' + b.level)); return 'ok' })";
    assert_eq!(answer(&s, hear), "ok");
    let mut settings = Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() };
    phone(&mut settings);
    settings.phone.battery_percent = 40;
    s.page.set_settings(settings.clone());
    s.until("heard", "[\"levelchange 0.4\"]");
    (settings.phone.battery_percent, settings.phone.is_charging) = (100, true);
    s.page.set_settings(settings);
    s.until("heard.length", "4");
    assert_eq!(answer(&s, BATTERY), "1,true,0,Infinity");
    assert_eq!(answer(&s, &frame), "1,true,0,Infinity");
    // The next document begins with it.
    s.show("<p>");
    assert_eq!(answer(&s, BATTERY), "1,true,0,Infinity");
}

/// All pages are in one process, and it has one time zone.
#[test]
fn another_page_ends_and_the_region_stays() {
    const REGION: &str = "[(1234.5).toLocaleString(), Intl.DateTimeFormat().resolvedOptions().timeZone]";
    let Some(mut s) = open() else { return };
    s.show("<p>");
    let wanted = "[\"1.234,5\",\"Pacific/Kiritimati\"]";
    for round in 0..4 {
        let next = s.host.open(s.book.clone());
        next.set_size(Size { width: 800, height: 1200, density: 2.0, screen: None });
        let mut settings = Settings { runs_scripts: true, ..Settings::default() };
        phone(&mut settings);
        next.set_settings(settings);
        // The older one goes, which has set the region.
        let old = std::mem::replace(&mut s.page, next);
        s.show("<p>next");
        assert_eq!(s.evaluate(REGION), wanted, "round {round}");
        old.close();
        drop(old);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(s.evaluate(REGION), wanted, "after round {round}");
    }
}

#[test]
fn devices_have_no_names_of_the_computer() {
    let Some(mut s) = open() else { return };
    s.show("<p>");
    let names = answer(
        &s,
        "navigator.mediaDevices.enumerateDevices().then(all => JSON.stringify(all.map(d => d.label + d.deviceId)))",
    );
    let names: Vec<String> = serde_json::from_str(&names).unwrap();
    assert!(names.len() <= 3 && names.iter().all(String::is_empty), "{names:?}");
}

/// The WebGL of a canvas on the page, and of one in a worker.
#[test]
fn the_card_is_that_of_the_phone() {
    const CARD: &str = "(gl => { const names = gl.getSupportedExtensions(), info = gl.getExtension('WEBGL_debug_renderer_info'); \
        return JSON.stringify([gl.getParameter(0x9245), gl.getParameter(0x9246), gl.getParameter(gl.MAX_TEXTURE_SIZE), \
        names.filter(name => /s3tc|bptc/.test(name)), gl.getExtension('WEBGL_compressed_texture_s3tc'), \
        names.includes('EXT_texture_filter_anisotropic'), navigator.hardwareConcurrency, gl.getError()]) })";
    let card = |settings: &mut Settings| {
        phone(settings);
        settings.phone.processors = Some(9);
        settings.phone.graphics = Some(Graphics {
            vendor: "Some Maker".into(),
            renderer: "Some Card 7".into(),
            extensions: vec!["GL_EXT_texture_filter_anisotropic".into(), "GL_EXT_color_buffer_float".into()],
            limits: [("GL_MAX_TEXTURE_SIZE".to_owned(), 4096)].into(),
        });
    };
    let Some(mut s) = open_with(region, card) else { return };
    s.show("<canvas>");
    let wanted = "[\"Some Maker\",\"Some Card 7\",4096,[],null,true,9,0]";
    for kind in ["webgl", "webgl2"] {
        let page = format!("Promise.resolve({CARD}(document.createElement('canvas').getContext('{kind}')))");
        assert_eq!(answer(&s, &page), wanted);
        let worker = format!("postMessage({CARD}(new OffscreenCanvas(8, 8).getContext('{kind}')))");
        assert_eq!(answer(&s, &from_worker(&worker)), wanted);
    }
}

/// Minutes that each clock of a page or of a worker is ahead of that of the computer.
fn clocks(s: &Session, now: &str) -> Vec<i64> {
    let text = answer(s, now);
    let all: Vec<f64> = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}"));
    let own = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as f64;
    all.into_iter().map(|time| ((time - own) / 60_000.0).round() as i64).collect()
}

#[test]
fn a_page_has_the_time_of_the_phone() {
    const DAY: i64 = 24 * 60;
    // Each way to ask for the time, in milliseconds.
    const ALL: &str = "[Date.now(), new Date().getTime(), Date.parse(Date()), new (class extends Date {})().getTime(), \
        performance.timeOrigin + performance.now(), globalThis.Temporal ? Temporal.Now.instant().epochMilliseconds : Date.now(), \
        globalThis.Temporal ? Temporal.Now.zonedDateTimeISO('UTC').epochMilliseconds : Date.now(), \
        new File([], 'a').lastModified, Date.parse(new Intl.DateTimeFormat('en-US', { dateStyle: 'short', \
        timeStyle: 'medium' }).format())]";
    let now = format!("Promise.resolve(JSON.stringify({ALL}))");
    let wrong = |settings: &mut Settings| {
        phone(settings);
        settings.phone.clock_offset = -400 * DAY * 60_000;
    };
    let Some(mut s) = open_with(region, wrong) else { return };
    s.show(&format!(
        "<iframe srcdoc='<p>'></iframe><script>worker = new Worker(URL.createObjectURL(new Blob([`onmessage = () => \
         postMessage(JSON.stringify({ALL}))`]))); ask = () => new Promise(r => {{ worker.onmessage = e => r(e.data); \
         worker.postMessage(1) }})</script>"
    ));
    assert_eq!(clocks(&s, &now), [-400 * DAY; 9]);
    assert_eq!(clocks(&s, "ask()"), [-400 * DAY; 9]);
    assert_eq!(clocks(&s, &format!("frames[0].eval({})", serde_json::json!(now))), [-400 * DAY; 9]);
    assert_eq!(
        s.evaluate(
            "[new Date(5).getTime(), new Date(2020, 1, 2, 3).getHours(), new Date() instanceof Date, \
            new Date().constructor === Date, Date.UTC(1970, 0, 2), Date.length, Date.name]"
        ),
        "[5,3,true,true,86400000,7,\"Date\"]"
    );
    // The end of a cookie is by the clock of the phone too, and the browser compares it with its own.
    s.evaluate("document.cookie = 'kept=1; expires=' + new Date(Date.now() + 864e5).toUTCString()");
    s.evaluate("document.cookie = 'gone=1; expires=' + new Date(Date.now() - 864e5).toUTCString()");
    assert_eq!(s.evaluate("document.cookie"), "\"kept=1\"");
    // Somebody sets the clock. Waiting takes as long as before, and the document has not begun at another time.
    s.evaluate("from = performance.now(); setTimeout(() => { passed = performance.now() - from }, 1500)");
    let mut settings = Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() };
    wrong(&mut settings);
    settings.phone.clock_offset = 90 * 60_000;
    s.page.set_settings(settings);
    s.until("Math.round((Date.now() - performance.timeOrigin) / 864e5)", "400");
    let mut wanted = [90; 9];
    wanted[4] = -400 * DAY;
    assert_eq!(clocks(&s, &now), wanted);
    assert_eq!(clocks(&s, "ask()"), wanted);
    s.until("window.passed >= 1500 && passed < 20000", "true");
}

#[test]
fn a_page_without_a_clock_of_its_own_stays_as_it_is() {
    let Some(mut s) = open() else { return };
    s.show("<p>");
    assert_eq!(
        s.evaluate("[String(Date), String(Date.now), String(File)].every(f => /function \\w+\\(/.test(f))"),
        "true"
    );
    let mut settings = Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() };
    phone(&mut settings);
    settings.phone.clock_offset = 3_600_000;
    s.page.set_settings(settings);
    s.until("Math.round((Date.now() - performance.timeOrigin - performance.now()) / 6e4)", "60");
}

#[test]
fn a_page_feels_how_the_phone_is_held() {
    let Some(mut s) = open() else { return };
    s.show("<script>count = 0; ondevicemotion = e => { count++; pull = e.accelerationIncludingGravity; own = e.acceleration };\
        ondeviceorientation = e => { held = [Math.round(e.beta), Math.round(e.gamma)] }</script>");
    s.until("window.count > 20 && Math.round(pull.z * 10)", "98");
    s.until("window.held", "[0,0]");
    let upright = [0.0, 9.80665, 0.0];
    s.page.set_motion(Motion { acceleration: [2.0, 9.80665, 0.0], gravity: upright, turning: [0.0; 3] });
    s.until("[Math.round(pull.x), Math.round(pull.y * 10), Math.round(own.x)]", "[2,98,2]");
    s.until("held[0]", "90");
}

#[test]
fn a_page_follows_the_phone() {
    let Some(mut s) = open() else { return };
    s.show(
        "<script>seen = []; watch = navigator.geolocation.watchPosition(p => seen.push([p.coords.latitude, p.coords.altitude, \
         p.coords.speed, p instanceof GeolocationPosition]), e => seen.push(e.code))</script>",
    );
    s.until("seen", "[[52.5,null,null,true]]");
    let at = Location {
        latitude: 48.25,
        longitude: 11.5,
        accuracy: 4.0,
        altitude: Some(520.0),
        ..Location::default()
    };
    s.page.set_location(Some(Location { speed: Some(3.0), heading: Some(90.0), ..at }));
    s.until("seen[1]", "[48.25,520,3,true]");
    // Nobody knows the place any more.
    s.page.set_location(None);
    s.until("seen[2]", "2");
    s.evaluate("navigator.geolocation.clearWatch(watch)");
    s.page.set_location(Some(at));
    s.evaluate("navigator.geolocation.getCurrentPosition(p => window.last = p.coords.longitude)");
    s.until("window.last", "13.25");
    assert_eq!(s.evaluate("seen.length"), "3");
    s.book.refuses_location.store(true, Relaxed);
    s.evaluate("navigator.geolocation.getCurrentPosition(() => 0, e => window.error = [e.code, e instanceof GeolocationPositionError])");
    s.until("window.error", "[1,true]");
}

#[test]
fn a_page_knows_the_kind_of_network() {
    const KIND: &str = "[navigator.connection.type, navigator.connection.effectiveType, \
        String(navigator.connection.downlinkMax), navigator.onLine]";
    let Some(mut s) = open() else { return };
    s.show("<p>");
    assert_eq!(s.evaluate(KIND), "[\"wifi\",\"4g\",\"Infinity\",true]");
    let mut settings = Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() };
    phone(&mut settings);
    settings.phone.network = Network::Mobile { generation: 4 };
    s.page.set_settings(settings);
    s.until(KIND, "[\"cellular\",\"4g\",\"100\",true]");
}

#[test]
fn servers_hear_the_phone() {
    let Some(mut s) = open() else { return };
    s.book.has_network.store(true, Relaxed);
    let heard: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let note = heard.clone();
    let port = serve(move |line, head, _| {
        let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
        let body = match path.as_str() {
            "/" => "<script>new Worker('/one.js').onmessage = e => { document.title = e.data }</script>",
            "/one.js" => "new Worker('/two.js').onmessage = e => postMessage(e.data)",
            "/two.js" => "fetch('/words').then(() => postMessage('done'))",
            _ => "",
        };
        let kind = if path.ends_with(".js") { "text/javascript" } else { "text/html" };
        note.lock().unwrap().push((path, head.to_ascii_lowercase()));
        http("200 OK", &format!("Content-Type: {kind}\r\n"), body)
    });
    s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/"), headers: Vec::new() });
    s.wait("title done");
    let heard = heard.lock().unwrap();
    for wanted in ["/", "/one.js", "/two.js", "/words"] {
        let (_, head) = heard.iter().find(|(path, _)| path == wanted).unwrap();
        let of =
            |name: &str| head.lines().find_map(|l| l.strip_prefix(&format!("{name}: "))).unwrap_or_default();
        assert_eq!(of("user-agent"), AGENT.to_ascii_lowercase(), "{wanted}: {head}");
        assert_eq!(of("accept-language"), "de-de,de;q=0.9,en-us;q=0.8,en;q=0.7", "{wanted}: {head}");
        for (name, value) in [("sec-ch-ua-platform", "\"android\""), ("sec-ch-ua-mobile", "?1")] {
            assert!(["", value].contains(&of(name)), "{wanted}: {head}");
        }
        assert!(!head.contains("headless") && !head.contains("x86"), "{wanted}: {head}");
    }
}

#[test]
fn a_service_worker_says_what_its_page_says() {
    let Some(s) = open() else { return };
    s.book.has_network.store(true, Relaxed);
    let port = serve(move |line, _, _| {
        let script = format!("onmessage = e => {ASK}.then(text => e.source.postMessage(text))");
        let page = "<script>navigator.serviceWorker.onmessage = e => { window.said = e.data };\
            navigator.serviceWorker.register('/worker.js').then(() => navigator.serviceWorker.ready)\
            .then(r => r.active.postMessage('go'))</script>";
        if line.contains("/worker.js") {
            http("200 OK", "Content-Type: text/javascript\r\n", &script)
        } else {
            http("200 OK", "Content-Type: text/html\r\n", page)
        }
    });
    s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/"), headers: Vec::new() });
    s.until("typeof window.said", "\"string\"");
    let worker: serde_json::Value = serde_json::from_str(&s.evaluate("said")).unwrap();
    assert_eq!(worker.as_str().unwrap(), answer(&s, ASK));
}
