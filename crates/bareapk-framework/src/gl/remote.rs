//! OpenGL ES that somebody else draws, such as the page that the program runs in. The Java classes are those of the build that
//! draws here, and their calls go there. There are no libraries for machine code.

mod java;
mod memory;
#[path = "../without/texture.rs"]
mod texture;
#[path = "remote_window.rs"]
mod window;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_gl::egl::{DISPLAY, Done};
/// The functions that the calls of Java go to.
use bareapk_gl::remote as calls;
use bareapk_gl::remote::{Egl, Page};
use bareapk_vm::{Global, Vm};
use parking_lot::Mutex;

pub(crate) use java::find;
use memory::JavaMemory;
pub(crate) use texture::Attached;

/// Whoever draws for all sessions of this program.
static PAGE: OnceLock<Arc<dyn Page>> = OnceLock::new();

/// Says who draws. Only the first answer counts, and it has to come before an app starts.
pub fn draw_with(page: Arc<dyn Page>) {
    let _ = PAGE.set(page);
}

/// Nobody draws.
struct Nobody;

impl Page for Nobody {
    fn send(&self, _: u32, _: *mut u32, _: usize, _: Option<*mut u32>) -> bool {
        false
    }

    fn wait(&self, _: *mut u32) -> bool {
        false
    }
}

/// OpenGL ES of a runtime.
pub(crate) struct Gl {
    pub egl: Egl,
    vm: Weak<Vm>,
    /// Buffers of Java that vertices are read from later, by the context, the function and the number of the attribute.
    arrays: Mutex<HashMap<(u64, &'static str, u32), Global>>,
}

/// The state, which the first call makes.
pub(crate) fn of(vm: &Arc<Vm>) -> Arc<Gl> {
    vm.extension_or(|| {
        let mut egl = Egl::new(PAGE.get().cloned().unwrap_or_else(|| Arc::new(Nobody)));
        if let Some(session) = crate::session::of(vm) {
            egl = egl.with_names(Arc::new(crate::phone::graphics::names(&session.device)));
        }
        // On a phone the views draw with OpenGL too, so the display is there before the app asks for it and never ends.
        let _ = egl.initialize(DISPLAY);
        Gl { egl, vm: Arc::downgrade(vm), arrays: Mutex::default() }
    })
}

/// The end of the app, after its last thread.
pub(crate) fn end(_: &Arc<Vm>, _: Duration) {}

impl Gl {
    /// Makes a context for the app, and notes that it has a way to draw.
    fn create_context(&self, display: u64, config: i32, share: u64, wishes: &[(i32, i32)]) -> Done<u64> {
        let made = self.egl.create_context(display, config, share, wishes);
        if let (Ok(_), Some(session)) = (&made, self.vm.upgrade().and_then(|vm| crate::session::of(&vm))) {
            session.drawing.note_context();
        }
        made
    }

    /// Writes what was wrong with the calls of the current context into the log of the app.
    fn log_notes(&self) {
        let notes = self.egl.with_context(|c| c.take_notes()).unwrap_or_default();
        if notes.is_empty() {
            return;
        }
        if let Some(session) = self.vm.upgrade().and_then(|vm| crate::session::of(&vm)) {
            notes.iter().for_each(|n| session.log_error("OpenGL", n));
        }
    }

    /// What follows the end of a frame.
    fn end_frame<T>(&self, _: &T) {
        self.log_notes();
    }
}
