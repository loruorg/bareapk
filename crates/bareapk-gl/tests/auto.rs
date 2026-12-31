//! The move from the processor to the graphics card, and the end of a program that still draws.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bareapk_gl::auto::{Auto, finish_opening};
use bareapk_gl::device::Device;
use bareapk_gl::soft::{Settings, open};
use common::words::*;
use common::{App, RED as RED_PIXEL, card};

fn processor() -> Arc<dyn Device> {
    Arc::new(open(Settings { threads: Some(1), ..Settings::default() }))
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
    app.expect(500, 500, RED_PIXEL);
}

#[test]
fn the_end_waits_for_a_card_that_opens() {
    let opened = Arc::new(AtomicBool::new(false));
    let own = opened.clone();
    let slow = move || -> Option<Arc<dyn Device>> {
        std::thread::sleep(Duration::from_millis(300));
        own.store(true, Ordering::Relaxed);
        None
    };
    let device = Arc::new(Auto::new(open(Settings::default()), Duration::ZERO, Arc::new(slow)));
    let mut app = App::new(device.clone(), 30, 100, 100);
    work(&mut app);
    assert!(!device.look_for_card() && !opened.load(Ordering::Relaxed));
    finish_opening(Duration::from_secs(20));
    assert!(opened.load(Ordering::Relaxed), "a thread still opens the card");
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
    app.expect(50, 50, RED_PIXEL);

    let alone = Arc::new(Auto::new(open(Settings::default()), Duration::ZERO, Arc::new(|| None)));
    let mut app = App::new(alone.clone(), 30, 100, 100);
    for _ in 0..20 {
        work(&mut app);
        assert!(!alone.look_for_card());
        std::thread::sleep(Duration::from_millis(1));
    }
    app.expect(50, 50, RED_PIXEL);
}

/// The driver gives up its state when the program of this test ends, while the thread is still in it.
#[test]
fn draws_until_the_program_ends() {
    let Some(gpu) = card() else { return };
    let gpu = gpu.clone();
    let (send, start) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut app = App::new(Arc::new(gpu), 30, 64, 64);
        let vertex = "#version 300 es\nvoid main() { gl_Position = vec4(vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0, 0, 1); }";
        let fragment = "#version 300 es\nprecision mediump float; uniform sampler2D map; out vec4 color;\n\
            void main() { color = vec4(texture(map, vec2(0.5)).r, 0, 0, 1); }";
        app.program(vertex, fragment);
        loop {
            // Textures and buffers come and go, because their end is a call of the driver too.
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST));
            gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 1, 1, 0, RGBA, UNSIGNED_BYTE, &[255u8; 4]));
            gl!(app, glDrawArrays(TRIANGLES, 0, 3));
            app.expect(1, 1, RED_PIXEL);
            gl!(app, glDeleteTextures(1, &[texture]));
            let _ = send.send(());
        }
    });
    start.recv().unwrap();
}
