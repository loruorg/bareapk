//! Measures how fast a scene is drawn: `speed [card|soft|slow] [threads]`.
//!
//! `sprites` has 400 pictures with transparency over a background, as a flat game has them. `mesh` has 20 000 triangles with
//! light and depth. Both are 1280 x 720 pixels large. `programs` makes 30 programs, as a game does when it starts, and draws
//! once with each. `slow` is the back end for processors without compiled shaders.

#[path = "../tests/common/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::Instant;

use bareapk_gl::device::Device;
use bareapk_gl::soft::{self, Compile, Settings};
use common::App;
use common::words::*;

const SIZE: (u32, u32) = (1280, 720);
const FRAMES: u32 = 60;
const HEAD: &str = "#version 300 es\nprecision highp float;\n";

/// Runs frames until the time is stable, and prints what one takes.
fn measure(app: &mut App, name: &str, frame: &mut dyn FnMut(&mut App, u32)) {
    // The first frames make pipelines.
    (0..5).for_each(|i| frame(app, i));
    gl!(app, glFinish());
    let start = Instant::now();
    (0..FRAMES).for_each(|i| frame(app, i));
    gl!(app, glFinish());
    app.check();
    let each = start.elapsed().as_secs_f64() * 1000.0 / f64::from(FRAMES);
    println!("{name}: {each:.2} ms for a frame, {:.0} frames in a second", 1000.0 / each);
}

fn sprites(app: &mut App) {
    let vertex = "#version 300 es\nin vec4 at; out vec2 uv; uniform vec2 move; void main() { uv = at.zw; gl_Position = vec4(at.xy + move, 0, 1); }";
    let fragment = format!(
        "{HEAD}in vec2 uv; out vec4 color; uniform sampler2D picture; void main() {{ color = texture(picture, uv); }}"
    );
    let program = app.program(vertex, &fragment);
    let texture = app.object("glGenTextures");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    let texels: Vec<u8> =
        (0..64 * 64u32).flat_map(|i| [i as u8, (i / 64 * 4) as u8, 200, (i % 256) as u8]).collect();
    gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 64, 64, 0, RGBA, UNSIGNED_BYTE, &texels[..]));
    gl!(app, glTexParameteri(TEXTURE_2D, 0x2801, 0x2601));
    let (at, shift) = (app.attribute(program, "at"), app.uniform(program, "move"));
    let (w, h) = (64.0 / SIZE.0 as f32 * 2.0, 64.0 / SIZE.1 as f32 * 2.0);
    let square = [0.0, 0.0, 0.0, 0.0, w, 0.0, 1.0, 0.0, 0.0, h, 0.0, 1.0, w, h, 1.0, 1.0];
    app.floats(at, 4, &square);
    gl!(app, glEnable(BLEND));
    gl!(app, glBlendFunc(SRC_ALPHA, ONE_MINUS_SRC_ALPHA));
    measure(app, "sprites", &mut |app, frame| {
        app.clear([0.1, 0.2, 0.3, 1.0]);
        for i in 0..400u32 {
            let place = |k: u32, n: u32| ((i * k + frame * n) % 1000) as f32 / 500.0 - 1.0;
            gl!(app, glUniform2f(shift, place(37, 3), place(91, 2)));
            gl!(app, glDrawArrays(TRIANGLE_STRIP, 0, 4));
        }
    });
}

fn mesh(app: &mut App) {
    let vertex = "#version 300 es\nin vec3 at; out vec3 normal; uniform float turn; void main() { float s = sin(turn), c = cos(turn);\n\
        mat3 m = mat3(c, 0, -s, 0, 1, 0, s, 0, c); normal = m * at; vec3 p = normal * 0.9; gl_Position = vec4(p.x * 0.5625, p.y, p.z, 1); }";
    let fragment = format!(
        "{HEAD}in vec3 normal; out vec4 color; void main() {{ vec3 n = normalize(normal); float light = max(dot(n, normalize(vec3(1, 2, -3))), 0.0);\n\
         color = vec4(vec3(0.2, 0.5, 0.9) * (0.2 + 0.8 * light) + pow(light, 32.0), 1); }}"
    );
    let program = app.program(vertex, &fragment);
    let (rows, columns) = (100u32, 100u32);
    let mut places = Vec::new();
    for r in 0..=rows {
        for c in 0..=columns {
            let (a, b) = (
                r as f32 / rows as f32 * std::f32::consts::PI,
                c as f32 / columns as f32 * std::f32::consts::TAU,
            );
            places.extend([a.sin() * b.cos(), a.cos(), a.sin() * b.sin()]);
        }
    }
    let mut indices = Vec::new();
    for r in 0..rows {
        for c in 0..columns {
            let i = r * (columns + 1) + c;
            indices.extend(
                [i, i + 1, i + columns + 1, i + 1, i + columns + 2, i + columns + 1].map(|i| i as u16),
            );
        }
    }
    let (at, turn) = (app.attribute(program, "at"), app.uniform(program, "turn"));
    app.floats(at, 3, &places);
    gl!(app, glDisable(BLEND));
    gl!(app, glEnable(DEPTH_TEST));
    measure(app, "mesh", &mut |app, frame| {
        app.clear([0.0, 0.0, 0.0, 1.0]);
        gl!(app, glClear(DEPTH_BUFFER_BIT));
        gl!(app, glUniform1f(turn, frame as f32 * 0.02));
        gl!(app, glDrawElements(TRIANGLES, indices.len() as i32, UNSIGNED_SHORT, &indices[..]));
    });
}

fn programs(app: &mut App) {
    const COUNT: u32 = 30;
    let vertex = "#version 300 es\nin vec4 at; out vec2 uv; void main() { uv = at.zw; gl_Position = vec4(at.xy, 0, 1); }";
    let texture = app.object("glGenTextures");
    gl!(app, glBindTexture(TEXTURE_2D, texture));
    gl!(app, glTexImage2D(TEXTURE_2D, 0, RGBA, 1, 1, 0, RGBA, UNSIGNED_BYTE, &[200u8; 4]));
    gl!(app, glTexParameteri(TEXTURE_2D, 0x2801, 0x2601));
    let start = Instant::now();
    for i in 0..COUNT {
        // No driver has seen the text before, because it has the time in it.
        let own = start.elapsed().as_nanos() as f64 / 1e9 + f64::from(std::process::id());
        let fragment = format!(
            "{HEAD}in vec2 uv; out vec4 color; uniform sampler2D picture; uniform vec4 light[4];\n\
             vec3 lit(vec3 n, vec4 l) {{ return max(dot(n, normalize(l.xyz)), 0.0) * vec3(l.w, l.w * 0.5, {own:.9}); }}\n\
             void main() {{ vec4 c = texture(picture, uv + {i}.0); vec3 sum = vec3(0.1);\n\
             for (int i = 0; i < 4; i++) sum += lit(normalize(vec3(uv, 1)), light[i]);\n\
             if (c.a < 0.1) discard; color = vec4(pow(c.rgb * sum, vec3(1.0 / 2.2)), c.a); }}"
        );
        let program = app.program(vertex, &fragment);
        let at = app.attribute(program, "at");
        app.floats(at, 4, &[-1.0, -1.0, 0.0, 0.0, 1.0, -1.0, 1.0, 0.0, -1.0, 1.0, 0.0, 1.0]);
        gl!(app, glDrawArrays(TRIANGLES, 0, 3));
        gl!(app, glFinish());
    }
    app.check();
    println!("programs: {:.2} ms for each", start.elapsed().as_secs_f64() * 1000.0 / f64::from(COUNT));
}

fn main() {
    let kind = std::env::args().nth(1).unwrap_or_else(|| "card".into());
    let threads = std::env::args().nth(2).and_then(|t| t.parse().ok());
    let device: Arc<dyn Device> = if kind == "card" {
        let wish = std::env::var("BAREAPK_GL").ok();
        let Some(gpu) = bareapk_gl::gpu::open(wish.as_deref()) else {
            println!("this computer has no graphics card");
            return;
        };
        Arc::new(gpu)
    } else {
        let compile = if kind == "slow" { Compile::Never } else { Compile::WhenWorth };
        Arc::new(soft::open(Settings { threads, compile }))
    };
    for scene in [programs, sprites, mesh] {
        let mut app = App::new(device.clone(), 30, SIZE.0, SIZE.1);
        println!("{}", app.name);
        scene(&mut app);
    }
}
