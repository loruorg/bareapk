//! Documents from memory that have no address: `loadData`, and `loadDataWithBaseURL` without a base.

use std::time::Duration;

use bareapk_web::page::*;

use crate::book::{Session, open};

const DATA: &str = "data:text/html;charset=utf-8,";
const BLANK: &str = "about:blank";

fn data(html: &str) -> Load {
    Load::Url { url: format!("{DATA}{}", html.replace('%', "%25").replace('#', "%23")), headers: Vec::new() }
}

fn based(html: &str, base: Option<&str>) -> Load {
    Load::Data { body: html.into(), mime: "text/html".into(), base: base.map(str::to_owned), history: None }
}

fn show(s: &mut Session, load: Load, name: &str) {
    s.seen = s.book.lines.lock().unwrap().len();
    s.page.load(load);
    s.wait(&format!("finished {name}"));
}

/// A browser starts other programs for links that a page without an origin cannot stop.
#[test]
fn they_start_no_program() {
    // If the browser fails to hold it back, the mail program must not open on the computer of a person.
    let is_alone = cfg!(target_os = "linux") || std::env::var_os("CI").is_some();
    let file = "file:///android_asset/page.html";
    let Some(mut s) = open(|_| {}) else { return };
    s.book.taken.lock().unwrap().extend(["own:".into(), "mailto:".into(), "tel:".into()]);
    for (way, url) in [
        ("location = 'own://a'", "own://a"),
        ("setTimeout(() => location.assign('own://b'), 20)", "own://b"),
        ("window.open('own://c')", "own://c"),
        ("document.forms[0].submit()", "own://d?"),
        ("document.links[0].click()", "own://e"),
        ("location = 'mailto:a@own.test?subject=x%20y'", "mailto:a@own.test?subject=x%20y"),
        ("location.assign('tel:123')", "tel:123"),
        ("document.links[1].click()", "mailto:b@own.test"),
    ] {
        if !is_alone && !url.starts_with("own:") {
            continue;
        }
        let html = format!(
            "<style>*{{margin:0}}button{{display:block;height:300px;width:100%}}</style>\
             <button onclick=\"{way}\">go</button><button onclick='n++'>count</button><form action='own://d'></form>\
             <a href='own://e'>own</a><a href='mailto:b@own.test'>mail</a><script>n = 0</script>"
        );
        for (load, name) in
            [(data(&html), DATA), (based(&html, None), BLANK), (based(&html, Some(file)), file)]
        {
            show(&mut s, load, name);
            s.tap(400.0, 300.0);
            s.wait(&format!("asks {url} redirect=false taken=true"));
            s.tap(400.0, 900.0);
            s.until("n", "1");
            std::thread::sleep(Duration::from_millis(300));
            s.tap(400.0, 900.0);
            s.until("n", "2");
        }
    }
}

/// The address that they have in the browser is for the browser alone.
#[test]
fn nobody_hears_of_an_address() {
    let Some(mut s) = open(|settings| settings.has_storage = true) else { return };
    s.page.add_object("App".into(), 7, vec!["add".into()]);
    let html = "<title>mine</title><img src=a.png><iframe src=b.html></iframe><p id=part>\u{fc}</p>\
                <a href=c.html>c</a><a href=#part>part</a><script>console.log('loud'); App.add()</script>";
    for (load, name) in [(data(html), DATA), (based(html, None), BLANK)] {
        show(&mut s, load, name);
        assert_eq!(s.evaluate("part.textContent"), "\"\u{fc}\"");
        assert_eq!(s.evaluate("[isSecureContext, document.referrer, origin]"), "[false,\"\",\"null\"]");
        for refused in ["localStorage", "sessionStorage", "document.cookie", "indexedDB.open('a')"] {
            let script = format!("(() => {{ try {{ return {refused} }} catch (e) {{ return e.name }} }})()");
            assert_eq!(s.evaluate(&script), "\"SecurityError\"", "{refused}");
        }
        s.evaluate("document.links[0].click()");
        s.evaluate("fetch('d.json').catch(() => { document.title = 'nothing there' })");
        s.wait("title nothing there");
        s.evaluate("document.links[1].click()");
        let line = s.wait(&format!("finished {name}"));
        assert!(line.ends_with("#part"), "{line}");
        s.evaluate("alert('hear')");
        s.wait("dialog Alert hear");
        // The page itself, the embedder, and the history load it again.
        s.evaluate("location.reload()");
        s.wait("title mine");
        s.wait(&format!("finished {name}"));
        s.page.reload();
        s.wait("title mine");
        s.wait(&format!("finished {name}"));
        s.show("<title>another</title>");
        s.wait("title another");
        s.page.go(-1);
        s.wait("title mine");
        s.wait(&format!("finished {name}"));
    }
    let lines = s.book.lines.lock().unwrap();
    let is_loud =
        |l: &String| l.contains("memory.invalid") || l.starts_with("asks") || l.starts_with("error");
    assert!(!lines.iter().any(is_loud), "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("call 7 add [] null")), "{lines:#?}");
    for said in [format!("console Log loud 1 {DATA}"), format!("console Log loud 1 {BLANK}")] {
        assert!(lines.iter().any(|l| l.starts_with(&said)), "{said}: {lines:#?}");
    }
}

/// What such a page shows of others is not affected: a player for films keeps its settings, and hears of no address.
#[test]
fn frames_in_them_have_an_origin() {
    let Some(mut s) = open(|settings| settings.has_storage = true) else { return };
    s.book.file(
        "https://own.test/player",
        "text/html",
        "<script>localStorage.setItem('a', '1');\
         parent.postMessage([origin, localStorage.getItem('a'), document.referrer].join(), '*')</script>",
    );
    let html = "<script>onmessage = (e) => { document.title = e.data }</script>\
                <iframe src=https://own.test/player></iframe>";
    for (load, name) in [(data(html), DATA), (based(html, None), BLANK)] {
        show(&mut s, load, name);
        s.until("document.title", "\"https://own.test,1,\"");
    }
}

#[test]
fn they_can_be_large() {
    let Some(mut s) = open(|_| {}) else { return };
    let html = format!("<p>{}</p><script>document.title = 'end'</script>", "word ".repeat(600_000));
    for (load, name) in [(data(&html), DATA), (based(&html, None), BLANK)] {
        show(&mut s, load, name);
        assert_eq!(s.evaluate("document.title"), "\"end\"");
    }
}

#[test]
fn a_picture_can_be_the_document() {
    const DOT: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let Some(mut s) = open(|_| {}) else { return };
    let url = format!("data:image/png;base64,{DOT}");
    show(&mut s, Load::Url { url: url.clone(), headers: Vec::new() }, &url);
    assert_eq!(s.evaluate("document.images[0].naturalWidth"), "1");
    assert_eq!(s.evaluate("document.title"), "\"data (1×1)\"");
}
