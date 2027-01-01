//! An app that draws much gets the graphics card, and gives it back when nobody sees it. It needs the platform, the small apps
//! of `cargo xtask app-fixtures` and a graphics card.

// This test cannot wait until the app stands still, as the others do.
#[allow(dead_code)]
mod common;

use std::time::{Duration, Instant};

use bareapk::{App, Key, LogLevel, Reply, Request};
use common::{Session, begin, until};

/// The driver of a card can need some seconds to start. After this there is no card.
const START: Duration = Duration::from_secs(20);

/// How often the log says that something draws from now on.
fn said(app: &App, what: &str) -> usize {
    let lines = app.logs(LogLevel::Info, 1000).unwrap();
    lines.iter().filter(|line| line.tag == "OpenGL" && line.message.ends_with(what)).count()
}

#[test]
fn an_app_behind_the_home_screen_has_no_card() {
    let Some(Session { app, _folder }) = begin("turning") else { return };
    let start = Instant::now();
    while said(&app, "draws now") == 0 {
        if start.elapsed() > START {
            eprintln!("skipped: this computer has no graphics card for the app");
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    app.press(Key::HOME).unwrap();
    until("the app gives the card back", || said(&app, "draws again") == 1);
    // It draws on the processor first when somebody sees it again, and gets the card soon.
    let (code, said_by_shell) = app.shell("am start -n com.bareapk.turning/.Turning").unwrap();
    assert_eq!(code, 0, "{said_by_shell}");
    until("the app has the card again", || said(&app, "draws now") == 2);
}

/// The color of the lower right corner, where the test app is green.
fn corner(app: &App) -> [u8; 4] {
    // There is no picture before the app has drawn one.
    let Ok((Reply::Screenshot { width, height, .. }, pixels)) =
        app.request(Request::Screenshot { raw: true, hide_secure: false })
    else {
        return [0; 4];
    };
    let at = ((height - 4) * width + width - 4) as usize * 4;
    pixels[at..at + 4].try_into().unwrap()
}

fn is_green([r, g, b, _]: [u8; 4]) -> bool {
    g > 240 && r < 200 && b < 20
}

#[test]
fn a_surface_fills_its_place_when_the_app_comes_back() {
    let Some(Session { app, _folder }) = begin("turning") else { return };
    until("the surface is there", || is_green(corner(&app)));
    app.request(Request::Visible { visible: false }).unwrap();
    until("the app stops", || {
        app.logs(LogLevel::Info, 200).unwrap().iter().any(|line| line.message == "paused")
    });
    app.request(Request::Visible { visible: true }).unwrap();
    until("the surface is there again", || is_green(corner(&app)));
}

#[test]
fn a_surface_with_fewer_pixels_fills_the_same_place() {
    let Some(Session { app, _folder }) = begin("turning") else { return };
    until("the surface is there", || is_green(corner(&app)));
    app.find("desc=wheel").unwrap().expect("the surface is a view").tap().unwrap();
    // The surface gets its new size at once, and pictures with it follow.
    std::thread::sleep(Duration::from_secs(1));
    until("the surface fills its place", || is_green(corner(&app)));
}
