//! Pages that nobody sees, and pages of an app that stands still.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_web::page::*;

use crate::book::{PATIENCE, open};

/// Counts its pictures and the beats of a fast timer, and writes down what it hears about itself.
const COUNTER: &str = "<body style='margin:0;background:lime'><script>
    frames = 0; beats = 0; heard = [];
    const next = () => { frames++; requestAnimationFrame(next) };
    requestAnimationFrame(next);
    setInterval(() => beats++, 20);
    document.addEventListener('visibilitychange', () => heard.push(document.visibilityState));
</script>";
const LIME: u32 = 0xff00_ff00;
const BLUE: u32 = 0xff00_00ff;

/// How many pictures and beats there are in a second and a half.
fn count(page: &Arc<dyn Page>) -> (u64, u64) {
    let read = || {
        let (tell, told) = std::sync::mpsc::sync_channel(1);
        page.evaluate("frames + ' ' + beats".into(), Some(Box::new(move |r| drop(tell.send(r)))));
        let text = told.recv_timeout(PATIENCE).expect("the page answers");
        let (frames, beats) = text.trim_matches('"').split_once(' ').expect("two numbers");
        (frames.parse::<u64>().unwrap(), beats.parse::<u64>().unwrap())
    };
    let before = read();
    std::thread::sleep(Duration::from_millis(1500));
    let after = read();
    (after.0 - before.0, after.1 - before.1)
}

/// Waits until a page rests. The order for it arrives a moment later, on a slow computer much later.
fn until_rest(page: &Arc<dyn Page>, name: &str) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let (frames, beats) = count(page);
        if frames <= 1 && beats < 10 {
            return;
        }
        assert!(Instant::now() < end, "{name}: {frames} pictures and {beats} beats");
    }
}

#[test]
fn a_hidden_page_rests_and_comes_back() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(COUNTER);
    s.until_colour(400, 600, LIME);
    let page = s.page.clone();
    for _ in 0..2 {
        s.evaluate("heard = []");
        page.set_sight(Sight::Hidden);
        s.until("heard.join()", "\"hidden\"");
        until_rest(&page, "hidden");
        s.evaluate("document.body.style.background = 'blue'");
        page.set_sight(Sight::Seen);
        s.until("heard.join()", "\"hidden,visible\"");
        s.until_colour(400, 600, BLUE);
        let (frames, beats) = count(&page);
        assert!(frames > 5 && beats > 10, "{frames} pictures and {beats} beats");
        s.evaluate("document.body.style.background = 'lime'");
        s.until_colour(400, 600, LIME);
    }
    // A view without a window: the page goes on, and it hears nothing.
    s.evaluate("heard = []");
    page.set_sight(Sight::Apart);
    let (frames, beats) = count(&page);
    assert!(frames > 5 && beats > 10, "{frames} pictures and {beats} beats");
    assert_eq!(s.evaluate("heard.length + document.visibilityState"), "\"0visible\"");
}

/// The browser keeps a page awake while it makes a picture of it. When the window closes before the picture is there, it never
/// comes, and the page would go on at full speed for as long as nobody sees it.
#[test]
fn a_page_rests_whatever_picture_is_on_its_way() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(COUNTER);
    s.until_colour(400, 600, LIME);
    let page = s.page.clone();
    // The page answers nobody for so many milliseconds. What the browser makes of it comes late.
    let work = |millis: u32| {
        if millis > 0 {
            let script = "setTimeout(() => { const end = performance.now() + MS; while (performance.now() < end); }); 1";
            s.evaluate(&script.replace("MS", &millis.to_string()));
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let size = |height: u32| Size { width: 800, height, density: 2.0, screen: None };
    // A new size wants a picture 80 ms later.
    let cases = [0, 40, 75, 85, 100, 130].map(|wait| (wait, 0)).into_iter().chain([(85, 1500), (130, 1500)]);
    for (round, (wait, busy)) in cases.enumerate() {
        s.evaluate("heard = []");
        work(busy);
        page.set_size(size(1160 + 20 * (round as u32 % 2)));
        std::thread::sleep(Duration::from_millis(wait));
        page.set_sight(Sight::Hidden);
        s.until("heard.join()", "\"hidden\"");
        until_rest(&page, &format!("hidden after {wait} ms, work of {busy} ms"));
        page.set_sight(Sight::Seen);
        s.until("heard.join()", "\"hidden,visible\"");
        let (frames, beats) = count(&page);
        assert!(frames > 5 && beats > 10, "{frames} pictures and {beats} beats");
    }
    // Somebody sees the page again before the answer is there. Then the window stays open, also later.
    s.evaluate("heard = []");
    work(1500);
    page.set_size(size(1200));
    std::thread::sleep(Duration::from_millis(200));
    page.set_sight(Sight::Hidden);
    std::thread::sleep(Duration::from_millis(300));
    page.set_sight(Sight::Seen);
    std::thread::sleep(Duration::from_millis(5500));
    let (frames, beats) = count(&page);
    assert!(frames > 5 && beats > 10, "{frames} pictures and {beats} beats");
    assert_eq!(s.evaluate("heard.length + document.visibilityState"), "\"0visible\"");
    s.evaluate("document.body.style.background = 'blue'");
    s.until_colour(400, 600, BLUE);
}

#[test]
fn a_page_can_begin_hidden() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.set_sight(Sight::Hidden);
    s.show(COUNTER);
    s.until("document.visibilityState", "\"hidden\"");
    s.page.set_sight(Sight::Seen);
    s.until("document.visibilityState", "\"visible\"");
    s.until_colour(400, 600, LIME);
}

/// Both pages can be in one window of the browser.
#[test]
fn a_page_rests_behind_the_window_that_it_has_opened() {
    let Some(mut s) = open(|s| (s.can_have_windows, s.opens_windows) = (true, true)) else { return };
    let second = s.host.open(s.book.clone());
    second.set_size(Size { width: 800, height: 1200, density: 2.0, screen: None });
    second.set_settings(Settings { runs_scripts: true, ..Settings::default() });
    *s.book.window.lock().unwrap() = Some(second.clone());
    s.show(COUNTER);
    s.evaluate("other = window.open('', 'other'); 1");
    s.wait("window ");
    s.evaluate(
        "other.eval(`frames = 0; beats = 0; (function next() { frames++; requestAnimationFrame(next) })();
         setInterval(() => beats++, 20)`); 1",
    );
    let first = s.page.clone();
    for (hidden, seen) in [(&first, &second), (&second, &first), (&first, &second)] {
        hidden.set_sight(Sight::Hidden);
        seen.set_sight(Sight::Seen);
        until_rest(hidden, "hidden");
        let (frames, beats) = count(seen);
        assert!(frames > 5 && beats > 10, "seen: {frames} pictures and {beats} beats");
    }
    // The first one comes to the front when the other has gone, and nobody sees it either.
    second.close();
    until_rest(&first, "alone");
    first.set_sight(Sight::Seen);
    s.until_colour(400, 600, LIME);
}

#[test]
fn a_page_stands_still_with_its_app() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(COUNTER);
    s.until_colour(400, 600, LIME);
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    // The page writes down each time at which it was awake.
    s.evaluate("times = []; setInterval(() => times.push(Date.now()), 20); 1");
    for _ in 0..2 {
        s.host.pause();
        s.host.pause();
        std::thread::sleep(Duration::from_millis(700));
        let (from, to) = (now(), now() + 1500);
        std::thread::sleep(Duration::from_millis(1700));
        s.host.resume();
        let inside = s.evaluate(&format!("times.filter(t => t >= {from} && t <= {to}).length"));
        assert_eq!(inside, "0");
        let page = s.page.clone();
        let (frames, beats) = count(&page);
        assert!(frames > 5 && beats > 10, "{frames} pictures and {beats} beats");
    }
    // An app that goes on at once finds its page awake.
    s.host.pause();
    s.host.resume();
    assert_eq!(s.evaluate("1 + 1"), "2");
    // One that ends like this ends as fast as others.
    s.host.pause();
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    s.host.end();
    assert!(start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed());
}
