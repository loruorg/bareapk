//! Pages in the browser of this computer. Without one, each test says so and ends.

mod book;
mod cursor;
mod ending;
mod files;
mod memory;
mod network;
mod phone;
mod pictures;
mod rest;
mod servers;
mod sight;
mod swipe;
mod tools;
mod typing;

use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use bareapk_web::page::*;
use book::{Book, PATIENCE, open};

#[test]
fn pages_have_the_time_of_the_device() {
    let zone = |o: &mut bareapk_web::browser::Options| o.time_zone = Some("Pacific/Kiritimati".into());
    let Some(mut s) = book::open_with(zone, |_| {}) else { return };
    s.show("<p>");
    assert_eq!(s.evaluate("new Date(Date.UTC(2026, 0, 1)).getHours()"), "14");
}

#[test]
fn sound_waits_for_a_touch_where_the_app_wants_it() {
    for needs_gesture in [true, false] {
        let Some(mut s) = open(|s| s.needs_gesture_for_media = needs_gesture) else { return };
        s.show("<script>sound = new AudioContext()</script>");
        if needs_gesture {
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(s.evaluate("sound.state"), "\"suspended\"");
        } else {
            s.until("sound.state", "\"running\"");
        }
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
    let order = ["history", "started", "visited", "title One", "console Log a 1", "visible", "finished"];
    let places: Vec<_> = order.iter().map(|o| lines.iter().position(|l| l.starts_with(o))).collect();
    assert!(places.is_sorted() && places[0].is_some(), "{lines:#?}");
    assert!(lines.contains(&"history 0 https://own.test/shown".to_owned()), "{lines:#?}");
}

#[test]
fn a_title_does_not_wait_for_the_end_of_its_page() {
    const LATE: &str = "https://own.test/late.js";
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<title>One</title>");
    // The page never ends, because its script never comes.
    s.book.slow.lock().unwrap().push(LATE.into());
    s.book.file(
        "https://own.test/two",
        "text/html",
        "<title>Two</title><p>text<script src=late.js></script>",
    );
    s.page.load(Load::Url { url: "https://own.test/two".into(), headers: Vec::new() });
    s.wait("title Two");
    let lines = s.book.lines.lock().unwrap().clone();
    assert!(!lines.contains(&"finished https://own.test/two".to_owned()), "{lines:#?}");
    // The entry of the page before keeps its name.
    let titles = s.book.titles.lock().unwrap().clone();
    assert_eq!((titles.len(), titles[0].as_str()), (2, "One"));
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
    s.show("<style>#d{display:block;height:3000px}</style><a id=a href=two.html>a</a><a id=b href=https://taken.test/x>b</a><a id=c href=myapp://do>c</a><a id=d href=two.html target=_blank>d</a>");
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
    // A scale that comes after the scroll would move the page once more.
    assert_eq!(s.evaluate("Math.round(visualViewport.pageTop * visualViewport.scale)"), "250");
    s.page.go(-1);
    s.wait("finished https://own.test/dir/page.html");
    assert_eq!(s.evaluate("document.links.length"), "4");
    // Without windows, a link for a new one uses this one.
    s.until_drawn();
    s.tap(400.0, 600.0);
    s.wait("asks https://own.test/dir/two.html");
    s.wait("finished https://own.test/dir/two.html");
}

#[test]
fn a_script_ends_before_the_next_page_comes() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.add_object("App".into(), 7, vec!["add".into()]);
    s.show("<p>First");
    let mut lost = Vec::new();
    for n in 0..12 {
        // It draws a large page, as an app does that shows a note in another theme.
        let script = format!(
            "document.body.innerHTML = '<p>text</p>'.repeat(4000); document.body.offsetHeight; \
             Promise.resolve().then(() => App.add({n})); 'done {n}'"
        );
        let (tell, told) = sync_channel(1);
        s.page.evaluate(script, Some(Box::new(move |result| tell.send(result).unwrap())));
        s.show(&format!("<p>Next {n}"));
        let result = told.recv_timeout(PATIENCE).unwrap();
        let calls = s.book.lines.lock().unwrap().iter().filter(|l| l.starts_with("call 7 add")).count();
        if result != format!("\"done {n}\"") || calls != n + 1 {
            lost.push((n, result, calls));
        }
    }
    assert!(lost.is_empty(), "{lost:?}");
}

/// On a slow computer also a short script takes longer than a moment.
#[test]
fn a_slow_script_ends_before_the_next_page_comes() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.add_object("App".into(), 7, vec!["add".into(), "slow".into()]);
    s.show("<p>First");
    // It works, waits for the embedder for a moment, and works again.
    let script = "const work = () => { for (const end = Date.now() + 1300; Date.now() < end;) {} };
        work(); App.slow(); work(); App.add(1); 'done'";
    let (tell, told) = sync_channel(1);
    s.page.evaluate(script.into(), Some(Box::new(move |result| tell.send(result).unwrap())));
    s.show("<p>Next");
    assert_eq!(told.recv_timeout(PATIENCE).unwrap(), "\"done\"");
    assert!(s.book.lines.lock().unwrap().iter().any(|line| line.starts_with("call 7 add")));
}

/// Nobody closes the dialog, and the app wants another page.
#[test]
fn an_open_dialog_does_not_hold_up_the_next_page() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<p>First");
    s.book.ignores_dialogs.store(true, std::sync::atomic::Ordering::Relaxed);
    s.page.evaluate("alert('one'); 'done'".into(), None);
    s.wait("dialog Alert one");
    let start = Instant::now();
    s.show("<p>Next");
    assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    assert_eq!(s.evaluate("document.body.textContent"), "\"Next\"");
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
fn a_script_of_the_app_waits_for_that_of_the_page() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.add_object("App".into(), 7, vec!["slow".into()]);
    s.show("<script>log = []; setTimeout(() => { App.slow(); log.push('page') }, 30)</script>");
    s.wait("call 7 slow");
    s.evaluate("log.push('app')");
    assert_eq!(s.evaluate("log"), "[\"page\",\"app\"]");
}

/// Some pages keep the document still, and their body scrolls.
#[test]
fn a_long_page_scrolls_from_the_tree() {
    let Some(mut s) = open(|_| {}) else { return };
    let still = "html{height:100%;overflow:hidden}body{height:100%;overflow:auto}";
    for (style, place) in [("", "scrollY"), (still, "document.body.scrollTop")] {
        s.show(&format!("<style>body{{margin:0}}{style}</style><p style='height:4000px'>long</p>"));
        let (tell, told) = sync_channel(1);
        s.page.tree(Box::new(move |t| drop(tell.send(t))));
        let tree = told.recv_timeout(PATIENCE).unwrap();
        assert!(tree[0].is_scrollable, "{style}");
        s.page.act(tree[0].id, NodeAction::ScrollForward);
        s.until(&format!("{place} > 100"), "true");
    }
}

/// An address for another program goes to the embedder. The browser would ask a question of its own that nobody can see,
/// and then the page would hear of no tap any more.
#[test]
fn the_browser_starts_no_other_program() {
    let ways = [
        "<a href='own://a'>",
        "<a href='mailto:a@own.test'>",
        "<a href='own://a' target=_blank>",
        "<a href='own://a' onclick='event.stopPropagation()'>",
        "<a onclick=\"location.href = 'own://a'\">",
        "<a onclick=\"setTimeout(() => location.assign('own://a'), 20)\">",
        "<a onclick=\"window.open('own://a')\">",
        "<a onclick=\"document.forms[0].submit()\">",
        "<a onclick=\"f.src = 'own://a'\">",
        "<a onclick=\"const g = document.createElement('iframe'); g.setAttribute('src', 'own://a'); document.body.append(g)\">",
    ];
    let Some(mut s) = open(|_| {}) else { return };
    s.book.taken.lock().unwrap().extend(["own:".into(), "mailto:".into()]);
    for way in ways {
        s.show(&format!(
            "<style>*{{margin:0}}a,button{{display:block;height:300px;width:100%}}</style>{way}go</a>\
             <button onclick='n++'>count</button><form action='own://a'></form><iframe id=f></iframe><script>n = 0</script>"
        ));
        s.tap(400.0, 300.0);
        let line = s.wait("asks ");
        assert!(
            line.starts_with("asks own://a") || line.starts_with("asks mailto:a@own.test"),
            "{way}: {line}"
        );
        s.tap(400.0, 900.0);
        s.until("n", "1");
        std::thread::sleep(Duration::from_millis(400));
        s.tap(400.0, 900.0);
        s.until("n", "2");
        let lines = s.book.lines.lock().unwrap();
        assert!(!lines[s.seen..].iter().any(|l| l.starts_with("asks")), "{way}: {:#?}", &lines[s.seen..]);
    }
}

/// Many pages forbid styles from others, and found words are coloured there too.
#[test]
fn found_words_have_a_colour() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<meta http-equiv=Content-Security-Policy content=\"style-src 'none'\"><p>needle<p>needle");
    s.page.find("needle".into());
    s.wait("found 0 2");
    let end = Instant::now() + PATIENCE;
    loop {
        if let Picture::Pixels { bitmap, .. } = s.page.picture() {
            let has = |wanted: u32| {
                (0..200).any(|y| (0..200).any(|x| bitmap.pixel(x, y).is_some_and(|c| c.to_argb() == wanted)))
            };
            if has(0xffff_ff00) && has(0xffff_9632) {
                break;
            }
        }
        assert!(Instant::now() < end, "no found word has its colour");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The first script of a page can call the app at once. The app has heard of the page by then.
#[test]
fn a_page_is_there_before_its_first_call() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.add_object("App".into(), 7, vec!["add".into()]);
    s.page.listen(50, "bridge".into(), vec!["https://own.test".into()]);
    for _ in 0..20 {
        let start = s.book.lines.lock().unwrap().len();
        s.show("<script>bridge.postMessage('first'); early = App.add()</script>");
        assert_eq!(s.evaluate("early"), "0.5");
        s.wait("message 50");
        let lines = s.book.lines.lock().unwrap()[start..].to_vec();
        let at = |name: &str| lines.iter().position(|l| l.starts_with(name)).expect(name);
        assert!(at("started") < at("call 7 add") && at("started") < at("message 50"), "{lines:#?}");
        assert!(at("history") < at("started"), "{lines:#?}");
    }
}

/// The embedder is asked about links, and never about what it has ordered itself.
#[test]
fn orders_are_no_questions() {
    let Some(mut s) = open(|_| {}) else { return };
    for name in ["one", "two", "three"] {
        s.book.file(&format!("https://own.test/{name}"), "text/html", &format!("<title>{name}</title>"));
    }
    s.book.taken.lock().unwrap().push("https://own.test".into());
    let load = |s: &book::Session, name: &str| {
        s.page.load(Load::Url { url: format!("https://own.test/{name}"), headers: Vec::new() });
    };
    for _ in 0..5 {
        load(&s, "one");
        load(&s, "two");
        s.wait("finished https://own.test/two");
        // The second one comes at the moment when the first one is there.
        load(&s, "one");
        s.wait("started https://own.test/one");
        load(&s, "three");
        s.wait("finished https://own.test/three");
        s.until("document.title", "\"three\"");
        s.page.reload();
        s.wait("visited https://own.test/three true");
        s.page.go(-1);
        s.wait("finished https://own.test/one");
    }
    let lines = s.book.lines.lock().unwrap().clone();
    assert!(!lines.iter().any(|l| l.starts_with("asks")), "{lines:#?}");
    s.evaluate("location.href = 'https://own.test/two'");
    s.wait("asks https://own.test/two redirect=false taken=true");
}

/// A request of the browser for the first page can come after the news that the second one has taken its place.
#[test]
fn a_second_order_is_no_question_either() {
    let Some(mut s) = open(|_| {}) else { return };
    for name in ["one", "two"] {
        s.book.file(&format!("https://own.test/{name}"), "text/html", &format!("<title>{name}</title>"));
    }
    s.book.taken.lock().unwrap().push("https://own.test".into());
    for i in 0..60 {
        s.page.load(Load::Url { url: "https://own.test/one".into(), headers: Vec::new() });
        // In the middle of this time the browser begins with the first page.
        std::thread::sleep(Duration::from_micros(i * 250));
        s.page.load(Load::Url { url: "https://own.test/two".into(), headers: Vec::new() });
        s.wait("finished https://own.test/two");
    }
    let lines = s.book.lines.lock().unwrap();
    assert_eq!(lines.iter().find(|l| l.starts_with("asks")), None);
}

/// A person who types and taps, in all the ways in which apps use a page.
#[test]
fn no_tap_is_lost() {
    /// Whether the page may name its width, what it calls when words come and when the button is pressed, whether words
    /// were selected before.
    const KINDS: [(bool, &str, &str, bool); 6] = [
        (true, "", "", false),
        (false, "", "", false),
        (false, "", "App.pressed(i.value);", false),
        (false, "", "", true),
        (false, "", "App.pressed(i.value);", true),
        (true, "App.slow(i.value)", "App.pressed(i.value);", false),
    ];
    let mut lost = Vec::new();
    for (wide, words, press, selects) in KINDS {
        let Some(mut s) = open(|s| s.wide_viewport = wide) else { return };
        if !press.is_empty() {
            s.page.add_object("App".into(), 7, vec!["pressed".into(), "slow".into()]);
        }
        s.show(&format!(
            "<style>*{{margin:0;box-sizing:border-box}}input,button,p{{display:block;height:60px;width:100%}}</style>\
             <p>Words</p><input id=i oninput='{words}'><button id=b onclick='{press}count++'>press</button>\
             <script>count = 0</script>"
        ));
        s.until_drawn();
        if selects {
            let (tell, told) = sync_channel(1);
            s.page.input(Input::Touch {
                action: TouchAction::Down,
                fingers: vec![Finger { id: 0, x: 20.0, y: 30.0, pressure: 1.0 }],
            });
            s.page.select_at(20.0, 30.0, Box::new(move |is_there| tell.send(is_there).unwrap()));
            assert!(told.recv_timeout(PATIENCE).unwrap());
            s.page.input(Input::Touch { action: TouchAction::Cancel, fingers: vec![] });
            s.tap(700.0, 1100.0);
        }
        // A person needs a moment between two things, and it matters for what the browser takes for a double tap.
        for (n, pause) in (1..).zip([0, 330, 0, 330, 450]) {
            s.tap(400.0, 180.0);
            s.until("document.activeElement.id", "\"i\"");
            std::thread::sleep(Duration::from_millis(pause));
            s.page.input(Input::Text("Zo".into()));
            s.page.input(Input::Text("ë".into()));
            s.tap(400.0, 300.0);
            let end = Instant::now() + Duration::from_secs(5);
            while s.evaluate("count") != n.to_string() {
                if Instant::now() > end {
                    lost.push((wide, words, press, selects, pause, s.evaluate("[count, i.value]")));
                    s.evaluate(&format!("count = {n}"));
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(s.evaluate("i.value"), format!("\"{}\"", "Zoë".repeat(n)));
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

/// A page that calls the app all the time stands still very often, and hears of each tap all the same.
#[test]
fn a_page_that_calls_all_the_time_gets_taps() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page.add_object("App".into(), 7, vec!["tick".into()]);
    s.show(
        "<meta name=viewport content='width=device-width'><body style='height:100vh'><script>seen = [0, 0, 0];\
         ['touchstart', 'touchend', 'click'].forEach((k, i) => addEventListener(k, () => seen[i]++));\
         setInterval(() => App.tick(), 4)</script>",
    );
    for _ in 0..60 {
        s.tap(400.0, 300.0);
        std::thread::sleep(Duration::from_millis(23));
    }
    s.until("seen", "[60,60,60]");
}

/// While somebody uses a page, its scripts wait for objects in another way, which the rules of a page can forbid.
#[test]
fn calls_after_a_tap_have_their_answers() {
    for rule in ["", "<meta http-equiv=Content-Security-Policy content=\"connect-src 'none'\">"] {
        let Some(mut s) = open(|_| {}) else { return };
        s.page.add_object("App".into(), 7, vec!["add".into(), "slow".into(), "fail".into()]);
        s.show(&format!(
            "{rule}<body style='height:100vh'><script>all = [App.add()]; onclick = () => {{\
             all.push(App.add(1), App.slow(), App.add(1, 2)); try {{ App.fail() }} catch (e) {{ all.push(e.message) }} }}</script>"
        ));
        for n in 1..4 {
            s.tap(400.0, 300.0);
            s.until("all.length", &(1 + 4 * n).to_string());
        }
        let one = ",1.5,null,2.5,\"no good\"";
        assert_eq!(s.evaluate("all"), format!("[0.5{}]", one.repeat(3)));
    }
}

/// An app hears of an error and goes on at once, before the page with the words of the error is there.
#[test]
fn an_error_leaves_the_next_page_alone() {
    let Some(mut s) = open(|_| {}) else { return };
    for n in 0..10 {
        s.page.load(Load::Url { url: format!("https://gone.test/{n}"), headers: Vec::new() });
        s.wait(&format!("error https://gone.test/{n}"));
        s.page.load(Load::Url {
            url: format!("data:text/html,<title>t{n}</title><p id=x>{n}"),
            headers: Vec::new(),
        });
        s.wait("finished data:text/html");
        assert_eq!(s.evaluate("x.textContent"), format!("\"{n}\""));
    }
}

/// The browser shows a page of its own with the words of an error. Its end comes a moment later, when the app may be on its way already.
#[test]
fn an_error_ends_once() {
    let Some(mut s) = open(|_| {}) else { return };
    for n in 0..24 {
        let (gone, slow) = (format!("https://gone.test/{n}"), format!("https://own.test/slow{n}"));
        s.book.slow.lock().unwrap().push(slow.clone());
        s.page.load(Load::Url { url: gone.clone(), headers: Vec::new() });
        s.wait(&format!("finished {gone}"));
        std::thread::sleep(Duration::from_millis(2 * n));
        s.page.load(Load::Url { url: slow.clone(), headers: Vec::new() });
        s.wait(&format!("nothing for {slow}"));
        std::thread::sleep(Duration::from_millis(150));
        let end = format!("finished {gone}");
        let ends = s.book.lines.lock().unwrap().iter().filter(|line| **line == end).count();
        assert_eq!(ends, 1, "{n}");
    }
}

/// A page that has just come takes no gesture yet.
#[test]
fn a_new_page_can_be_zoomed() {
    let Some(mut s) = open(|_| {}) else { return };
    for _ in 0..5 {
        s.show("<meta name=viewport content='width=device-width'><p>zoom");
        s.page.zoom_by(2.0, None);
        s.until("Math.round(visualViewport.scale * 10)", "20");
    }
}

/// The browser knows no addresses of content providers.
#[test]
fn a_provider_can_give_a_page() {
    let Some(mut s) = open(|_| {}) else { return };
    let page = "<title>kept</title><img id=i src=one.svg><a id=a href='content://own.pages/next'>next</a>";
    s.book.file("content://own.pages/page?x=1", "text/html", page);
    s.book.file("content://own.pages/next", "text/html", "<title>next</title>");
    let picture = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>";
    s.book.file("content://own.pages/one.svg", "image/svg+xml", picture);
    // The page is in the browser already.
    s.show("first");
    s.page.load(Load::Url { url: "content://own.pages/page?x=1".into(), headers: Vec::new() });
    s.wait("history 1 https://own.test/shown content://own.pages/page?x=1");
    s.wait("title kept");
    s.wait("finished content://own.pages/page?x=1");
    s.until("i.naturalWidth", "9");
    s.evaluate("a.click()");
    s.wait("asks content://own.pages/next");
    s.wait("finished content://own.pages/next");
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
    s.show(
        "<style>*{margin:0}button{display:block;width:100%;height:300px}</style><button onclick='f.click()'>file</button>\
         <button onclick=\"window.open('https://own.test/new')\">window</button><input type=file accept='image/*,.pdf' id=f>",
    );
    s.until_drawn();
    s.evaluate("navigator.geolocation.getCurrentPosition(p => window.at = p.coords.latitude)");
    s.wait("position https://own.test");
    s.until("window.at", "52.5");
    // A script of the app is no touch of a person, and only after one a page may open something.
    assert_eq!(s.evaluate("f.click(); navigator.userActivation.hasBeenActive"), "false");
    assert!(!s.book.lines.lock().unwrap().iter().any(|line| line.starts_with("files")));
    s.tap(400.0, 300.0);
    s.wait("files [\"image/*\", \".pdf\"] false");
    s.until("f.files[0] && f.files[0].name", "\"Cargo.toml\"");
    let book = Arc::new(Book::default());
    book.file(
        "https://own.test/new",
        "text/html",
        "<title>New</title><script>opener.child = document.URL</script>",
    );
    let other = s.host.open(book.clone());
    other.set_size(Size { width: 800, height: 1200, density: 2.0, screen: None });
    other.set_settings(Settings { runs_scripts: true, ..Settings::default() });
    *s.book.window.lock().unwrap() = Some(other.clone());
    s.tap(400.0, 900.0);
    s.wait("window https://own.test/new true");
    s.until("window.child", "\"https://own.test/new\"");
    // The empty document with which a window begins is no page for the embedder.
    let end = Instant::now() + PATIENCE;
    let ends = loop {
        let lines = book.lines.lock().unwrap().clone();
        if let Some(at) = lines.iter().position(|l| l.starts_with("finished")) {
            break lines[..=at].to_vec();
        }
        assert!(Instant::now() < end, "{lines:#?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(ends.last().unwrap(), "finished https://own.test/new", "{ends:#?}");
    assert!(ends.contains(&"title New".to_owned()), "{ends:#?}");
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

#[test]
fn a_page_has_only_what_a_phone_has() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<script>'use strict'; window.speechSynthesis = { speak: () => 'by the app' }</script>");
    assert_eq!(s.evaluate("speechSynthesis.speak()"), "\"by the app\"");
    let absent = "['Notification', 'PushManager', 'SharedWorker', 'showOpenFilePicker', 'showSaveFilePicker',\
        'EyeDropper', 'documentPictureInPicture', 'PresentationRequest', 'Translator', 'LanguageModel']";
    assert_eq!(s.evaluate(&format!("{absent}.filter(n => n in window)")), "[]");
    let absent = "['share', 'usb', 'hid', 'serial', 'bluetooth', 'presentation', 'mediaSession']";
    assert_eq!(s.evaluate(&format!("{absent}.filter(n => n in navigator)")), "[]");
    assert_eq!(s.evaluate("typeof Worker + typeof navigator.serviceWorker"), "\"functionobject\"");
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
    // Another process of the browser tells the page who it is, so this can come later.
    s.until("[navigator.userAgentData.platform, navigator.userAgentData.mobile]", "[\"Android\",true]");
    s.until("navigator.userAgent.includes('Test Build/1; wv')", "true");
    let end = Instant::now() + PATIENCE;
    while s.evaluate(height).parse::<f64>().unwrap() < before * 1.8 {
        assert!(Instant::now() < end, "the letters stay {before} high");
        std::thread::sleep(Duration::from_millis(50));
    }
    // The next page has large letters too, and it is still as wide as the view, whatever it wants.
    s.show("<!doctype html><meta name=viewport content='width=1200'><p id=p style='font-size:16px'>text</p>");
    s.until("innerWidth", "400");
    assert!(s.evaluate(height).parse::<f64>().unwrap() >= before * 1.8);
}

#[test]
fn a_finger_that_rests_selects_a_word() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<body style='margin:0;font:20px/40px sans-serif'><p style='margin:0'>Wonderful morning</p>\
         <a href='#there'>A link</a><div id=game style='height:100px'>game</div>\
         <script>game.addEventListener('touchstart', e => e.preventDefault(), { passive: false })</script>",
    );
    let ask = |ask: &dyn Fn(Reply<bool>)| {
        let (tell, told) = sync_channel(1);
        ask(Box::new(move |is_so| tell.send(is_so).unwrap()));
        told.recv_timeout(PATIENCE).unwrap()
    };
    assert!(!ask(&|r| s.page.select_at(40.0, 120.0, r)), "a link is no word to select");
    assert!(!ask(&|r| s.page.select_at(700.0, 1000.0, r)), "there is nothing");
    assert!(ask(&|r| s.page.select_at(40.0, 40.0, r)));
    assert_eq!(s.wait("selected"), "selected \"Wonderful\"");
    s.page.select_to(700.0, 40.0);
    assert_eq!(s.wait("selected"), "selected \"Wonderful morning\"");
    s.page.clear_selection();
    assert_eq!(s.wait("selected"), "selected \"\"");
    s.page.select_all();
    assert!(s.wait("selected").contains("morning"));

    let finger = |y: f32| Input::Touch {
        action: TouchAction::Down,
        fingers: vec![Finger { id: 0, x: 40.0, y, pressure: 1.0 }],
    };
    let up = || Input::Touch { action: TouchAction::Up, fingers: vec![] };
    s.page.input(finger(200.0));
    let end = Instant::now() + PATIENCE;
    while ask(&|r| s.page.is_touch_free(r)) {
        assert!(Instant::now() < end, "the page has taken the touch");
    }
    s.page.input(up());
    s.page.input(finger(40.0));
    while !ask(&|r| s.page.is_touch_free(r)) {
        assert!(Instant::now() < end, "the page has not taken this touch");
    }
    s.page.input(up());
}

#[test]
fn a_page_becomes_a_file() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<h1>For paper</h1>");
    let (tell, told) = sync_channel(1);
    s.page.print((8.27, 11.69), Box::new(move |file| drop(tell.send(file))));
    let file = told.recv_timeout(PATIENCE).unwrap().expect("a PDF file");
    assert!(file.starts_with(b"%PDF-"), "{:?}", String::from_utf8_lossy(&file[..file.len().min(20)]));
}

#[test]
fn a_page_begins_at_its_scale() {
    let wide = |s: &Settings| Settings { wide_viewport: true, ..s.clone() };
    let Some(mut s) = open(|_| {}) else { return };
    let base = Settings { runs_scripts: true, ..Settings::default() };
    let plain = "<body style='margin:0'><p>No word about its width</p>";
    s.show(plain);
    assert_eq!(s.evaluate("innerWidth"), "980");
    s.until("visualViewport.scale", "1");
    s.page.set_settings(Settings { overview: true, ..wide(&base) });
    s.show(plain);
    s.until("Math.round(visualViewport.scale * 980)", "400");
    s.page.set_settings(Settings { initial_scale: 300, ..wide(&base) });
    s.show("<meta name=viewport content='width=device-width'><p>As large as the app wants</p>");
    s.until("visualViewport.scale", "1.5");
}

#[test]
fn pages_live_side_by_side() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<title>first</title><script>n = 0; (function next() { n++; requestAnimationFrame(next) })()</script>");
    let book = Arc::new(Book::default());
    let other = s.host.open(book.clone());
    other.set_size(Size { width: 300, height: 200, density: 2.0, screen: None });
    other.set_settings(Settings { runs_scripts: true, ..Settings::default() });
    other.load(Load::Data {
        body: "<div id=container></div><script>container.textContent = 'filled'; document.title = 'second'</script>".into(),
        mime: "text/html".into(),
        base: None,
        history: None,
    });
    let end = Instant::now() + PATIENCE;
    while !book.lines.lock().unwrap().iter().any(|l| l == "title second") {
        assert!(Instant::now() < end, "{:#?}", book.lines.lock().unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
    // The first page is not behind the second one, so it still draws.
    let count = || s.evaluate("n").parse::<u32>().unwrap();
    let before = count();
    while count() < before + 5 {
        assert!(Instant::now() < end, "the first page has stopped");
        std::thread::sleep(Duration::from_millis(20));
    }
    other.close();
}
