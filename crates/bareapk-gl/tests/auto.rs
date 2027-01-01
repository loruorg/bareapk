//! The move from the processor to the graphics card, and the end of a program that still draws.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bareapk_gl::auto::{Auto, finish_opening};
use bareapk_gl::context::Context;
use bareapk_gl::device::Device;
use bareapk_gl::egl::{DISPLAY, Egl, constants as egl};
use bareapk_gl::soft::{Settings, open};
use common::words::*;
use common::{App, GREEN, RED as RED_PIXEL, card};
use parking_lot::{Mutex, MutexGuard};

/// Whoever draws on a card holds this. An app has one, and the driver of Windows that draws on the processor ends the program when
/// two cards compile their shaders at the same time.
static ONE: Mutex<()> = Mutex::new(());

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

/// A game that draws each picture with several samples never says that it needs them no more. When it is slow, it must not wait
/// for the card until it has made many pictures.
#[test]
fn a_slow_game_with_samples_moves_soon() {
    let device = Arc::new(Auto::new(
        open(Settings::default()),
        Duration::from_millis(20),
        Arc::new(|| Some(processor())),
    ));
    let mut app = App::new(device.clone(), 30, 1000, 1000);
    let (frame, colors) = (app.object("glGenFramebuffers"), app.object("glGenRenderbuffers"));
    gl!(app, glBindRenderbuffer(RENDERBUFFER, colors));
    gl!(app, glRenderbufferStorageMultisample(RENDERBUFFER, 4, RGBA8, 64, 64));
    gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
    gl!(app, glFramebufferRenderbuffer(FRAMEBUFFER, COLOR_ATTACHMENT0, RENDERBUFFER, colors));
    app.clear([0.0, 1.0, 0.0, 1.0]);
    // So much work that the app wants the card.
    gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
    for _ in 0..40 {
        work(&mut app);
        gl!(app, glFlush());
    }
    gl!(app, glBindFramebuffer(FRAMEBUFFER, frame));
    let mut pictures = 0;
    while !device.look_for_card() {
        app.clear([0.0, 1.0, 0.0, 1.0]);
        std::thread::sleep(Duration::from_millis(100));
        pictures += 1;
        assert!(pictures < 60, "{pictures} pictures without the card");
    }
    gl!(app, glBindFramebuffer(FRAMEBUFFER, 0));
    app.expect(500, 500, RED_PIXEL);
}

/// A card of its own, which nobody has any more after the way back. So its driver can give up the memory.
#[test]
fn a_card_goes_when_the_app_rests() {
    let _one = ONE.lock();
    let Some(gpu) = bareapk_gl::gpu::open(std::env::var("BAREAPK_GL").ok().as_deref()) else { return };
    let (weak, once) = (Arc::downgrade(&gpu), std::sync::Mutex::new(Some(gpu)));
    let take = move || once.lock().unwrap().take().map(|gpu| Arc::new(gpu) as Arc<dyn Device>);
    let device = Arc::new(Auto::new(open(Settings::default()), Duration::from_secs(1000), Arc::new(take)));
    let mut app = App::new(device.clone(), 31, 64, 64);
    let vertex = "#version 310 es\nin vec4 at; void main() { gl_Position = at; }";
    let fragment = "#version 310 es\nprecision mediump float; uniform sampler2D map; out vec4 color;\n\
        void main() { color = texture(map, vec2(0.5)); }";
    let program = app.program(vertex, fragment);
    let at = app.attribute(program, "at") as u32;
    // The card gets a buffer, a texture that is not complete, and one that is.
    let (buffer, texture) = (app.object("glGenBuffers"), app.object("glGenTextures"));
    let corners = [-1.0f32, -1.0, 3.0, -1.0, -1.0, 3.0];
    gl!(app, glBindBuffer(ARRAY_BUFFER, buffer));
    gl!(app, glBufferData(ARRAY_BUFFER, 24, &corners, STATIC_DRAW));
    gl!(app, glEnableVertexAttribArray(at));
    gl!(app, glVertexAttribPointer(at, 2, FLOAT, false, 0, 0));
    assert!(device.move_now());
    gl!(app, glDrawArrays(TRIANGLES, 0, 3));
    app.expect(9, 9, [0, 0, 0, 255]);
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST));
    gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 1, 1, 0, RGBA, UNSIGNED_BYTE, &[0u8, 255, 0, 255]));
    gl!(app, glScissor(0, 0, 32, 64));
    gl!(app, glEnable(SCISSOR_TEST));
    app.clear([1.0, 0.0, 0.0, 1.0]);
    gl!(app, glDisable(SCISSOR_TEST));
    app.expect(9, 9, RED_PIXEL);
    device.leave();
    assert!(weak.upgrade().is_none(), "somebody still has the card");
    app.expect(9, 9, RED_PIXEL);
    app.expect(40, 9, [0, 0, 0, 255]);
    gl!(app, glDrawArrays(TRIANGLES, 0, 3));
    app.expect(9, 9, [0, 255, 0, 255]);
    assert!(!device.move_now(), "it was there only once");
}

/// Drivers start again, and a card can be out of memory. Then all pictures are gone. As on a phone, the app hears of it at the end
/// of its frame and makes another context.
#[test]
fn a_card_that_goes_away_is_replaced() {
    let _one = ONE.lock();
    let wish = std::env::var("BAREAPK_GL").ok();
    let Some(first) = bareapk_gl::gpu::open(wish.as_deref()) else { return };
    // The card that works now.
    let now = Arc::new(Mutex::new(Arc::downgrade(&first)));
    let (own, first) = (now.clone(), Mutex::new(Some(first)));
    let take = move || {
        let card = first.lock().take().or_else(|| bareapk_gl::gpu::open(wish.as_deref()))?;
        *own.lock() = Arc::downgrade(&card);
        Some(Arc::new(card) as Arc<dyn Device>)
    };
    let lose = || now.lock().upgrade().unwrap().lose();
    let device = Arc::new(Auto::new(open(Settings::default()), Duration::from_secs(1000), Arc::new(take)));
    let own = device.clone();
    let display = Egl::new(Box::new(move || Some(own.clone() as Arc<dyn Device>)));
    display.initialize(DISPLAY).unwrap();
    let config = display.configs(DISPLAY).unwrap()[0];
    let size = [(egl::WIDTH, 64), (egl::HEIGHT, 64)];
    let surface = display.create_pbuffer(DISPLAY, config, &size).unwrap();
    let context = |wishes: &[(i32, i32)]| display.create_context(DISPLAY, config, 0, wishes).unwrap();
    let wants_news = [(egl::CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY, egl::LOSE_CONTEXT_ON_RESET)];
    let (plain, careful) = (context(&[]), context(&wants_news));
    let take_context = |context| display.make_current(DISPLAY, surface, surface, context);
    let end_frame = || display.swap_buffers(DISPLAY, surface);
    let status = || display.with_context(Context::reset_status).unwrap();
    assert!(device.move_now());
    let mut app = App::new(device.clone(), 31, 64, 64);
    app.clear([1.0, 0.0, 0.0, 1.0]);
    app.expect(9, 9, RED_PIXEL);
    take_context(careful).unwrap();
    assert_eq!((end_frame(), status()), (Ok(()), 0));

    lose();
    // What the app draws before it knows has no effect, and nothing waits for the old card.
    app.clear([1.0, 0.0, 0.0, 1.0]);
    gl!(app, glFinish());
    assert_eq!(end_frame(), Err(egl::CONTEXT_LOST));
    assert_eq!((status(), status()), (0x8255, 0));
    assert_eq!(take_context(plain), Err(egl::CONTEXT_LOST));
    assert!(device.has_card(), "{}", device.name());
    assert!(device.take_news().iter().any(|n| n.contains("make its pictures again")));
    // All works with new contexts and the next card.
    take_context(context(&[])).unwrap();
    assert_eq!(end_frame(), Ok(()));
    let mut app = App::new(device.clone(), 31, 64, 64);
    app.clear([0.0, 1.0, 0.0, 1.0]);
    app.expect(9, 9, GREEN);

    // A card that never lasts is not worth another try.
    for _ in 1..4 {
        assert!(device.has_card());
        lose();
        gl!(app, glFinish());
    }
    assert!(!device.has_card(), "{}", device.name());
    let mut app = App::new(device.clone(), 31, 64, 64);
    app.clear([0.0, 1.0, 0.0, 1.0]);
    app.expect(9, 9, GREEN);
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
    let one = ONE.lock();
    let Some(gpu) = card() else { return };
    drop(one);
    let gpu = gpu.clone();
    let (send, start) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut app = App::new(Arc::new(gpu), 30, 64, 64);
        let vertex = "#version 300 es\nvoid main() { gl_Position = vec4(vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0, 0, 1); }";
        let fragment = "#version 300 es\nprecision mediump float; uniform sampler2D map; out vec4 color;\n\
            void main() { color = vec4(texture(map, vec2(0.5)).r, 0, 0, 1); }";
        app.program(vertex, fragment);
        loop {
            let one = ONE.lock();
            // Textures and buffers come and go, because their end is a call of the driver too.
            let texture = app.object("glGenTextures");
            gl!(app, glBindTexture(TEXTURE_2D, texture));
            gl!(app, glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST));
            gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 1, 1, 0, RGBA, UNSIGNED_BYTE, &[255u8; 4]));
            gl!(app, glDrawArrays(TRIANGLES, 0, 3));
            app.expect(1, 1, RED_PIXEL);
            gl!(app, glDeleteTextures(1, &[texture]));
            // Another test that waits is the next one.
            MutexGuard::unlock_fair(one);
            let _ = send.send(());
        }
    });
    start.recv().unwrap();
}
