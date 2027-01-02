//! OpenGL ES for apps: the Java classes and the libraries for machine code over the crate `bareapk-gl`.
//!
//! Nothing here exists before an app calls its first function of EGL or OpenGL. Methods and library functions are found by
//! their names at their first call.

#[cfg(feature = "code")]
mod guest;
mod java;
mod memory;
mod texture;
mod window;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_control::LogLevel;
use bareapk_gl::auto::{Auto, PATIENCE, finish_opening};
use bareapk_gl::context::Context;
use bareapk_gl::device::Device;
use bareapk_gl::egl::constants::CONTEXT_LOST;
use bareapk_gl::egl::{DISPLAY, Done, Egl};
use bareapk_gl::glsl::shelf::Shelf;
use bareapk_gl::{gpu, soft};
use bareapk_vm::{Global, Vm};
use parking_lot::Mutex;

/// The functions that the calls of Java go to.
use bareapk_gl::api as calls;
#[cfg(feature = "code")]
pub(crate) use guest::{egl_function, gl_function};
pub(crate) use java::find;
use memory::JavaMemory;
pub(crate) use texture::Attached;

/// OpenGL ES of a runtime.
pub(crate) struct Gl {
    pub egl: Egl,
    vm: Weak<Vm>,
    /// Buffers of Java that vertices are read from later, by the context, the function and the number of the attribute.
    arrays: Mutex<HashMap<(u64, &'static str, u32), Global>>,
}

/// The processor draws until the app draws much. Then the graphics card does it, if there is one and the session allows it.
fn open(software: bool) -> Option<Arc<dyn Device>> {
    let soft = soft::open(soft::Settings::default());
    if software {
        return Some(Arc::new(soft));
    }
    let card = |wish: Option<&str>| gpu::open(wish).map(|gpu| Arc::new(gpu) as Arc<dyn Device>);
    // Tests of a graphics card do not want to wait for much work.
    if let Some(card) = std::env::var("BAREAPK_GL").ok().and_then(|wish| card(Some(&wish))) {
        return Some(card);
    }
    Some(Arc::new(Auto::new(soft, PATIENCE, Arc::new(move || card(None)))))
}

/// What all processes of an app have together. They give each other pictures, and a device knows only its own.
#[derive(Default)]
struct Common {
    device: Mutex<Option<Weak<dyn Device>>>,
    shaders: OnceLock<Option<Arc<Shelf>>>,
}

impl Common {
    /// The device goes with the last process that has used it.
    fn open(&self, software: bool) -> Option<Arc<dyn Device>> {
        let mut known = self.device.lock();
        if let Some(device) = known.as_ref().and_then(Weak::upgrade) {
            return Some(device);
        }
        let new = open(software)?;
        *known = Some(Arc::downgrade(&new));
        Some(new)
    }
}

/// The state, which the first call makes.
pub(crate) fn of(vm: &Arc<Vm>) -> Arc<Gl> {
    vm.extension_or(|| {
        let egl = match crate::session::of(vm) {
            Some(session) => {
                let (common, software) = (session.state::<Common>(), session.options.software_graphics);
                let file = || Shelf::new(session.options.profile.join("app").join("shaders")).map(Arc::new);
                let shaders = common.shaders.get_or_init(file).clone();
                let names = Arc::new(crate::phone::graphics::names(&session.device));
                Egl::new(Box::new(move || common.open(software))).with_shelf(shaders).with_names(names)
            }
            None => Egl::new(Box::new(|| open(false))),
        };
        // On a phone the views draw with OpenGL too, so the display is there before the app asks for it and never ends.
        let _ = egl.initialize(DISPLAY);
        Gl { egl, vm: Arc::downgrade(vm), arrays: Mutex::default() }
    })
}

/// The end of the app, after its last thread.
pub(crate) fn end(vm: &Arc<Vm>, limit: Duration) {
    if let Some(gl) = vm.known_extension::<Gl>() {
        gl.egl.finish();
        finish_opening(limit);
    }
}

impl Gl {
    /// Makes a context for the app, and notes that it has a way to draw.
    fn create_context(&self, display: u64, config: i32, share: u64, wishes: &[(i32, i32)]) -> Done<u64> {
        let made = self.egl.create_context(display, config, share, wishes);
        if let (Ok(_), Some(session)) = (&made, self.vm.upgrade().and_then(|vm| crate::session::of(&vm))) {
            session.drawing.note_context();
        }
        made
    }

    /// Writes what the shaders and draws of the current context had to say into the log of the app.
    fn log_notes(&self) {
        self.log(self.egl.with_context(|c| c.take_notes()).unwrap_or_default());
    }

    /// The same at the end of a frame, with the faults of the device.
    fn log_frame(&self) {
        let faults = |c: &mut Context| [c.take_notes(), c.take_faults()].concat();
        self.log(self.egl.with_context(faults).unwrap_or_default());
        let news = self.egl.with_context(|c| c.take_news()).unwrap_or_default();
        self.write(LogLevel::Info, news);
    }

    /// What follows the end of a frame.
    fn end_frame(&self, shown: &Done<()>) {
        self.log_frame();
        // The window had the card that is gone. It gets the next one with the next picture from it.
        if *shown == Err(CONTEXT_LOST)
            && let Some(session) = self.vm.upgrade().and_then(|vm| crate::session::of(&vm))
        {
            session.host.leave_card();
        }
    }

    /// Lets the processor draw in place of the graphics card. The app may never draw again, so the log hears of it now.
    pub fn leave_card(&self) {
        self.egl.leave_card();
        let news = self.egl.running_device().map(|d| d.take_news());
        self.write(LogLevel::Info, news.unwrap_or_default());
    }

    fn log(&self, notes: Vec<String>) {
        self.write(LogLevel::Error, notes);
    }

    fn write(&self, level: LogLevel, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        if let Some(session) = self.vm.upgrade().and_then(|vm| crate::session::of(&vm)) {
            lines.into_iter().for_each(|line| session.log.write(0, level, "OpenGL".into(), line));
        }
    }
}
