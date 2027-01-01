//! What a controller sees of the views and windows of an app. It needs the platform and the small apps of `cargo xtask app-fixtures`.

mod common;

use std::time::{Duration, Instant};

use bareapk::{LogLevel, Request};
use common::{begin, start, until};

#[test]
fn an_app_that_paints_its_widgets_describes_them() {
    let Some(session) = start("painted", "desc=Count 0") else { return };
    session.app.find("desc=Count 0").unwrap().unwrap().tap().unwrap();
    until("the button counts the tap", || session.app.find("desc=Count 1").unwrap().is_some());
    let has_said =
        |text: &str| session.app.logs(LogLevel::Info, 200).unwrap().iter().any(|l| l.message == text);
    assert!(has_said("somebody reads") && !has_said("nobody reads"));
    until("the app has its rest when nobody looks", || has_said("nobody reads"));
    session.app.wait_for("desc=Count 1", Duration::from_secs(5)).unwrap();
}

#[test]
fn an_app_answers_from_its_start_on() {
    let Some(session) = begin("painted") else { return };
    assert_eq!(session.app.screenshot().unwrap()[1..4], *b"PNG");
    let Some(session) = begin("painted") else { return };
    session.app.wait_for("desc=Count 0", Duration::from_secs(30)).unwrap().tap().unwrap();
    session.app.wait_for("desc=Count 1", Duration::from_secs(5)).unwrap();
}

/// The thread that draws turns the circle without a word from the app, so it has to keep the time itself. When the app draws too, both
/// need only one picture for each beat of the screen.
#[test]
fn a_loading_circle_turns_with_the_screen() {
    let Some(session) = begin("waits") else { return };
    let frames = || session.app.stats().unwrap().frames;
    until("the circle turns", || frames() > 10);
    for who in ["the circle", "the circle and the app"] {
        let (start, before) = (Instant::now(), frames());
        std::thread::sleep(Duration::from_secs(2));
        let rate = (frames() - before) as f64 / start.elapsed().as_secs_f64();
        assert!(rate < 75.0, "{who}: {rate:.0} pictures in a second, and the screen shows 60");
        session.app.tap(360.0, 640.0).unwrap();
    }
}

#[test]
fn a_window_goes_where_the_app_moves_it() {
    let Some(session) = begin("beats") else { return };
    let is_red = |x: usize, y: usize| {
        let Some(frame) = session.app.frame() else { return false };
        let at = (y * frame.width as usize + x) * 4;
        frame.pixels[at..at + 3] == [255, 0, 0]
    };
    until("the window is there", || is_red(200, 500));
    assert!(!is_red(500, 1000));
    session.app.tap(360.0, 1200.0).unwrap();
    until("the window is at its new place", || is_red(500, 1000) && !is_red(200, 500));
}

/// An app that takes a new density itself keeps its page. The page has to follow, also when its size in pixels stays.
#[test]
fn a_page_follows_a_density_alone() {
    let Some(session) = start("zooms", "text=wide") else { return };
    let width = || session.app.find("text=wide").unwrap().map(|text| text.bounds.right - text.bounds.left);
    let first = width().unwrap();
    for density in [160, 480, 320] {
        session.app.request(Request::Resize { width: 720, height: 1280, density }).unwrap();
        let wanted = first * density as i32 / 320;
        until("the page has the density", || width().is_some_and(|w| (w - wanted).abs() <= 1));
    }
}

/// A page beside the screen has the same button, and it comes first in the tree. A tap on it would hit nothing.
#[test]
fn a_view_beside_the_screen_is_not_found() {
    let Some(session) = start("pages", "text=Same") else { return };
    let same = session.app.find("text=Same").unwrap().unwrap();
    assert_eq!(same.bounds.left, 0);
    // Bars at the bottom of apps hide the names below their icons like this, and a tap there works.
    assert!(session.app.find("text=Clear").unwrap().is_some());
    same.tap().unwrap();
    until("the button on the screen has the tap", || session.app.find("text=Tapped").unwrap().is_some());
}
