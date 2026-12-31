use std::sync::Arc;

use parking_lot::Mutex;

use super::constants as egl;
use super::surface::Place;
use super::{DISPLAY, Egl, Frame, Surface, Window, config};
use crate::context::DefaultFramebuffer;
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

/// A window that keeps the pictures it gets.
#[derive(Default)]
struct Wall {
    size: Mutex<(u32, u32)>,
    shown: Mutex<Option<Frame>>,
}

impl Window for Wall {
    fn size(&self) -> (u32, u32) {
        *self.size.lock()
    }

    fn set_format(&self, _: i32) {}

    fn show(&self, frame: Frame, _: bool) {
        *self.shown.lock() = Some(frame);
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
