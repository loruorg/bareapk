//! An app whose calls go to somebody else.

use std::sync::Arc;

use bareapk_gl::api::Args;
use bareapk_gl::egl::DISPLAY;
use bareapk_gl::remote::{self, Egl, Page};

use super::Everything;

const CONTEXT_CLIENT_VERSION: i32 = 0x3098;

/// The state of EGL with one context, which this thread has.
pub struct Remote(Egl);

impl Remote {
    pub fn new(page: Arc<dyn Page>, size: Option<(u32, u32)>) -> Self {
        let egl = Egl::new(page);
        egl.initialize(DISPLAY).expect("a display");
        let configs = egl.choose_config(DISPLAY, &[(0x3024, 8), (0x3021, 8), (0x3025, 24), (0x3026, 8)]);
        let config = configs.expect("configurations")[0];
        let context =
            egl.create_context(DISPLAY, config, 0, &[(CONTEXT_CLIENT_VERSION, 2)]).expect("a context");
        // A surface in memory, which has the size of the window that the scenes expect.
        let surface = size.map_or(0, |(width, height)| {
            let wishes = [(0x3057, width as i32), (0x3056, height as i32)];
            egl.create_pbuffer(DISPLAY, config, &wishes).expect("a surface")
        });
        egl.make_current(DISPLAY, surface, surface, context).expect("the context is free");
        Self(egl)
    }

    /// None when nobody there has the function.
    pub fn call(&self, name: &str, args: &[u64]) -> Option<u64> {
        let f = remote::find(name)?;
        assert_eq!(f.args.len(), args.len(), "arguments of {name}");
        Some(self.0.call(f, &Args::new(args, &[], &Everything)).unwrap_or_else(|e| panic!("{name}: {e:?}")))
    }

    pub fn take_notes(&self) -> Vec<String> {
        self.0.with_context(|c| c.take_notes()).unwrap_or_default()
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.0.release_thread();
    }
}
