//! What a window of the host needs from the app beside input: its icon, and whether somebody sees it.

use bareapk_control::{Failure, FailureKind, Payload, Reply};
use bareapk_vm::{Env, Ref, Thrown};

use super::Runtime;
use crate::screen;
use crate::services::{activity, shortcut, window};

const LARGEST_ICON: u32 = 1024;

impl Runtime {
    /// Gives the host the present picture again.
    pub(super) fn redraw(&self) {
        screen::of(&self.vm).repeat(&self.session);
    }

    pub(super) fn focus(&self, focused: bool) {
        if let Some(windows) = window::windows_of(&self.vm) {
            windows.set_host_focus(focused);
        }
    }

    pub(super) fn visible(&self, visible: bool) -> Result<(), Failure> {
        self.on_main(move |env| activity::stack(env).set_seen(env, visible))
    }

    /// The icon of the app, or of one of its shortcuts.
    pub(super) fn icon(&self, size: u32, id: Option<String>) -> Result<(Reply, Payload), Failure> {
        if !(1..=LARGEST_ICON).contains(&size) {
            let text = format!("an icon has 1 to {LARGEST_ICON} pixels on each side");
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
        let package = self.session.app.package().to_owned();
        let pixels = self.on_main(move |env| {
            let own = id.map_or(Ok(Ref::NULL), |id| shortcut::icon(env, &id))?;
            let icon = if own.is_null() { app_icon(env, &package)? } else { own };
            draw(env, icon, size as i32)
        })?;
        let bytes = pixels.into_iter().flat_map(|p| {
            let [a, r, g, b] = p.to_be_bytes();
            [r, g, b, a]
        });
        Ok((Reply::Screenshot { width: size, height: size }, bytes.collect()))
    }
}

fn app_icon(env: &Env, package: &str) -> Result<Ref, Thrown> {
    // The app has no `Application` yet when somebody asks directly after the start.
    let thread: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentActivityThread",
        "()Landroid/app/ActivityThread;",
        (),
    )?;
    let system: Ref = env.call(thread, "getSystemContext", "()Landroid/app/ContextImpl;", ())?;
    let manager: Ref = env.call(system, "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
    let name = env.new_string(package)?;
    let text = "(Ljava/lang/String;)Landroid/graphics/drawable/Drawable;";
    env.call(manager, "getApplicationIcon", text, (name,))
}

/// A `Drawable` as `0xAARRGGBB`, with colours that are not multiplied.
fn draw(env: &Env, icon: Ref, size: i32) -> Result<Vec<i32>, Thrown> {
    let format: Ref = env.static_field("android/graphics/Bitmap$Config", "ARGB_8888")?;
    let text = "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;";
    let bitmap: Ref =
        env.call_static("android/graphics/Bitmap", "createBitmap", text, (size, size, format))?;
    let canvas = env.new_object("android/graphics/Canvas", "(Landroid/graphics/Bitmap;)V", (bitmap,))?;
    env.call::<()>(icon, "setBounds", "(IIII)V", (0, 0, size, size))?;
    env.call::<()>(icon, "draw", "(Landroid/graphics/Canvas;)V", (canvas,))?;
    let pixels = env.new_array_from(&vec![0i32; (size * size) as usize])?;
    env.call::<()>(bitmap, "getPixels", "([IIIIIII)V", (pixels, 0, size, 0, 0, size, size))?;
    env.call::<()>(bitmap, "recycle", "()V", ())?;
    env.read_array(pixels)
}
