//! What a graphics card costs a program on macOS. The driver keeps a pool for each kind of work that a program gave it in the
//! last second. The one for copy commands is as large as the pictures of many apps, so a normal frame must have none.
#![cfg(target_os = "macos")]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_gl::device::{Description, Device, Kind};
use bareapk_gl::format::Format;
use common::words::*;
use common::{App, card};

/// Longer than the driver keeps a pool that nobody uses.
const LONG: Duration = Duration::from_millis(3000);

/// Megabytes that frames with vertices, uniforms and a look at the picture may need more than frames that only clear.
const LIMIT: u64 = 48;

/// Memory that only this program has, with what the driver keeps for it.
fn megabytes() -> u64 {
    // SAFETY: the structure is plain data, for which zeros are valid.
    let mut usage: libc::rusage_info_v0 = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` has the form that the number of the version names.
    unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V0, (&raw mut usage).cast()) };
    usage.ri_phys_footprint >> 20
}

/// The memory at the end of many frames.
fn after(app: &mut App, device: &dyn Device, mut frame: impl FnMut(&mut App, u32)) -> u64 {
    let start = Instant::now();
    for i in 0.. {
        frame(app, i);
        device.flush();
        std::thread::sleep(Duration::from_millis(8));
        if start.elapsed() > LONG {
            break;
        }
    }
    app.check();
    megabytes()
}

#[test]
fn a_frame_needs_no_copy_command() {
    let Some(gpu) = card() else {
        eprintln!("no graphics card, so nothing is tested");
        return;
    };
    let device: Arc<dyn Device> = Arc::new(gpu.clone());
    let mut app = App::new(device.clone(), 30, 256, 256);
    let program = app.program(
        "#version 300 es\nin vec4 at; void main() { gl_Position = at; }",
        "#version 300 es\nprecision mediump float; uniform vec4 tint; out vec4 color; void main() { color = tint; }",
    );
    let (at, tint) = (app.attribute(program, "at"), app.uniform(program, "tint"));
    let (kind, format) = (Kind::D2, Format::Rgba8);
    let (width, height, depth, levels, samples) = (256, 256, 1, 1, 1);
    let (target, storage) = (true, false);
    let window = Description { kind, format, width, height, depth, levels, samples, target, storage };
    let window = device.texture(window).expect("memory for a picture");
    let clear = |app: &mut App, i: u32| app.clear([(i % 9) as f32 / 9.0, 0.0, 0.0, 1.0]);
    let least = after(&mut app, &*device, clear);

    let buffer = app.object("glGenBuffers");
    // Engines keep the vertices of all windows in one, and change what has moved.
    let large = app.object("glGenBuffers");
    gl!(app, glBindBuffer(ARRAY_BUFFER, large));
    gl!(app, glBufferData(ARRAY_BUFFER, 1 << 20, 0usize, DYNAMIC_DRAW));
    let draw = |app: &mut App, i: u32| {
        clear(app, i);
        gl!(app, glUniform4f(tint, 0.0, (i % 7) as f32 / 7.0, 0.5, 1.0));
        // Vertices in the memory of the app, and in a buffer that changes in each frame.
        let corners = [-1.0, -1.0, 1.0, -1.0, (i % 5) as f32 / 5.0, 1.0];
        gl!(app, glBindBuffer(ARRAY_BUFFER, 0));
        app.floats(at, 2, &corners);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        gl!(app, glBindBuffer(ARRAY_BUFFER, buffer));
        gl!(app, glBufferData(ARRAY_BUFFER, 24, &corners, DYNAMIC_DRAW));
        gl!(app, glVertexAttribPointer(at, 2, FLOAT, false, 0, 0));
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        gl!(app, glBindBuffer(ARRAY_BUFFER, large));
        gl!(app, glBufferSubData(ARRAY_BUFFER, 4096 * (i as usize % 99), 24, &corners));
        gl!(app, glVertexAttribPointer(at, 2, FLOAT, false, 0, 4096 * (i as usize % 99)));
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        // Without a window, somebody reads the picture.
        window.look(false, &mut |bytes, _| assert_eq!(bytes[3], 0));
    };
    // The first frames make buffers and programs, and copies for them can come late on a computer with much other work. A
    // copy in each frame is there in each round.
    let mut whole = u64::MAX;
    for _ in 0..3 {
        whole = whole.min(after(&mut app, &*device, draw));
        if whole <= least + LIMIT {
            break;
        }
    }

    // The app itself can still ask for its pixels, and that is a command. It shows what this Mac takes for one.
    let copies = after(&mut app, &*device, |app, i| {
        draw(app, i);
        app.pixels();
    });
    eprintln!("only clears: {least} MB, whole frames: {whole} MB, with a copy in each: {copies} MB");
    assert!(whole <= least + LIMIT, "whole frames need {whole} MB, and {least} MB are enough for a clear");
    assert!(gpu.take_errors().is_empty());
}
