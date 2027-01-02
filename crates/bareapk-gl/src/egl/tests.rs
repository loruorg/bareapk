use std::sync::Arc;

use parking_lot::Mutex;

use super::constants as egl;
use super::surface::Place;
use super::{DISPLAY, Egl, Frame, Surface, Window, config};
use crate::context::DefaultFramebuffer;
use crate::device::{Clear, Device, Rect, Region};
use crate::gl;
use crate::soft;

/// Without a device, everything works that needs no context.
fn without_device() -> Egl {
    Egl::new(Box::new(|| None))
}

#[test]
fn a_display_starts_and_ends() {
    let e = without_device();
    assert_eq!(e.configs(DISPLAY), Err(egl::NOT_INITIALIZED));
    assert_eq!(e.initialize(7), Err(egl::BAD_DISPLAY));
    assert_eq!(e.initialize(DISPLAY), Ok((1, 5)));
    assert_eq!(e.configs(DISPLAY).unwrap().len(), 24);
    assert!(e.query_string(DISPLAY, egl::EXTENSIONS).unwrap().contains("EGL_KHR_image_base"));
    assert!(e.running_device().is_none());
    assert_eq!(e.create_context(DISPLAY, 1, 0, &[(egl::CONTEXT_CLIENT_VERSION, 2)]), Err(egl::BAD_ALLOC));
    assert_eq!(e.create_context(DISPLAY, 99, 0, &[]), Err(egl::BAD_CONFIG));
    assert_eq!(e.create_context(DISPLAY, 1, 0, &[(egl::CONTEXT_CLIENT_VERSION, 4)]), Err(egl::BAD_MATCH));
    // Two parts of an app have started it, so the first end changes nothing.
    e.initialize(DISPLAY).unwrap();
    e.terminate(DISPLAY).unwrap();
    assert!(e.configs(DISPLAY).is_ok());
    e.terminate(DISPLAY).unwrap();
    assert_eq!(e.configs(DISPLAY), Err(egl::NOT_INITIALIZED));
    assert_eq!(e.terminate(DISPLAY), Ok(()));
}

#[test]
fn errors_wait_for_the_app() {
    let e = Arc::new(without_device());
    assert_eq!(e.answer(e.configs(DISPLAY)), Vec::<i32>::new());
    assert_eq!((e.take_error(), e.take_error()), (egl::NOT_INITIALIZED, egl::SUCCESS));
    assert_eq!(e.make_current(DISPLAY, 0, 0, 0), Ok(()));
    assert_eq!(e.current_context(), 0);
}

#[test]
fn a_context_of_version_2_can_do_all() {
    let settings = || soft::Settings { threads: Some(1), compile: soft::Compile::WhenWorth };
    let e = Egl::new(Box::new(move || Some(Arc::new(soft::open(settings())))));
    e.initialize(DISPLAY).unwrap();
    for (wish, version) in [(1, "OpenGL ES-CM 1.1 "), (2, "OpenGL ES 3.2 "), (3, "OpenGL ES 3.2 ")] {
        let context = e.create_context(DISPLAY, 1, 0, &[(egl::CONTEXT_CLIENT_VERSION, wish)]).unwrap();
        e.make_current(DISPLAY, 0, 0, context).unwrap();
        let text = e.with_context(|c| c.text(gl::VERSION).unwrap()).unwrap();
        assert!(text.starts_with(version), "{wish}: {text}");
        assert_eq!(e.query_context(DISPLAY, context, egl::CONTEXT_CLIENT_VERSION), Ok(wish));
    }
    e.release_thread();
}

#[test]
fn a_part_of_a_picture_becomes_a_frame() {
    let settings = || soft::Settings { threads: Some(1), compile: soft::Compile::WhenWorth };
    let e = Egl::new(Box::new(move || Some(Arc::new(soft::open(settings())))));
    // Numbers of the pixels: 0 to 2 in the highest row, 3 to 5 below.
    let pixels: Vec<u8> = (0..6).flat_map(|n| [n, 0, 0, 255]).collect();
    let picture = e.picture_from_pixels(3, 2, &pixels).unwrap();
    let look = |part: Rect, flip: (bool, bool)| {
        let frame = e.frame_of(&picture, part, flip, false).unwrap();
        frame.pixels().iter().step_by(4).copied().collect::<Vec<u8>>()
    };
    let (all, right) = (Rect::new(0, 0, 3, 2), Rect::new(1, 0, 2, 2));
    assert_eq!(look(all, (false, false)), [0, 1, 2, 3, 4, 5]);
    assert_eq!(look(right, (false, false)), [1, 2, 4, 5]);
    assert_eq!(look(right, (true, false)), [2, 1, 5, 4]);
    assert_eq!(look(Rect::new(0, 1, 3, 1), (false, false)), [3, 4, 5]);
    assert_eq!(look(all, (false, true)), [3, 4, 5, 0, 1, 2]);
}

/// A window that keeps the pictures it gets.
#[derive(Default)]
struct Wall {
    size: Mutex<(u32, u32)>,
    shown: Mutex<Option<Frame>>,
    times: Mutex<Vec<Option<i64>>>,
}

impl Window for Wall {
    fn size(&self) -> (u32, u32) {
        *self.size.lock()
    }

    fn set_format(&self, _: i32) {}

    fn show(&self, frame: Frame, time: Option<i64>, _: bool) {
        *self.shown.lock() = Some(frame);
        self.times.lock().push(time);
    }

    fn number(&self) -> u64 {
        1
    }
}

#[test]
fn pictures_have_the_size_of_the_window() {
    let device = Arc::new(soft::open(soft::Settings { threads: Some(1), compile: soft::Compile::WhenWorth }));
    let wall = Arc::new(Wall::default());
    for (samples, touches) in [(0, true), (0, false), (4, true), (4, false)] {
        *wall.size.lock() = (6, 3);
        let config = config::all().find(|c| c.samples == samples).unwrap();
        let surface = Surface::new(config, Place::Window(wall.clone()), (6, 3), device.clone());
        // The screen turns after some frames, also when a part of the next one is drawn already.
        for size in [(6, 3), (3, 6), (6, 3)] {
            *wall.size.lock() = size;
            for frame in 0..5 {
                let target = surface.target().unwrap();
                let color = target.colors[0].as_ref().unwrap().texture.description();
                assert_eq!((color.width, color.height), (target.width, target.height), "{size:?} {frame}");
                assert!(surface.swap());
                let shown = wall.shown.lock().clone().unwrap();
                assert_eq!(shown.pixels().len() as u32, shown.width * shown.height * 4);
                let is_right = (shown.width, shown.height) == size;
                assert!(is_right || frame == 0, "{size:?} after {frame} frames: {}", shown.width);
            }
            if touches {
                surface.target();
            }
        }
    }
}

/// An app that asks for the age draws only what has changed since then, so the old picture has to be there.
#[test]
fn a_picture_is_as_old_as_it_says() {
    let device = Arc::new(soft::open(soft::Settings { threads: Some(1), compile: soft::Compile::WhenWorth }));
    let wall = Arc::new(Wall::default());
    *wall.size.lock() = (4, 4);
    let config = config::all().find(|c| c.samples == 0).unwrap();
    let surface = Surface::new(config, Place::Window(wall), (4, 4), device.clone());
    let mut frames: Vec<u8> = Vec::new();
    // Draws a frame of one color, and gives the age that its picture had. The colors of the frames count up.
    let mut draw = || {
        assert!(!surface.change_part(), "the age comes first");
        let age = surface.age();
        assert_eq!((surface.age(), surface.change_part(), surface.change_part()), (age, true, false));
        let target = surface.target().unwrap();
        if age > 0 {
            let region = Region { level: 0, at: [3, 3, 0], size: [1; 3] };
            let there = target.colors[0].as_ref().unwrap().texture.read(region)[0];
            assert_eq!(there, frames[frames.len() - age as usize], "frame {}", frames.len());
        }
        frames.push(frames.len() as u8 + 1);
        let color = f32::from(frames.len() as u8) / 255.0;
        let mut clear = Clear { area: Rect::new(0, 0, 4, 4), ..Clear::default() };
        clear.colors[0] = Some(([color.to_bits(); 4], 15));
        device.clear(&target, &clear);
        assert!(surface.swap());
        age
    };
    // The window has one picture and the surface another one.
    assert_eq!([draw(), draw(), draw(), draw(), draw()], [0, 0, 2, 2, 2]);
    surface.set_preserve(true);
    draw();
    assert_eq!([draw(), draw()], [1, 1]);
    surface.set_preserve(false);
    draw();
    surface.rest();
    assert_eq!([draw(), draw()], [0, 2]);
}

#[test]
fn pictures_keep_the_time_until_the_next_one() {
    let device = Arc::new(soft::open(soft::Settings { threads: Some(1), compile: soft::Compile::WhenWorth }));
    let wall = Arc::new(Wall::default());
    *wall.size.lock() = (2, 2);
    let config = config::all().find(|c| c.samples == 0).unwrap();
    let surface = Surface::new(config, Place::Window(wall.clone()), (2, 2), device);
    assert!(surface.swap());
    surface.set_time(super::given(7));
    assert!(surface.swap() && surface.swap());
    surface.set_time(super::given(i64::MIN));
    assert!(surface.swap());
    assert_eq!(*wall.times.lock(), [None, Some(7), Some(7), None]);
}

#[test]
fn a_sign_waits_for_another_thread() {
    let e = Arc::new(without_device());
    e.initialize(DISPLAY).unwrap();
    assert_eq!(e.create_sync(DISPLAY, 7, &[], egl::BAD_ATTRIBUTE), Err(egl::BAD_ATTRIBUTE));
    let sign = e.create_sync(DISPLAY, egl::SYNC_REUSABLE_KHR, &[], egl::BAD_ATTRIBUTE).unwrap();
    assert_eq!(e.sync_attribute(DISPLAY, sign, egl::SYNC_TYPE), Ok(egl::SYNC_REUSABLE_KHR));
    assert_eq!(e.sync_attribute(DISPLAY, sign, egl::SYNC_CONDITION), Err(egl::BAD_ATTRIBUTE));
    assert_eq!(e.wait_sync(DISPLAY, sign, 1000), Ok(egl::TIMEOUT_EXPIRED));
    assert_eq!(e.wait_on_card(DISPLAY, sign, 0), Err(egl::BAD_MATCH));
    assert_eq!(e.signal_sync(DISPLAY, sign, 5), Err(egl::BAD_PARAMETER));
    let other = e.clone();
    let waits = std::thread::spawn(move || other.wait_sync(DISPLAY, sign, u64::MAX));
    e.signal_sync(DISPLAY, sign, egl::SIGNALED).unwrap();
    assert_eq!(waits.join().unwrap(), Ok(egl::CONDITION_SATISFIED));
    assert_eq!(e.sync_attribute(DISPLAY, sign, egl::SYNC_STATUS), Ok(egl::SIGNALED));
    e.signal_sync(DISPLAY, sign, egl::UNSIGNALED).unwrap();
    assert_eq!(e.sync_attribute(DISPLAY, sign, egl::SYNC_STATUS), Ok(egl::UNSIGNALED));
    e.destroy_sync(DISPLAY, sign).unwrap();
}

#[test]
fn a_context_without_errors_names_none() {
    let settings = || soft::Settings { threads: Some(1), compile: soft::Compile::WhenWorth };
    let e = Egl::new(Box::new(move || Some(Arc::new(soft::open(settings())))));
    e.initialize(DISPLAY).unwrap();
    let wish = |more: &[(i32, i32)]| {
        let own = [(egl::CONTEXT_CLIENT_VERSION, 3), (egl::CONTEXT_OPENGL_NO_ERROR_KHR, 1)];
        e.create_context(DISPLAY, 1, 0, &[&own, more].concat())
    };
    assert_eq!(wish(&[(egl::CONTEXT_OPENGL_DEBUG, 1)]), Err(egl::BAD_MATCH));
    let context = wish(&[]).unwrap();
    assert_eq!(
        e.create_context(DISPLAY, 1, context, &[(egl::CONTEXT_CLIENT_VERSION, 3)]),
        Err(egl::BAD_MATCH)
    );
    e.make_current(DISPLAY, 0, 0, context).unwrap();
    let errors = e.with_context(|c| {
        c.note(gl::INVALID_ENUM);
        let first = c.take_error();
        c.note(gl::OUT_OF_MEMORY);
        (first, c.take_error())
    });
    assert_eq!(errors, Some((gl::NO_ERROR, gl::OUT_OF_MEMORY)));
    e.release_thread();
}

#[test]
fn a_surface_keeps_its_brightness() {
    let e = Egl::new(Box::new(|| {
        Some(Arc::new(soft::open(soft::Settings { threads: Some(1), compile: soft::Compile::WhenWorth })))
    }));
    e.initialize(DISPLAY).unwrap();
    let size = [(egl::WIDTH, 4), (egl::HEIGHT, 4)];
    let surface = e.create_pbuffer(DISPLAY, 1, &size).unwrap();
    for what in [egl::SMPTE2086[0], egl::SMPTE2086[1], egl::CTA861_3[1]] {
        assert_eq!(e.query_surface(DISPLAY, surface, what), Ok(Some(egl::DONT_CARE)));
        e.surface_attribute(DISPLAY, surface, what, 50_000).unwrap();
        assert_eq!(e.query_surface(DISPLAY, surface, what), Ok(Some(50_000)));
    }
    assert_eq!(e.surface_attribute(DISPLAY, surface, egl::CTA861_3[1] + 1, 1), Err(egl::BAD_ATTRIBUTE));
}
