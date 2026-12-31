//! OpenGL ES for apps: the Java classes and the libraries for machine code over the crate `bareapk-gl`.
//!
//! Nothing here exists before an app calls its first function of EGL or OpenGL. Methods and library functions are found by
//! their names at their first call.

mod guest;
mod java;
mod texture;
mod window;

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_control::LogLevel;
use bareapk_gl::api::{Lent, Memory, Stop};
use bareapk_gl::auto::{Auto, PATIENCE, finish_opening};
use bareapk_gl::context::Context;
use bareapk_gl::device::Device;
use bareapk_gl::egl::{DISPLAY, Egl};
use bareapk_gl::gl::OUT_OF_MEMORY;
use bareapk_gl::{gpu, soft};
use bareapk_native::{Loan, Process, user};
use bareapk_os::fault;
use bareapk_vm::{Global, Vm};
use parking_lot::Mutex;

pub(crate) use guest::{egl_function, gl_function};
pub(crate) use java::find;
pub(crate) use texture::Attached;

/// OpenGL ES of a runtime.
pub(crate) struct Gl {
    pub egl: Egl,
    vm: Weak<Vm>,
    /// Buffers of Java that vertices are read from later, by the context, the function and the number of the attribute.
    arrays: Mutex<HashMap<(u64, &'static str, u32), Global>>,
    guest: guest::Tables,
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

/// The state, which the first call makes.
pub(crate) fn of(vm: &Arc<Vm>) -> Arc<Gl> {
    vm.extension_or(|| {
        let session = crate::session::of(vm);
        let software = session.as_ref().is_some_and(|s| s.options.software_graphics);
        let mut egl = Egl::new(Box::new(move || open(software)));
        if let Some(session) = session {
            egl = egl.with_file(session.options.profile.join("app").join("shaders"));
        }
        // On a phone the views draw with OpenGL too, so the display is there before the app asks for it and never ends.
        let _ = egl.initialize(DISPLAY);
        let guest = guest::Tables::default();
        Gl { egl, vm: Arc::downgrade(vm), arrays: Mutex::default(), guest }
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

/// Longer texts of shaders are no texts.
const LONGEST_TEXT: usize = 1 << 24;

/// Memory of the app as OpenGL sees it. Every address may be wrong.
struct AppMemory {
    /// Bytes of an address.
    word: usize,
    /// Gives memory to machine code that does not see all of this program.
    lender: Option<Arc<Process>>,
}

struct Lease(Loan);

impl Lent for Lease {
    fn address(&self) -> u64 {
        self.0.address()
    }

    fn read(&self) -> Option<Vec<u8>> {
        self.0.read().ok()
    }
}

/// Memory for calls from Java.
static JAVA_MEMORY: AppMemory = AppMemory { word: 8, lender: None };

impl Memory for AppMemory {
    fn read(&self, at: u64, len: usize) -> Option<&[u8]> {
        user::input(at, len as u64).ok().filter(|b| b.len() == len)
    }

    fn write(&self, at: u64, bytes: &[u8]) -> Option<()> {
        user::write_bytes(at, bytes).ok()
    }

    fn text(&self, at: u64) -> Option<Vec<u8>> {
        fault::copy_text(user::host(at) as usize, LONGEST_TEXT).ok()
    }

    fn word(&self) -> usize {
        self.word
    }

    fn lend(&self, bytes: &[u8]) -> Result<Option<Box<dyn Lent>>, Stop> {
        let Some(process) = &self.lender else { return Ok(None) };
        let lent = process.lend(bytes.to_vec()).map_err(|_| Stop::Error(OUT_OF_MEMORY))?;
        Ok(Some(Box::new(Lease(lent))))
    }
}
