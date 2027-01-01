//! What pages keep, and what they read from files of the app.

use bareapk_web::page::*;

use crate::book::open;

#[test]
fn storage_must_be_turned_on() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<p>Nothing is kept</p>");
    assert_eq!(s.evaluate("[localStorage, sessionStorage]"), "[null,null]");
    s.page.set_settings(Settings { runs_scripts: true, has_storage: true, ..Settings::default() });
    s.show("<script>localStorage.setItem('name', 'kept')</script>");
    assert_eq!(s.evaluate("localStorage.getItem('name')"), "\"kept\"");
    s.host.clear_storage(None);
    s.until("localStorage.getItem('name')", "null");
}

#[test]
fn files_read_only_what_they_may() {
    let Some(mut s) = open(|_| {}) else { return };
    let page = "file:///android_asset/index.html";
    s.book.file(page, "text/html", "<title>from a file</title>");
    s.book.file("file:///android_asset/words.json", "application/json", "[1, 2]");
    s.book.file("https://own.test/far.json", "application/json", "[3]");
    // The old way to load data, which apps with files use.
    let read = |url: &str| {
        format!(
            "(() => {{ const r = new XMLHttpRequest(); r.open('GET', '{url}', false); r.setRequestHeader('X-Mine', '1');\
             try {{ r.send(); return r.responseText }} catch (e) {{ return e.name }} }})()"
        )
    };
    let (near, far) = (read("words.json"), read("https://own.test/far.json"));
    let load = || s.page.load(Load::Url { url: page.into(), headers: Vec::new() });
    let may = |files, everything| Settings {
        runs_scripts: true,
        file_access_from_files: files,
        universal_access_from_files: everything,
        ..Settings::default()
    };
    load();
    for (files, everything, first, second) in [
        (false, false, "\"NetworkError\"", "\"NetworkError\""),
        (true, false, "\"[1, 2]\"", "\"NetworkError\""),
        (true, true, "\"[1, 2]\"", "\"[3]\""),
    ] {
        s.page.set_settings(may(files, everything));
        s.until("document.title", "\"from a file\"");
        s.until(&near, first);
        s.until(&far, second);
    }
    s.wait("finished");
}
