//! The view that an app shows when an element of a page, such as a video, wants the whole screen. The browser fills its page
//! with the element then, so this view draws the page.

use std::sync::Weak;

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use bareapk_web::page::Size;

use super::delegate;
use super::view::{Slot, View};

const CLASS: &str = "com/bareapk/web/FullscreenView";

type S = This<Weak<View>>;

pub(super) fn create(env: &Env, view: &View, context: Ref) -> Result<Ref, Thrown> {
    Kind::ensure(env, CLASS, || {
        Kind::new(CLASS, "android/view/View", &[])
            .method("onDraw", |s: &S, env: &Env, canvas: Ref| match s.upgrade() {
                Some(view) => delegate::draw_picture(&view, env, canvas),
                None => Ok(()),
            })
            .method("onSizeChanged", |s: &S, _: &Env, width: i32, height: i32| {
                let Some(view) = s.upgrade().filter(|_| width > 0 && height > 0) else { return };
                let density = view.web.session.device.state().display.density as f32 / 160.0;
                view.page().set_size(Size { width: width as u32, height: height as u32, density });
            })
            .method("onTouchEvent", |s: &S, env: &Env, event: Ref| match s.upgrade() {
                Some(view) => delegate::touch(&view, env, event, 0.0),
                None => Ok(false),
            })
    })?;
    let made = env.new_of_kind(CLASS, "(Landroid/content/Context;)V", (context,), view.weak())?;
    env.call::<()>(made, "setClickable", "(Z)V", (true,))?;
    Ok(made)
}

/// Gives the page its own place back.
pub(super) fn leave(env: &Env, view: &View) -> Result<(), Thrown> {
    view.set(env, Slot::Fullscreen, Ref::NULL)?;
    let size = view.size(env)?;
    if size.width > 0
        && let Some(page) = view.open_page()
    {
        page.set_size(size);
    }
    delegate::redraw(view, env)
}
