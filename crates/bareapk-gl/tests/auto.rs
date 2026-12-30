//! The move from the processor to the graphics card, and the end of a program that still draws.

mod common;

use std::sync::Arc;
use std::time::Duration;

use bareapk_gl::auto::Auto;
use bareapk_gl::device::Device;
use bareapk_gl::soft::{Settings, open};
use common::words::*;
use common::{App, RED, card};

fn processor() -> Arc<dyn Device> {
    Arc::new(open(Settings { threads: Some(1), interpret: false }))
}

/// Draws nothing but costs time.
fn work(app: &mut App) {
    for _ in 0..50 {
        app.clear([1.0, 0.0, 0.0, 1.0]);
    }
}

#[test]
fn moves_after_much_work() {
    let device = Arc::new(Auto::new(
        open(Settings::default()),
        Duration::from_millis(20),
        Arc::new(|| Some(processor())),
    ));
    let mut app = App::new(device.clone(), 30, 1000, 1000);
    work(&mut app);
    for _ in 0..2000 {
        work(&mut app);
        gl!(app, glFlush());
        if device.look_for_card() {
            break;
        }
    }
    assert!(device.look_for_card(), "much work did not move the app");
    app.expect(500, 500, RED);
}

#[test]
fn stays_with_little_work_and_without_a_card() {
    let little = Arc::new(Auto::new(
        open(Settings::default()),
        Duration::from_secs(1000),
        Arc::new(|| -> Option<Arc<dyn Device>> { panic!("nobody needs it") }),
    ));
    let mut app = App::new(little.clone(), 30, 100, 100);
    work(&mut app);
    assert!(!little.look_for_card());
    app.expect(50, 50, RED);

    let alone = Arc::new(Auto::new(open(Settings::default()), Duration::ZERO, Arc::new(|| None)));
    let mut app = App::new(alone.clone(), 30, 100, 100);
    for _ in 0..20 {
        work(&mut app);
        assert!(!alone.look_for_card());
        std::thread::sleep(Duration::from_millis(1));
    }
    app.expect(50, 50, RED);
}

/// The driver gives up its state when the program of this test ends, while the thread is still in it.
#[test]
fn draws_until_the_program_ends() {
    let Some(gpu) = card() else { return };
    let gpu = gpu.clone();
    let (send, start) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut app = App::new(Arc::new(gpu), 30, 64, 64);
        loop {
            app.clear([1.0, 0.0, 0.0, 1.0]);
            app.expect(1, 1, RED);
            let _ = send.send(());
        }
    });
    start.recv().unwrap();
}
