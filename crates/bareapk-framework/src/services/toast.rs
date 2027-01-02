//! Toasts. On a phone the program for the bars of the system draws them. Here the platform's own code for that runs in the
//! process of the app.

use std::collections::VecDeque;
use std::sync::Arc;

use bareapk_control::{Event, LogLevel};
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::given::{binder_of, living, unless_gone};
use super::{activity, alarm};
use crate::java;
use crate::natives::os::{looper, remote};
use crate::session::session;

/// How long the notification service of a phone shows a toast, in milliseconds.
const SHORT: i64 = 2000;
const LONG: i64 = 3500;
/// `Toast.LENGTH_LONG`.
const LENGTH_LONG: i32 = 1;
/// So many toasts of an app wait at most, with the one on the screen. A phone drops more.
const MOST: usize = 5;
/// From this version on, an app that nobody sees cannot show views of its own.
const BLOCKS_VIEWS: i32 = 30;
/// `Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL`, and the distance from the edge in dp.
const PLACE: i32 = 0x51;
const DISTANCE: i32 = 64;

#[derive(Clone)]
enum What {
    /// The text of a toast that the system draws, and the `ITransientNotificationCallback` that hears about it, or null.
    Text(Arc<Global>, Arc<Global>),
    /// `ITransientNotification` of a toast that the app draws.
    View(Arc<Global>),
}

#[derive(Clone)]
struct Toast {
    /// The package that shows it.
    package: String,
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

pub(super) fn show_text(
    env: &Env,
    package: String,
    token: Ref,
    text: Ref,
    duration: i32,
    listener: Ref,
) -> Result<(), Thrown> {
    let words = java::string(env, text)?.unwrap_or_default();
    session(env).host.event(Event::Toast { text: words });
    add(
        env,
        package,
        token,
        What::Text(Arc::new(env.global(text)), Arc::new(env.global(listener))),
        duration,
    );
    Ok(())
}

pub(super) fn show_view(
    env: &Env,
    package: String,
    token: Ref,
    object: Ref,
    duration: i32,
) -> Result<(), Thrown> {
    let far = remote::at_owner(env, binder_of(env, object), words_of)?;
    if let Some(words) = far.map_or_else(|| words_of(env, object), Ok)? {
        session(env).host.event(Event::Toast { text: words });
    }
    add(env, package, token, What::View(Arc::new(env.global(object))), duration);
    Ok(())
}

/// What the view of a toast says. `object` is that of the app itself. None when it is no object of the platform.
fn words_of(env: &Env, object: Ref) -> Result<Option<String>, Thrown> {
    let class = env.find_class("android/widget/Toast$TN")?;
    if !env.class_of(object).is_subclass_of(class) {
        return Ok(None);
    }
    let mut words = Vec::new();
    let view: Ref = env.field(object, "mNextView")?;
    texts(env, env.call(view, "get", "()Ljava/lang/Object;", ())?, &mut words)?;
    Ok(Some(words.join(" ")))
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

fn add(env: &Env, package: String, token: Ref, what: What, duration: i32) {
    {
        let all = toasts(env);
        let mut state = all.0.lock();
        // The same toast again changes nothing while it is on the screen, and keeps its place while it waits.
        if state.shown.as_ref().is_some_and(|(t, ..)| t.token.get(env) == token) {
            return;
        }
        if let Some(known) = state.waiting.iter_mut().find(|t| t.token.get(env) == token) {
            known.duration = duration;
            return;
        }
        if state.waiting.len() + usize::from(state.shown.is_some()) >= MOST {
            let text = format!("Package has already queued {MOST} toasts. Not showing more.");
            session(env).log.write(0, LogLevel::Error, "NotificationService".into(), text);
            return;
        }
        state.waiting.push_back(Toast { package, token: Arc::new(env.global(token)), what, duration });
    }
    later(env, next);
}

/// If the highest activity belongs to a package, and a person can see it.
fn is_seen(env: &Env, package: &str) -> bool {
    let first = activity::states(env.vm()).into_iter().next();
    first.is_some_and(|(owner, _, state)| owner == package && !matches!(state, "STOPPED" | "DESTROYING"))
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
        let target = session(env).package(&toast.package).map_or(0, |app| app.manifest.target_sdk);
        let is_blocked = matches!(toast.what, What::View(_)) && target >= BLOCKS_VIEWS;
        if is_blocked && !is_seen(env, &toast.package) {
            let text = "Blocking custom toast from an app that is not in the foreground";
            session(env).log.write(0, LogLevel::Warn, "NotificationService".into(), text.into());
            drop(state);
            return next(env);
        }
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
        What::Text(text, listener) => {
            let presenter = present(env, toast, text.get(env), window, listener.get(env))?;
            if let Some(shown) = &mut all.0.lock().shown {
                shown.2 = Some(Arc::new(env.global(presenter)));
            }
            Ok(())
        }
    }
}

/// Puts a text on the screen. Gives the `ToastPresenter` that can take it away.
fn present(env: &Env, toast: &Toast, text: Ref, window: Ref, listener: Ref) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/widget/ToastPresenter";
    let context: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentApplication",
        "()Landroid/app/Application;",
        (),
    )?;
    let (helpers, manager) =
        (super::interface(env, "accessibility")?, super::interface(env, "notification")?);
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
        (view, toast.token.get(env), window, toast.duration, PLACE, 0, distance, 0.0f32, 0.0f32, listener);
    env.call::<()>(presenter, "show", descriptor, arguments)?;
    Ok(presenter)
}

fn hide(env: &Env, number: u64) -> Result<(), Thrown> {
    let Some((toast, _, presenter)) = toasts(env).0.lock().shown.take_if(|(_, n, _)| *n == number) else {
        return Ok(());
    };
    match (&toast.what, presenter) {
        (What::View(object), _) => unless_gone(env, env.call(object.get(env), "hide", "()V", ()))?,
        (What::Text(_, listener), Some(presenter)) => {
            let descriptor = "(Landroid/app/ITransientNotificationCallback;)V";
            // The app can have ended meanwhile. On a phone its toast stays for its time, and only the log of the system tells.
            let listener = living(env, listener.get(env))?;
            env.call::<()>(presenter.get(env), "hide", descriptor, (listener,))?;
        }
        (What::Text(..), None) => {}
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
