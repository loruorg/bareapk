//! `WebViewProvider.ViewDelegate` and `ScrollDelegate`: a web view as a view, with its size, its picture, touches and keys.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bareapk_gfx::canvas::{Op, Paint, Recorder};
use bareapk_gfx::color::Color;
use bareapk_gfx::geom::{Matrix, Rect};
use bareapk_vm::{Env, Kind, Peer, Ref, Thrown};
use bareapk_web::page::{Finger, Input, Key, Picture, TouchAction, modifier};

use super::view::{Slot, V, View};
use super::{editing, nodes, selecting};
use crate::natives::graphics::canvas::CanvasPeer;

/// `View.MeasureSpec`.
const MODE: i32 = 0xc000_0000_u32 as i32;
const EXACTLY: i32 = 1 << 30;
const AT_MOST: i32 = 0x8000_0000_u32 as i32;
/// `View.MEASURED_STATE_TOO_SMALL`.
const TOO_SMALL: i32 = 0x100_0000;

/// `WebView.PrivateAccess`, through which the provider reaches the methods of the view's superclass.
fn access(view: &View, env: &Env) -> Result<Ref, Thrown> {
    view.get(env, Slot::Access)
}

fn measure(view: &V, env: &Env, width: i32, height: i32) -> Result<(), Thrown> {
    let (wide, high) = view.known.lock().content;
    let size = |spec: i32| spec & !MODE;
    let mut out = (size(width), size(height));
    let is_fixed = height & MODE == EXACTLY;
    let is_limited = height & MODE == AT_MOST && high > size(height);
    if !is_fixed && !is_limited {
        out.1 = high;
    }
    if width & MODE == 0 {
        out.0 = wide;
    }
    if out.1 < high {
        out.1 |= TOO_SMALL;
    }
    if out.0 < wide {
        out.0 |= TOO_SMALL;
    }
    view.known.lock().has_wrapped_height = !is_fixed;
    env.call(access(view, env)?, "setMeasuredDimension", "(II)V", out)
}

fn size_changed(view: &V, env: &Env, width: i32) -> Result<(), Thrown> {
    if width > 0
        && let Some(page) = view.open_page()
    {
        page.set_size(view.size(env)?);
    }
    Ok(())
}

/// The part of the view that is on the screen, when the view is longer than that: its top, in pixels of the view.
fn visible_top(view: &View, env: &Env) -> Result<Option<i32>, Thrown> {
    let Some(object) = view.java(env) else { return Ok(None) };
    let height: i32 = env.call(object, "getHeight", "()I", ())?;
    let size = view.size(env)?;
    if height <= size.height as i32 {
        return Ok(None);
    }
    let rect = env.new_object("android/graphics/Rect", "()V", ())?;
    env.call::<bool>(object, "getLocalVisibleRect", "(Landroid/graphics/Rect;)Z", (rect,))?;
    let top: i32 = env.field(rect, "top")?;
    Ok(Some(top.clamp(0, height - size.height as i32)))
}

/// Shows the part of a long page that a scrolling view around it has moved onto the screen.
pub(super) fn follow_outer_scroll(view: &View, env: &Env) -> Result<(), Thrown> {
    if let Some(top) = visible_top(view, env)?
        && let Some(page) = view.open_page()
        && !matches!(page.picture(), Picture::Drawing { .. })
    {
        page.scroll_to(0, top);
    }
    Ok(())
}

/// The calls that draw the page at the place of the canvas.
fn drawing(view: &View, env: &Env) -> Result<Vec<Op>, Thrown> {
    let Some(object) = view.java(env) else { return Ok(Vec::new()) };
    let scroll: (i32, i32) = (env.field(object, "mScrollX")?, env.field(object, "mScrollY")?);
    let picture = view.open_page().map_or(Picture::None, |p| p.picture());
    let background = view.known.lock().background;
    let mut out = Vec::new();
    let fill = |color: u32| Op::Fill(Arc::new(Paint::fill(Color::from_argb(color))));
    if background >> 24 != 0 && !matches!(picture, Picture::Drawing { .. }) {
        out.push(fill(background));
    }
    match picture {
        Picture::None => {}
        Picture::Pixels { bitmap, x, y } => {
            // A page that scrolls by itself fills the view wherever its scroll position is by now.
            let (x, y) = if visible_top(view, env)?.is_some() { (x, y) } else { scroll };
            let (width, height) = (bitmap.width() as f32, bitmap.height() as f32);
            out.push(Op::Bitmap {
                bitmap,
                src: Rect::new(0.0, 0.0, width, height),
                dst: Rect::new(x as f32, y as f32, x as f32 + width, y as f32 + height),
                paint: Arc::default(),
            });
        }
        Picture::Drawing { list, background: own } => {
            for color in [background, own] {
                if color >> 24 != 0 {
                    out.push(fill(color));
                }
            }
            let density = view.web.session.device.state().display.density as f32 / 160.0;
            let scale = view.known.lock().scale / density;
            out.push(Op::Save);
            out.push(Op::Concat(Matrix::scale(scale, scale)));
            out.push(Op::Picture(list));
            out.push(Op::Restore);
        }
    }
    Ok(out)
}

fn draw(view: &V, env: &Env, canvas: Ref) -> Result<(), Thrown> {
    play(env, canvas, drawing(view, env)?)?;
    follow_outer_scroll(view, env)
}

/// The page alone, from its corner, for a view that shows it on the whole screen.
pub(super) fn draw_picture(view: &View, env: &Env, canvas: Ref) -> Result<(), Thrown> {
    let Some(Picture::Pixels { bitmap, .. }) = view.open_page().map(|p| p.picture()) else { return Ok(()) };
    let whole = Rect::new(0.0, 0.0, bitmap.width() as f32, bitmap.height() as f32);
    play(env, canvas, vec![Op::Bitmap { bitmap, src: whole, dst: whole, paint: Arc::default() }])
}

fn play(env: &Env, canvas: Ref, calls: Vec<Op>) -> Result<(), Thrown> {
    let raw = env.field::<i64>(canvas, "mNativeCanvasWrapper")?;
    let Some(canvas) = Peer::<CanvasPeer>::from_raw(env, raw) else {
        return Err(env.throw_state("the canvas has no native object"));
    };
    calls.into_iter().for_each(|op| canvas.op(op));
    Ok(())
}

/// `capturePicture`: the page as an `android.graphics.Picture`.
pub(super) fn capture(view: &View, env: &Env) -> Result<Ref, Thrown> {
    let picture = env.new_object("android/graphics/Picture", "()V", ())?;
    let Some(object) = view.java(env) else { return Ok(picture) };
    let (width, height): (i32, i32) =
        (env.call(object, "getWidth", "()I", ())?, env.call(object, "getHeight", "()I", ())?);
    let text = "(II)Landroid/graphics/Canvas;";
    let canvas: Ref = env.call(picture, "beginRecording", text, (width.max(1), height.max(1)))?;
    let raw = env.field::<i64>(canvas, "mNativeCanvasWrapper")?;
    if let Some(canvas) = Peer::<CanvasPeer>::from_raw(env, raw) {
        let mut recorder = Recorder::new(width, height);
        let scroll: (i32, i32) = (env.field(object, "mScrollX")?, env.field(object, "mScrollY")?);
        recorder.push(Op::Concat(Matrix::translate(-scroll.0 as f32, -scroll.1 as f32)));
        for op in drawing(view, env)? {
            recorder.push(op);
        }
        canvas.op(Op::Picture(Arc::new(recorder.finish())));
    }
    env.call::<()>(picture, "endRecording", "()V", ())?;
    Ok(picture)
}

/// `MotionEvent.ACTION_*`.
mod action {
    pub const DOWN: i32 = 0;
    pub const UP: i32 = 1;
    pub const MOVE: i32 = 2;
    pub const CANCEL: i32 = 3;
    pub const POINTER_DOWN: i32 = 5;
    pub const POINTER_UP: i32 = 6;
    pub const HOVER_MOVE: i32 = 7;
    pub const SCROLL: i32 = 8;
}

fn touched(view: &V, env: &Env, event: Ref) -> Result<bool, Thrown> {
    // The page only has the part of a long view that is on the screen.
    let top = visible_top(view, env)?.unwrap_or(0) as f32;
    touch(view, env, event, top)
}

/// Gives a touch to the page. `top` is the part of the view above the page.
pub(super) fn touch(view: &View, env: &Env, event: Ref, top: f32) -> Result<bool, Thrown> {
    if view.is_destroyed.load(Ordering::Relaxed) {
        return Ok(false);
    }
    let Some(page) = view.open_page() else { return Ok(true) };
    let kind: i32 = env.call(event, "getActionMasked", "()I", ())?;
    let index: i32 = env.call(event, "getActionIndex", "()I", ())?;
    let count: i32 = env.call(event, "getPointerCount", "()I", ())?;
    let (what, gone) = match kind {
        action::DOWN | action::POINTER_DOWN => (TouchAction::Down, None),
        action::MOVE => (TouchAction::Move, None),
        action::UP | action::POINTER_UP => (TouchAction::Up, Some(index)),
        action::CANCEL => (TouchAction::Cancel, None),
        _ => return Ok(false),
    };
    let (is_spent, is_selecting) = {
        let known = view.known.lock();
        (known.is_spent, known.is_selecting)
    };
    if kind != action::DOWN && is_spent {
        if is_selecting && kind == action::MOVE {
            page.select_to(
                env.call(event, "getX", "()F", ())?,
                env.call::<f32>(event, "getY", "()F", ())? - top,
            );
        }
        return Ok(true);
    }
    let mut fingers = Vec::new();
    for n in (0..count).filter(|n| Some(*n) != gone) {
        let axis = |name: &str| env.call::<f32>(event, name, "(I)F", (n,));
        fingers.push(Finger {
            id: env.call(event, "getPointerId", "(I)I", (n,))?,
            x: axis("getX")?,
            y: axis("getY")? - top,
            pressure: axis("getPressure")?,
        });
    }
    if kind == action::DOWN {
        let at = (fingers[0].x, fingers[0].y);
        view.known.lock().touched = at;
        let me = view.weak();
        page.hit(
            at.0,
            at.1,
            Box::new(move |hit| {
                if let Some(view) = me.upgrade() {
                    view.known.lock().hit = hit;
                }
            }),
        );
        if let Some(object) = view.java(env)
            && !env.call::<bool>(object, "isFocused", "()Z", ())?
            && env.call::<bool>(object, "isFocusableInTouchMode", "()Z", ())?
        {
            env.call::<bool>(object, "requestFocus", "()Z", ())?;
        }
    }
    let place = fingers.first().map(|f| (f.x, f.y));
    page.input(Input::Touch { action: what, fingers });
    selecting::follow(view, env, kind == action::DOWN, what, place)?;
    Ok(true)
}

fn moved(view: &V, env: &Env, event: Ref) -> Result<bool, Thrown> {
    let Some(page) = view.open_page() else { return Ok(false) };
    let kind: i32 = env.call(event, "getActionMasked", "()I", ())?;
    let (x, y): (f32, f32) = (env.call(event, "getX", "()F", ())?, env.call(event, "getY", "()F", ())?);
    match kind {
        action::SCROLL => {
            /// `MotionEvent.AXIS_VSCROLL` and `AXIS_HSCROLL`.
            const DOWNWARDS: i32 = 9;
            const SIDEWAYS: i32 = 10;
            let axis = |axis: i32| env.call::<f32>(event, "getAxisValue", "(I)F", (axis,));
            let access = access(view, env)?;
            let factor = |name: &str| env.call::<f32>(access, name, "()F", ());
            let dx = axis(SIDEWAYS)? * factor("getHorizontalScrollFactor")?;
            let dy = -axis(DOWNWARDS)? * factor("getVerticalScrollFactor")?;
            page.input(Input::Wheel { x, y, dx, dy });
            Ok(true)
        }
        action::HOVER_MOVE => {
            page.input(Input::Hover { x, y });
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// The name of a key in the DOM: `key`, `code` and `keyCode`.
fn dom_key(code: i32) -> Option<(&'static str, &'static str, u32)> {
    Some(match code {
        19 => ("ArrowUp", "ArrowUp", 38),
        20 => ("ArrowDown", "ArrowDown", 40),
        21 => ("ArrowLeft", "ArrowLeft", 37),
        22 => ("ArrowRight", "ArrowRight", 39),
        23 | 66 | 160 => ("Enter", "Enter", 13),
        57 | 58 => ("Alt", "AltLeft", 18),
        59 | 60 => ("Shift", "ShiftLeft", 16),
        61 => ("Tab", "Tab", 9),
        62 => (" ", "Space", 32),
        67 => ("Backspace", "Backspace", 8),
        92 => ("PageUp", "PageUp", 33),
        93 => ("PageDown", "PageDown", 34),
        111 => ("Escape", "Escape", 27),
        112 => ("Delete", "Delete", 46),
        113 | 114 => ("Control", "ControlLeft", 17),
        117 | 118 => ("Meta", "MetaLeft", 91),
        122 => ("Home", "Home", 36),
        123 => ("End", "End", 35),
        124 => ("Insert", "Insert", 45),
        _ => return None,
    })
}

pub(super) fn key_of(env: &Env, event: Ref) -> Result<Option<Key>, Thrown> {
    let int = |name: &str| env.call::<i32>(event, name, "()I", ());
    let (kind, code, meta) = (int("getAction")?, int("getKeyCode")?, int("getMetaState")?);
    if kind > 1 {
        return Ok(None);
    }
    let on = |bit: i32, out: u8| if meta & bit != 0 { out } else { 0 };
    let modifiers = on(0x1, modifier::SHIFT)
        | on(0x2, modifier::ALT)
        | on(0x1000, modifier::CONTROL)
        | on(0x1_0000, modifier::META);
    let is_down = kind == 0;
    let is_repeat = int("getRepeatCount")? > 0;
    let named = dom_key(code);
    let unit = int("getUnicodeChar")?;
    let letter = u32::try_from(unit).ok().and_then(char::from_u32).filter(|c| *c >= ' ');
    let (key, dom_code, number, text) = match (named, letter) {
        (Some((" ", code, number)), _) => (" ".to_owned(), code.to_owned(), number, " ".to_owned()),
        (Some((key, code, number)), _) => {
            let text = if key == "Enter" { "\r" } else { "" };
            (key.to_owned(), code.to_owned(), number, text.to_owned())
        }
        (None, Some(c)) => {
            let upper = c.to_ascii_uppercase();
            let code = match upper {
                'A'..='Z' => format!("Key{upper}"),
                '0'..='9' => format!("Digit{upper}"),
                _ => String::new(),
            };
            (c.to_string(), code, upper as u32, c.to_string())
        }
        (None, None) => return Ok(None),
    };
    let text =
        if is_down && modifiers & (modifier::CONTROL | modifier::META) == 0 { text } else { String::new() };
    Ok(Some(Key { is_down, is_repeat, key, code: dom_code, number, text, modifiers }))
}

fn key(view: &V, env: &Env, event: Ref) -> Result<bool, Thrown> {
    let client = view.get(env, Slot::Client)?;
    if !client.is_null()
        && let Some(object) = view.java(env)
    {
        let text = "(Landroid/webkit/WebView;Landroid/view/KeyEvent;)Z";
        if env.call::<bool>(client, "shouldOverrideKeyEvent", text, (object, event))? {
            return env.call(
                access(view, env)?,
                "super_dispatchKeyEvent",
                "(Landroid/view/KeyEvent;)Z",
                (event,),
            );
        }
    }
    let (Some(key), Some(page)) = (key_of(env, event)?, view.open_page()) else {
        return env.call(
            access(view, env)?,
            "super_dispatchKeyEvent",
            "(Landroid/view/KeyEvent;)Z",
            (event,),
        );
    };
    page.input(Input::Key(key));
    Ok(true)
}

/// Asks the platform to draw the view again.
pub(super) fn redraw(view: &View, env: &Env) -> Result<(), Thrown> {
    let shown = view.get(env, Slot::Fullscreen)?;
    for object in [view.java(env).unwrap_or(Ref::NULL), shown] {
        if !object.is_null() {
            env.call::<()>(object, "invalidate", "()V", ())?;
        }
    }
    Ok(())
}

/// Moves the scroll position of the view to that of the page.
pub(super) fn page_scrolled(view: &View, env: &Env, x: i32, y: i32) -> Result<(), Thrown> {
    let Some(object) = view.java(env) else { return Ok(()) };
    if visible_top(view, env)?.is_some() {
        return Ok(());
    }
    let old: (i32, i32) = (env.field(object, "mScrollX")?, env.field(object, "mScrollY")?);
    if old == (x, y) {
        return Ok(());
    }
    // Not through `scrollTo`, which would send the page there again.
    let access = access(view, env)?;
    env.call::<()>(access, "setScrollXRaw", "(I)V", (x,))?;
    env.call::<()>(access, "setScrollYRaw", "(I)V", (y,))?;
    env.call::<()>(access, "onScrollChanged", "(IIII)V", (x, y, old.0, old.1))?;
    env.call::<()>(access, "awakenScrollBars", "(I)V", (0,))?;
    redraw(view, env)
}

/// The app has scrolled the view. The page follows, if it is not there already.
fn view_scrolled(view: &V, env: &Env, x: i32, y: i32, _old_x: i32, _old_y: i32) {
    let _ = env;
    if let Some(page) = view.open_page() {
        page.scroll_to(x, y);
    }
}

fn range(view: &View, env: &Env, is_vertical: bool) -> Result<i32, Thrown> {
    let Some(object) = view.java(env) else { return Ok(0) };
    let own: i32 = env.call(object, if is_vertical { "getHeight" } else { "getWidth" }, "()I", ())?;
    let content = view.known.lock().content;
    Ok(own.max(if is_vertical { content.1 } else { content.0 }))
}

fn set_background(view: &V, env: &Env, color: i32) -> Result<(), Thrown> {
    view.known.lock().background = color as u32;
    view.tell_settings();
    redraw(view, env)
}

fn attached(view: &V, env: &Env) -> Result<(), Thrown> {
    if let Some(object) = view.java(env) {
        // Pages that scroll with a view around them show another part then.
        let observer: Ref =
            env.call(object, "getViewTreeObserver", "()Landroid/view/ViewTreeObserver;", ())?;
        let listener = super::callbacks::scroll_listener(env, view)?;
        let text = "(Landroid/view/ViewTreeObserver$OnScrollChangedListener;)V";
        env.call::<()>(observer, "addOnScrollChangedListener", text, (listener,))?;
    }
    if let Some(page) = view.open_page() {
        page.set_visible(!view.known.lock().is_paused);
    }
    Ok(())
}

pub(super) fn bind(kind: Kind<Arc<View>>) -> Kind<Arc<View>> {
    kind.method("onMeasure", measure)
        .method("onSizeChanged", |view: &V, env: &Env, width: i32| size_changed(view, env, width))
        .method("onDraw", draw)
        .method("preDispatchDraw", |_: &V, _: &Env, _: Ref| {})
        .method("setFrame", |view: &V, env: &Env, l: i32, t: i32, r: i32, b: i32| {
            env.call::<bool>(access(view, env)?, "super_setFrame", "(IIII)Z", (l, t, r, b))
        })
        .method("setLayoutParams", |view: &V, env: &Env, params: Ref| {
            let text = "(Landroid/view/ViewGroup$LayoutParams;)V";
            env.call::<()>(access(view, env)?, "super_setLayoutParams", text, (params,))
        })
        .method("onTouchEvent", touched)
        .method("onGenericMotionEvent", moved)
        .method("onHoverEvent", moved)
        .method("onTrackballEvent", |_: &V, _: &Env, _: Ref| false)
        .method("dispatchKeyEvent", key)
        .method("onKeyDown", |_: &V, _: &Env, _: i32, _: Ref| false)
        .method("onKeyUp", |_: &V, _: &Env, _: i32, _: Ref| false)
        .method("onKeyMultiple", |_: &V, _: &Env, _: i32, _: i32, _: Ref| false)
        .method("onScrollChanged", view_scrolled)
        .method("onOverScrolled", |view: &V, env: &Env, x: i32, y: i32, _: bool, _: bool| {
            env.call::<()>(access(view, env)?, "super_scrollTo", "(II)V", (x, y))
        })
        .method("computeScroll", |_: &V, _: &Env| {})
        .method("computeVerticalScrollRange", |view: &V, env: &Env| range(view, env, true))
        .method("computeHorizontalScrollRange", |view: &V, env: &Env| range(view, env, false))
        .method("computeVerticalScrollOffset", |view: &V, env: &Env| scroll(view, env, "mScrollY"))
        .method("computeHorizontalScrollOffset", |view: &V, env: &Env| scroll(view, env, "mScrollX"))
        .method("computeVerticalScrollExtent", |view: &V, env: &Env| match view.java(env) {
            Some(object) => env.call(object, "getHeight", "()I", ()),
            None => Ok(0),
        })
        .method("setBackgroundColor", set_background)
        .method("setLayerType", |_: &V, _: &Env, _: i32, _: Ref| {})
        .method("setOverScrollMode", |_: &V, _: &Env, _: i32| {})
        .method("setScrollBarStyle", |_: &V, _: &Env, _: i32| {})
        .method(
            "onDrawVerticalScrollBar",
            |view: &V, env: &Env, c: Ref, bar: Ref, l: i32, t: i32, r: i32, b: i32| {
                let text = "(Landroid/graphics/Canvas;Landroid/graphics/drawable/Drawable;IIII)V";
                env.call::<()>(
                    access(view, env)?,
                    "super_onDrawVerticalScrollBar",
                    text,
                    (c, bar, l, t, r, b),
                )
            },
        )
        .method("shouldDelayChildPressedState", |_: &V, _: &Env| true)
        .method("onAttachedToWindow", attached)
        .method("onDetachedFromWindow", |view: &V, _: &Env| {
            if let Some(page) = view.open_page() {
                page.set_visible(false);
            }
        })
        .method("onWindowVisibilityChanged", |view: &V, _: &Env, visibility: i32| {
            if let Some(page) = view.open_page() {
                page.set_visible(visibility == 0 && !view.known.lock().is_paused);
            }
        })
        .method("onVisibilityChanged", |view: &V, env: &Env, _: Ref, _: i32| {
            let is_shown = match view.java(env) {
                Some(object) => env.call::<bool>(object, "isShown", "()Z", ())?,
                None => false,
            };
            if let Some(page) = view.open_page() {
                page.set_visible(is_shown && !view.known.lock().is_paused);
            }
            Ok::<(), Thrown>(())
        })
        .method("onWindowFocusChanged", |view: &V, env: &Env, has: bool| {
            let is_focused = match view.java(env) {
                Some(object) => env.call::<bool>(object, "isFocused", "()Z", ())?,
                None => false,
            };
            if let Some(page) = view.open_page() {
                page.set_focused(has && is_focused);
            }
            Ok::<(), Thrown>(())
        })
        .method("onFocusChanged", |view: &V, _: &Env, focused: bool, _: i32, _: Ref| {
            if let Some(page) = view.open_page() {
                page.set_focused(focused);
            }
        })
        .method("requestFocus", |view: &V, env: &Env, direction: i32, rect: Ref| {
            let text = "(ILandroid/graphics/Rect;)Z";
            env.call::<bool>(access(view, env)?, "super_requestFocus", text, (direction, rect))
        })
        .method("onConfigurationChanged", |view: &V, _: &Env, _: Ref| view.tell_settings())
        .method("performLongClick", |view: &V, env: &Env| {
            env.call::<bool>(access(view, env)?, "super_performLongClick", "()Z", ())
        })
        .method("requestChildRectangleOnScreen", |_: &V, _: &Env, _: Ref, _: Ref, _: bool| false)
        .method("onStartTemporaryDetach", |_: &V, _: &Env| {})
        .method("onFinishTemporaryDetach", |_: &V, _: &Env| {})
        .method("onDragEvent", |_: &V, _: &Env, _: Ref| false)
        .method("onActivityResult", |_: &V, _: &Env, _: i32, _: i32, _: Ref| {})
        .method("getHandler", |_: &V, _: &Env, own: Ref| own)
        .method("findFocus", |_: &V, _: &Env, own: Ref| own)
        .method("onApplyWindowInsets", |view: &V, env: &Env, insets: Ref| {
            let text = "(Landroid/view/WindowInsets;)Landroid/view/WindowInsets;";
            env.call::<Ref>(access(view, env)?, "super_onApplyWindowInsets", text, (insets,))
        })
        .method("onCheckIsTextEditor", |view: &V, _: &Env| view.known.lock().editing.is_some())
        .method("onCreateInputConnection", editing::connection)
        .method("onProvideVirtualStructure", |_: &V, _: &Env, _: Ref| {})
        .method("getAccessibilityNodeProvider", nodes::provider)
        .method("onInitializeAccessibilityNodeInfo", |_: &V, _: &Env, _: Ref| {})
        .method("onInitializeAccessibilityEvent", |_: &V, _: &Env, _: Ref| {})
        .method("performAccessibilityAction", |view: &V, env: &Env, action: i32, arguments: Ref| {
            let text = "(ILandroid/os/Bundle;)Z";
            env.call::<bool>(
                access(view, env)?,
                "super_performAccessibilityAction",
                text,
                (action, arguments),
            )
        })
}

fn scroll(view: &View, env: &Env, name: &str) -> Result<i32, Thrown> {
    view.java(env).map_or(Ok(0), |object| env.field(object, name))
}
