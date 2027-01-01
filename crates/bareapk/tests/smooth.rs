//! Pictures of an app in a window come at the beat of the screen. It needs the platform, the small apps of
//! `cargo xtask app-fixtures`, and sway or Xvfb.
#![cfg(target_os = "linux")]

// This test has a window, and the sessions of the others have none.
#[allow(dead_code)]
mod common;

use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use bareapk_desk::{Desk, Screen, count, open_screen, open_server, wait_for};

const RATE: u32 = 60;
/// The screen of sway says 60 refreshes in a second and has 62.5. An app that does not hear them misses 15 in this time.
const FILM: Duration = Duration::from_secs(6);
/// A computer with other work can be late.
const MOST: u32 = 4;
const FILMS: usize = 6;
/// Two films at a time would disturb each other.
static ONE: Mutex<()> = Mutex::new(());

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn is_even(desk: Result<Box<dyn Desk>, String>, activity: &str) {
    let Some(apk) = common::apk("even") else { return };
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let desk = match desk {
        Ok(desk) => desk,
        Err(error) => return eprintln!("skipped: {error}"),
    };
    let folder = tempfile::tempdir().unwrap();
    let image = std::env::var_os("BAREAPK_IMAGE").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_bareapk"));
    command.arg("--data").arg(folder.path()).arg("--image").arg(image);
    command.args(["run", "--offline", "--mute", "--activity", activity]).arg(apk);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    desk.aim(&mut command);
    let _program = Running(command.spawn().unwrap());
    let window = wait_for("the window of the app", || desk.window("Even")).unwrap();
    let mut film = window.film().expect("sway gives a film");
    let mut seen = Vec::new();
    for _ in 0..FILMS {
        // The first time is for the start of the app.
        std::thread::sleep(FILM);
        film();
        std::thread::sleep(FILM);
        let found = count(&film(), RATE).expect("the app draws the numbers of its pictures");
        assert!(found.drawn > 100, "{found:?}");
        if found.doubled.max(found.lost) <= MOST {
            return;
        }
        seen.push(found);
    }
    panic!("no film of {} is even: {seen:?}", activity);
}

const SCREEN: Screen =
    Screen { width: 800, height: 900, rate: RATE, x11: false, card: false, monitor: false };

#[test]
fn views_move_evenly_with_wayland() {
    is_even(open_screen(SCREEN), "com.bareapk.even.Even");
}

#[test]
fn games_move_evenly_with_wayland() {
    is_even(open_screen(SCREEN), "com.bareapk.even.Ring");
}

#[test]
fn views_move_evenly_with_x11() {
    is_even(open_server(None), "com.bareapk.even.Even");
}

#[test]
fn games_move_evenly_with_x11() {
    is_even(open_server(None), "com.bareapk.even.Ring");
}
