use std::sync::Arc;

use super::constants as egl;
use super::{DISPLAY, Egl};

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
