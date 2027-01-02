//! A finger that rests on a page, and the bar of the platform for words that it has selected.

use std::sync::{Arc, Weak};

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use bareapk_web::page::{Input, Selected, TouchAction};

use super::view::{Slot, View};
use super::{messages, on_main};
use crate::services::{at_first, clipboard};

const CLASS: &str = "com/android/webview/chromium/SelectionBar";
/// `ActionMode.TYPE_FLOATING`.
const FLOATING: i32 = 1;
/// How far a finger may move and still rest, in dp.
const SLOP: f32 = 8.0;

/// `android.R.id.*` and `android.R.string.*` of the entries.
const COPY: (i32, i32) = (0x0102_0021, 0x0104_0001);
const SHARE: (i32, i32) = (0x0102_0035, 0);
const SELECT_ALL: (i32, i32) = (0x0102_001f, 0x0104_000d);

type B = This<Weak<View>>;

/// Follows a touch, so that a finger that rests becomes a long click of the view, which apps listen to.
pub(super) fn follow(
    view: &View,
    env: &Env,
    is_first: bool,
    what: TouchAction,
    place: Option<(f32, f32)>,
) -> Result<(), Thrown> {
    let density = view.web.session.device.state().display.density as f32 / 160.0;
    if !is_first {
        let mut known = view.known.lock();
        let start = known.touched;
        let has_moved = place.is_none_or(|(x, y)| {
            (x - start.0).abs() > SLOP * density || (y - start.1).abs() > SLOP * density
        });
        if what != TouchAction::Move || has_moved {
            known.resting = None;
        }
        return Ok(());
    }
    let Some(object) = view.java(env) else { return Ok(()) };
    let number = view.number();
    {
        let mut known = view.known.lock();
        known.resting = Some(number);
        (known.is_spent, known.is_selecting) = (false, false);
    }
    let me = view.weak();
    let task = messages::task(env, move |_| {
        let Some(view) = still_resting(&me, number) else { return Ok(()) };
        let Some(page) = view.open_page() else { return Ok(()) };
        let vm = view.web.vm();
        page.is_touch_free(Box::new(move |is_free| {
            if is_free {
                on_main(&vm, move |env| pressed_long(env, &me, number));
            }
        }));
        Ok(())
    })?;
    let wait: i32 = env.call_static("android/view/ViewConfiguration", "getLongPressTimeout", "()I", ())?;
    env.call::<bool>(object, "postDelayed", "(Ljava/lang/Runnable;J)Z", (task, i64::from(wait))).map(|_| ())
}

fn still_resting(view: &Weak<View>, number: u64) -> Option<Arc<View>> {
    view.upgrade().filter(|v| v.known.lock().resting == Some(number))
}

/// The app may use a long click for itself. If it does not, the click selects a word.
fn pressed_long(env: &Env, view: &Weak<View>, number: u64) -> Result<(), Thrown> {
    let Some(view) = still_resting(view, number) else { return Ok(()) };
    let (Some(object), Some(page)) = (view.java(env), view.open_page()) else { return Ok(()) };
    let (x, y) = view.known.lock().touched;
    if env.call::<bool>(object, "performLongClick", "()Z", ())? {
        spend(&view);
        return Ok(());
    }
    let (me, vm) = (Arc::downgrade(&view), view.web.vm());
    page.select_at(
        x,
        y,
        Box::new(move |is_selected| {
            if is_selected {
                on_main(&vm, move |_| {
                    if let Some(view) = still_resting(&me, number) {
                        spend(&view);
                        view.known.lock().is_selecting = true;
                    }
                    Ok(())
                });
            }
        }),
    );
    Ok(())
}

/// The page gets nothing more of this touch, so that its end is no click.
fn spend(view: &View) {
    {
        let mut known = view.known.lock();
        known.resting = None;
        known.is_spent = true;
    }
    if let Some(page) = view.open_page() {
        page.input(Input::Touch { action: TouchAction::Cancel, fingers: Vec::new() });
    }
}

/// Words were selected, or are no longer.
pub(super) fn changed(env: &Env, view: &View, words: Option<Selected>) -> Result<(), Thrown> {
    let had = std::mem::replace(&mut view.known.lock().selected, words.clone()).is_some();
    let bar = view.get(env, Slot::Bar)?;
    match (words, bar.is_null()) {
        (Some(_), false) => env.call(bar, "invalidateContentRect", "()V", ()),
        (Some(_), true) if !had => show(env, view),
        (None, false) => {
            view.set(env, Slot::Bar, Ref::NULL)?;
            env.call(bar, "finish", "()V", ())
        }
        _ => Ok(()),
    }
}

fn show(env: &Env, view: &View) -> Result<(), Thrown> {
    let Some(object) = view.java(env) else { return Ok(()) };
    Kind::ensure(env, CLASS, || {
        Kind::new(CLASS, "android/view/ActionMode$Callback2", &[])
            .method("onCreateActionMode", |_: &B, env: &Env, _: Ref, menu: Ref| {
                let text = "(IIII)Landroid/view/MenuItem;";
                for (order, (id, title)) in [COPY, SELECT_ALL].into_iter().enumerate() {
                    env.call::<Ref>(menu, "add", text, (0, id, order as i32, title))?;
                }
                let text = "(IIILjava/lang/CharSequence;)Landroid/view/MenuItem;";
                let title = share_title(env)?;
                env.call::<Ref>(menu, "add", text, (0, SHARE.0, 2, title))?;
                Ok::<bool, Thrown>(true)
            })
            .method("onPrepareActionMode", |_: &B, _: &Env, _: Ref, _: Ref| false)
            .method("onActionItemClicked", |b: &B, env: &Env, bar: Ref, item: Ref| {
                let id: i32 = env.call(item, "getItemId", "()I", ())?;
                match b.upgrade() {
                    Some(view) => chosen(env, &view, bar, id),
                    None => Ok(false),
                }
            })
            .method("onDestroyActionMode", |b: &B, env: &Env, _: Ref| {
                let Some(view) = b.upgrade() else { return Ok(()) };
                view.set(env, Slot::Bar, Ref::NULL)?;
                if view.known.lock().selected.take().is_some()
                    && let Some(page) = view.open_page()
                {
                    page.clear_selection();
                }
                Ok::<(), Thrown>(())
            })
            .method("onGetContentRect", |b: &B, env: &Env, _: Ref, _: Ref, rect: Ref| {
                let bounds = b.upgrade().and_then(|v| v.known.lock().selected.as_ref().map(|s| s.bounds));
                let [left, top, right, bottom] = bounds.unwrap_or_default();
                env.call::<()>(rect, "set", "(IIII)V", (left, top, right, bottom))
            })
    })?;
    let callback = env.new_of_kind(CLASS, "()V", (), view.weak())?;
    // Through the view, because apps replace this method to have entries of their own.
    let text = "(Landroid/view/ActionMode$Callback;I)Landroid/view/ActionMode;";
    let bar: Ref = env.call(object, "startActionMode", text, (callback, FLOATING))?;
    view.set(env, Slot::Bar, bar)
}

/// "Share" in the language of the device.
fn share_title(env: &Env) -> Result<Ref, Thrown> {
    let resources: Ref = env.call_static(
        "android/content/res/Resources",
        "getSystem",
        "()Landroid/content/res/Resources;",
        (),
    )?;
    let name = |text: &str| env.new_string(text);
    let text = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I";
    let names = (name("share")?, name("string")?, name("android")?);
    let id: i32 = env.call(resources, "getIdentifier", text, names)?;
    if id == 0 { name("Share") } else { env.call(resources, "getText", "(I)Ljava/lang/CharSequence;", (id,)) }
}

fn chosen(env: &Env, view: &View, bar: Ref, id: i32) -> Result<bool, Thrown> {
    let words = view.known.lock().selected.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    if id == SELECT_ALL.0 {
        view.page().select_all();
        return Ok(true);
    }
    if id == COPY.0 {
        at_first(env, |env| clipboard::of(env.vm()).set_text(env, &words))?;
    } else if id == SHARE.0
        && let Some(object) = view.java(env)
    {
        share(env, object, &words)?;
    } else {
        return Ok(false);
    }
    env.call::<()>(bar, "finish", "()V", ())?;
    Ok(true)
}

fn share(env: &Env, view: Ref, words: &str) -> Result<(), Thrown> {
    const INTENT: &str = "android/content/Intent";
    let name = |text: &str| env.new_string(text);
    let intent = env.new_object(INTENT, "(Ljava/lang/String;)V", (name("android.intent.action.SEND")?,))?;
    env.call::<Ref>(
        intent,
        "setType",
        "(Ljava/lang/String;)Landroid/content/Intent;",
        (name("text/plain")?,),
    )?;
    let text = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "putExtra", text, (name("android.intent.extra.TEXT")?, name(words)?))?;
    let text = "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;";
    let chooser: Ref = env.call_static(INTENT, "createChooser", text, (intent, Ref::NULL))?;
    let context: Ref = env.call(view, "getContext", "()Landroid/content/Context;", ())?;
    env.call(context, "startActivity", "(Landroid/content/Intent;)V", (chooser,))
}
