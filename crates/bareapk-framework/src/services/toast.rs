//! Toasts. On a phone the program for the bars of the system draws them. Here the platform's own code for that runs in the
//! process of the app.

use std::collections::VecDeque;
use std::sync::Arc;

use bareapk_control::Event;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::alarm;
use crate::java;
use crate::natives::os::looper;
use crate::session::session;

/// How long the notification service of a phone shows a toast, in milliseconds.
const SHORT: i64 = 2000;
const LONG: i64 = 3500;
/// `Toast.LENGTH_LONG`.
const LENGTH_LONG: i32 = 1;
/// `Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL`, and the distance from the edge in dp.
const PLACE: i32 = 0x51;
const DISTANCE: i32 = 64;

#[derive(Clone)]
enum What {
    /// The text of a toast that the system draws.
    Text(Arc<Global>),
    /// `ITransientNotification` of a toast that the app draws.
    View(Arc<Global>),
}

#[derive(Clone)]
struct Toast {
    token: Arc<Global>,
    what: What,
    duration: i32,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<Toast>,
    /// The one on the screen, with its number and for a text its `ToastPresenter`.
    shown: Option<(Toast, u64, Option<Arc<Global>>)>,
    count: u64,
}

#[derive(Default)]
struct Toasts(Mutex<State>);

fn toasts(env: &Env) -> Arc<Toasts> {
    env.vm().extension::<Toasts>()
}

pub(super) fn show_text(env: &Env, token: Ref, text: Ref, duration: i32) -> Result<(), Thrown> {
    let words = java::string(env, text)?.unwrap_or_default();
    session(env).host.event(Event::Toast { text: words });
    add(env, token, What::Text(Arc::new(env.global(text))), duration);
    Ok(())
}

pub(super) fn show_view(env: &Env, token: Ref, object: Ref, duration: i32) -> Result<(), Thrown> {
    // The object is that of the app itself, so its view can be read.
    let class = env.find_class("android/widget/Toast$TN")?;
    if env.class_of(object).is_subclass_of(class) {
        let mut words = Vec::new();
        let view: Ref = env.field(object, "mNextView")?;
        texts(env, env.call(view, "get", "()Ljava/lang/Object;", ())?, &mut words)?;
        session(env).host.event(Event::Toast { text: words.join(" ") });
    }
    add(env, token, What::View(Arc::new(env.global(object))), duration);
    Ok(())
}

/// The texts of a view and of all in it.
fn texts(env: &Env, view: Ref, out: &mut Vec<String>) -> Result<(), Thrown> {
    let is = |class: &str| -> Result<bool, Thrown> {
        Ok(!view.is_null() && env.class_of(view).is_subclass_of(env.find_class(class)?))
    };
    if is("android/widget/TextView")? {
        let text = env.call(view, "getText", "()Ljava/lang/CharSequence;", ())?;
        out.extend(java::string(env, text)?);
    } else if is("android/view/ViewGroup")? {
        for n in 0..env.call::<i32>(view, "getChildCount", "()I", ())? {
            texts(env, env.call(view, "getChildAt", "(I)Landroid/view/View;", (n,))?, out)?;
        }
    }
    Ok(())
}

fn add(env: &Env, token: Ref, what: What, duration: i32) {
    let token = Arc::new(env.global(token));
    toasts(env).0.lock().waiting.push_back(Toast { token, what, duration });
    later(env, next);
}

/// Views belong to the main thread, and any thread can show a toast.
fn later(env: &Env, work: fn(&Env) -> Result<(), Thrown>) {
    if let Some(main) = looper::main(env.vm()) {
        main.post(work);
    }
}

/// Shows the next toast, if the screen has none.
fn next(env: &Env) -> Result<(), Thrown> {
    let all = toasts(env);
    let (toast, number) = {
        let mut state = all.0.lock();
        if state.shown.is_some() {
            return Ok(());
        }
        let Some(toast) = state.waiting.pop_front() else { return Ok(()) };
        state.count += 1;
        let number = state.count;
        state.shown = Some((toast.clone(), number, None));
        (toast, number)
    };
    // On a phone an error here is one of the system, so it does not reach the app.
    env.ignore(put_on_screen(env, &all, &toast));
    let time = if toast.duration == LENGTH_LONG { LONG } else { SHORT };
    alarm::after(env, time, move |env| hide(env, number));
    Ok(())
}

fn put_on_screen(env: &Env, all: &Toasts, toast: &Toast) -> Result<(), Thrown> {
    let window = env.new_object("android/os/Binder", "()V", ())?;
    match &toast.what {
        What::View(object) => env.call(object.get(env), "show", "(Landroid/os/IBinder;)V", (window,)),
        What::Text(text) => {
            let presenter = present(env, toast, text.get(env), window)?;
            if let Some(shown) = &mut all.0.lock().shown {
                shown.2 = Some(Arc::new(env.global(presenter)));
            }
            Ok(())
        }
    }
}

/// Puts a text on the screen. Gives the `ToastPresenter` that can take it away.
fn present(env: &Env, toast: &Toast, text: Ref, window: Ref) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/widget/ToastPresenter";
    let context: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentApplication",
        "()Landroid/app/Application;",
        (),
    )?;
    let (helpers, manager) = (super::find(env, "accessibility")?, super::find(env, "notification")?);
    let package = env.new_string(session(env).app.package())?;
    let descriptor = "(Landroid/content/Context;Landroid/view/accessibility/IAccessibilityManager;\
                      Landroid/app/INotificationManager;Ljava/lang/String;)V";
    let presenter = env.new_object(CLASS, descriptor, (context, helpers, manager, package))?;
    let descriptor = "(Landroid/content/Context;Ljava/lang/CharSequence;)Landroid/view/View;";
    let view: Ref = env.call_static(CLASS, "getTextToastView", descriptor, (context, text))?;
    let distance = DISTANCE * session(env).device.state().display.density as i32 / 160;
    let descriptor = "(Landroid/view/View;Landroid/os/IBinder;Landroid/os/IBinder;IIIIFF\
                      Landroid/app/ITransientNotificationCallback;)V";
    let arguments =
        (view, toast.token.get(env), window, toast.duration, PLACE, 0, distance, 0.0f32, 0.0f32, Ref::NULL);
    env.call::<()>(presenter, "show", descriptor, arguments)?;
    Ok(presenter)
}

fn hide(env: &Env, number: u64) -> Result<(), Thrown> {
    let Some((toast, _, presenter)) = toasts(env).0.lock().shown.take_if(|(_, n, _)| *n == number) else {
        return Ok(());
    };
    match (&toast.what, presenter) {
        (What::View(object), _) => env.call::<()>(object.get(env), "hide", "()V", ())?,
        (What::Text(_), Some(presenter)) => {
            let descriptor = "(Landroid/app/ITransientNotificationCallback;)V";
            env.call::<()>(presenter.get(env), "hide", descriptor, (Ref::NULL,))?;
        }
        (What::Text(_), None) => {}
    }
    next(env)
}

pub(super) fn cancel(env: &Env, token: Ref) {
    let all = toasts(env);
    let mut state = all.0.lock();
    state.waiting.retain(|t| t.token.get(env) != token);
    let shown =
        state.shown.as_ref().filter(|(t, ..)| t.token.get(env) == token).map(|(_, number, _)| *number);
    drop(state);
    if let (Some(number), Some(main)) = (shown, looper::main(env.vm())) {
        main.post(move |env| hide(env, number));
    }
}
