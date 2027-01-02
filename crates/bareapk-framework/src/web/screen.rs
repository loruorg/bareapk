//! The view that an app shows when an element of a page, such as a video or a game, wants the whole screen. The browser fills its
//! page with the element then, and the page belongs to this view: what happens to the web view itself does not reach it any more.
//! Apps hide that one.

use std::sync::{Arc, Weak};

use bareapk_vm::{Args, Env, Kind, Outcome, Ref, This, Thrown};
use bareapk_web::page::{Page, Screen, Sight, Size};

use super::view::{Slot, View};
use super::{delegate, editing, keys, on_main};
use crate::device::State;

const CLASS: &str = "com/android/webview/chromium/FullscreenView";
const PARENT: &str = "android/view/View";
/// `KeyEvent.KEYCODE_BACK` and `KeyEvent.ACTION_UP`.
const BACK: i32 = 4;
const UP: i32 = 1;

type S = This<Weak<View>>;

/// The page, for what happens to the web view itself.
pub(super) fn own_page<'a>(view: &'a View, env: &Env) -> Result<Option<&'a Arc<dyn Page>>, Thrown> {
    Ok(if view.get(env, Slot::Fullscreen)?.is_null() { view.open_page() } else { None })
}

/// A view of this size in pixels, and the screen around it.
pub(super) fn size_on(state: &State, width: u32, height: u32) -> Size {
    let (wide, high) = state.size();
    let screen = Screen { width: wide as u32, height: high as u32, turn: state.rotation() as u8 };
    Size { width, height, density: state.scale(), screen: Some(screen) }
}

/// The view that shows the page now.
pub(super) fn shown(view: &View, env: &Env) -> Result<Option<Ref>, Thrown> {
    let full = view.get(env, Slot::Fullscreen)?;
    Ok(if full.is_null() { view.java(env) } else { Some(full) })
}

/// The web view, as long as this view has its page.
fn owner(s: &S, env: &Env) -> Result<Option<Arc<View>>, Thrown> {
    let Some(view) = s.upgrade() else { return Ok(None) };
    Ok((view.get(env, Slot::Fullscreen)? == s.object()).then_some(view))
}

/// Calls the method that the view has from Android.
fn parent<R: Outcome>(s: &S, env: &Env, name: &str, text: &str, args: impl Args) -> Result<R, Thrown> {
    let method = env.method(env.find_class(PARENT)?, name, text)?;
    env.invoke_exact(method, s.object(), args)
}

pub(super) fn create(env: &Env, view: &View, context: Ref) -> Result<Ref, Thrown> {
    Kind::ensure(env, CLASS, kind)?;
    let made = env.new_of_kind(CLASS, "(Landroid/content/Context;)V", (context,), view.weak())?;
    env.call::<()>(made, "setDefaultFocusHighlightEnabled", "(Z)V", (false,))?;
    for name in ["setClickable", "setFocusable", "setFocusableInTouchMode"] {
        env.call::<()>(made, name, "(Z)V", (true,))?;
    }
    if let Some(object) = view.java(env)
        && env.call::<bool>(object, "isFocused", "()Z", ())?
    {
        env.call::<bool>(made, "requestFocus", "()Z", ())?;
    }
    Ok(made)
}

fn kind() -> Kind<Weak<View>> {
    Kind::new(CLASS, PARENT, &[])
        .method("onDraw", |s: &S, env: &Env, canvas: Ref| match owner(s, env)? {
            Some(view) => delegate::draw_picture(&view, env, canvas),
            None => Ok(()),
        })
        .method("onSizeChanged", |s: &S, env: &Env, width: i32, height: i32| {
            let Some(view) = owner(s, env)?.filter(|_| width > 0 && height > 0) else { return Ok(()) };
            let state = view.web.session.device.state();
            view.page().set_size(size_on(&state, width as u32, height as u32));
            Ok::<(), Thrown>(())
        })
        .method("onTouchEvent", |s: &S, env: &Env, event: Ref| match owner(s, env)? {
            Some(view) => delegate::touch(&view, env, event, 0.0),
            None => Ok(false),
        })
        .method("onGenericMotionEvent", |s: &S, env: &Env, event: Ref| match owner(s, env)? {
            Some(view) => delegate::moved(&view, env, event),
            None => Ok(false),
        })
        .method("onHoverEvent", |s: &S, env: &Env, event: Ref| match owner(s, env)? {
            Some(view) => delegate::moved(&view, env, event),
            None => Ok(false),
        })
        .method("dispatchKeyEvent", dispatch_key)
        .method("onCheckIsTextEditor", |s: &S, env: &Env| {
            Ok::<bool, Thrown>(owner(s, env)?.is_some_and(|view| view.known.lock().editing.is_some()))
        })
        .method("onCreateInputConnection", |s: &S, env: &Env, info: Ref| match owner(s, env)? {
            Some(view) => editing::connection(&view, env, info),
            None => Ok(Ref::NULL),
        })
        .method("onWindowVisibilityChanged", |s: &S, env: &Env, visibility: i32| {
            parent::<()>(s, env, "onWindowVisibilityChanged", "(I)V", (visibility,))?;
            show(s, env)
        })
        .method("onVisibilityChanged", |s: &S, env: &Env, changed: Ref, visibility: i32| {
            parent::<()>(s, env, "onVisibilityChanged", "(Landroid/view/View;I)V", (changed, visibility))?;
            show(s, env)
        })
        .method("onWindowFocusChanged", |s: &S, env: &Env, has: bool| {
            parent::<()>(s, env, "onWindowFocusChanged", "(Z)V", (has,))?;
            let is_focused: bool = env.call(s.object(), "isFocused", "()Z", ())?;
            if let Some(view) = owner(s, env)? {
                view.page().set_focused(has && is_focused);
            }
            Ok::<(), Thrown>(())
        })
        .method("onFocusChanged", |s: &S, env: &Env, has: bool, direction: i32, from: Ref| {
            let text = "(ZILandroid/graphics/Rect;)V";
            parent::<()>(s, env, "onFocusChanged", text, (has, direction, from))?;
            if let Some(view) = owner(s, env)? {
                view.page().set_focused(has);
            }
            Ok::<(), Thrown>(())
        })
}

fn show(s: &S, env: &Env) -> Result<(), Thrown> {
    if let Some(view) = owner(s, env)? {
        sight_changes(&view);
    }
    Ok(())
}

/// Tells the page a moment later how it is seen. A view that goes from one parent to another is in no window only until then.
pub(super) fn sight_changes(view: &View) {
    if std::mem::replace(&mut view.known.lock().tells_sight, true) {
        return;
    }
    let me = view.weak();
    on_main(&view.web.vm(), move |env| {
        let Some(view) = me.upgrade() else { return Ok(()) };
        view.known.lock().tells_sight = false;
        tell_sight(&view, env)
    });
}

/// Tells the page how it is seen now.
pub(super) fn tell_sight(view: &View, env: &Env) -> Result<(), Thrown> {
    if let Some(page) = view.open_page() {
        page.set_sight(sight(view, env)?);
    }
    Ok(())
}

/// A page is hidden when its view or its window is. A hidden parent stops only its pictures.
fn sight(view: &View, env: &Env) -> Result<Sight, Thrown> {
    let (is_paused, had_window) = {
        let known = view.known.lock();
        (known.is_paused, known.had_window)
    };
    let Some(object) = shown(view, env)?.filter(|_| !is_paused) else { return Ok(Sight::Hidden) };
    if !env.call::<bool>(object, "isAttachedToWindow", "()Z", ())? {
        // An app can draw a view that was never in a window, for a picture or for paper.
        return Ok(if had_window { Sight::Apart } else { Sight::Seen });
    }
    for name in ["getWindowVisibility", "getVisibility"] {
        if env.call::<i32>(object, name, "()I", ())? != 0 {
            return Ok(Sight::Hidden);
        }
    }
    Ok(if env.call::<bool>(object, "isShown", "()Z", ())? { Sight::Seen } else { Sight::Apart })
}

fn dispatch_key(s: &S, env: &Env, event: Ref) -> Result<bool, Thrown> {
    let Some(view) = owner(s, env)? else { return Ok(false) };
    let int = |name: &str| env.call::<i32>(event, name, "()I", ());
    if (int("getKeyCode")?, int("getAction")?) == (BACK, UP) {
        view.page().exit_fullscreen();
        return Ok(true);
    }
    if keys::to_page(&view, env, event)? {
        return Ok(true);
    }
    parent(s, env, "dispatchKeyEvent", "(Landroid/view/KeyEvent;)Z", (event,))
}

/// Gives the page back to the web view.
pub(super) fn leave(env: &Env, view: &View) -> Result<(), Thrown> {
    let full = view.get(env, Slot::Fullscreen)?;
    let had_focus = !full.is_null() && env.call::<bool>(full, "isFocused", "()Z", ())?;
    view.set(env, Slot::Fullscreen, Ref::NULL)?;
    let (Some(page), Some(object)) = (view.open_page(), view.java(env)) else { return Ok(()) };
    let size = view.size(env)?;
    if size.width > 0 {
        page.set_size(size);
    }
    if had_focus {
        env.call::<bool>(object, "requestFocus", "()Z", ())?;
    }
    // The app shows the web view again only after this.
    sight_changes(view);
    page.set_focused(
        env.call(object, "hasWindowFocus", "()Z", ())? && env.call(object, "isFocused", "()Z", ())?,
    );
    delegate::redraw(view, env)
}
