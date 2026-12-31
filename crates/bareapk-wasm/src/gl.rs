//! OpenGL ES of the app: its calls go to a worker of the page, which draws them with WebGL. The page has the other side in
//! `site/src/demo/host/gl`.

use std::sync::Arc;

use bareapk_control::OwnPicture;
use bareapk_framework::GlPage;
use parking_lot::Mutex;

/// The functions of the page. All addresses are places in the memory of the program.
mod page {
    #[link(wasm_import_module = "bareapk")]
    unsafe extern "C" {
        pub fn gl_send(context: u32, block: *mut u32, before: *mut u32) -> i32;
        pub fn gl_wait(block: *mut u32) -> i32;
        pub fn gl_lacks(text: *const u8, length: usize);
        pub fn gl_place(context: u32, left: f32, top: f32, width: f32, height: f32);
    }
}

struct Canvases;

impl GlPage for Canvases {
    fn send(&self, context: u32, block: *mut u32, _: usize, before: Option<*mut u32>) -> bool {
        // SAFETY: both blocks stay as they are until the page says that it is done.
        unsafe { page::gl_send(context, block, before.unwrap_or(std::ptr::null_mut())) != 0 }
    }

    fn wait(&self, block: *mut u32) -> bool {
        // SAFETY: as above.
        unsafe { page::gl_wait(block) != 0 }
    }

    fn lacks(&self, what: &str) {
        // SAFETY: the page reads the text before it returns.
        unsafe { page::gl_lacks(what.as_ptr(), what.len()) }
    }
}

/// Lets the page draw for all apps of this program.
pub fn start() {
    bareapk_framework::draw_with(Arc::new(Canvases));
}

/// The pictures that the page shows, and where. It hears only of changes.
static SHOWN: Mutex<Vec<OwnPicture>> = Mutex::new(Vec::new());

pub fn place(pictures: &[OwnPicture]) {
    let mut shown = SHOWN.lock();
    if *shown == pictures {
        return;
    }
    let put = |context: u32, [left, top, width, height]: [f32; 4]| {
        // SAFETY: the page takes only numbers.
        unsafe { page::gl_place(context, left, top, width, height) };
    };
    // A picture without a size goes away.
    let gone = shown.iter().filter(|old| pictures.iter().all(|p| p.context != old.context));
    gone.for_each(|old| put(old.context, [0.0; 4]));
    let new = pictures.iter().filter(|p| !shown.contains(p));
    new.for_each(|p| put(p.context, [p.left, p.top, p.width, p.height]));
    *shown = pictures.to_vec();
}
