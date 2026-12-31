//! `WindowInfosListener`: tools and tests hear which windows are on the screen.

use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Peer, Ref, Registry, Thrown, Weak};
use parking_lot::Mutex;

use crate::java;
use crate::services::window;
use crate::session::session;
use crate::web::worker::Worker;

const CLASS: &str = "android/window/WindowInfosListener";
const DISPLAY: &str = "android/window/WindowInfosListener$DisplayInfo";
const HANDLE: &str = "android/view/InputWindowHandle";
/// `WindowManager.LayoutParams.FLAG_*`, with the bits of `InputConfig` that say the same.
const FLAGS: [(i32, i32); 2] = [(0x8, 1 << 2), (0x10, 1 << 3)];

/// The Rust side of a listener.
struct Listener(Arc<Weak>);

#[derive(Default)]
struct Listeners {
    all: Mutex<Vec<Arc<Weak>>>,
    /// A listener can wait for the main thread, which changes the windows.
    worker: OnceLock<Worker>,
}

/// The windows that a person sees, the highest first.
fn handles(env: &Env) -> Result<Ref, Thrown> {
    let windows = window::windows_of(env.vm());
    let seen = windows.map(|w| w.seen(env)).transpose()?.unwrap_or_default();
    java::array(env, HANDLE, seen, |seen| {
        let out = env.new_object(HANDLE, "(Landroid/view/InputApplicationHandle;I)V", (Ref::NULL, 0))?;
        let (left, top, right, bottom) = seen.frame;
        let flags: i32 = env.field(seen.params, "flags")?;
        let config = FLAGS.iter().filter(|(flag, _)| flags & flag != 0).map(|(_, bit)| bit).sum::<i32>();
        for (name, value) in [
            ("frameLeft", left),
            ("frameTop", top),
            ("frameRight", right),
            ("frameBottom", bottom),
            ("layoutParamsFlags", flags),
            ("inputConfig", config),
        ] {
            env.set_field(out, name, value)?;
        }
        let title: Ref = env.call(seen.params, "getTitle", "()Ljava/lang/CharSequence;", ())?;
        java::set_text(env, out, "name", java::string(env, title)?.as_deref())?;
        env.call::<()>(out, "setWindowToken", "(Landroid/view/IWindow;)V", (seen.window,))?;
        Ok(out)
    })
}

fn displays(env: &Env) -> Result<Ref, Thrown> {
    let (width, height) = session(env).device.state().size();
    java::array(env, DISPLAY, [()], |()| {
        let matrix = env.new_object("android/graphics/Matrix", "()V", ())?;
        env.new_object(DISPLAY, "(IIILandroid/graphics/Matrix;)V", (0, width, height, matrix))
    })
}

/// The windows may be others now.
pub(crate) fn changed(env: &Env) {
    let listeners = env.vm().extension::<Listeners>();
    if listeners.all.lock().is_empty() {
        return;
    }
    let own = listeners.clone();
    listeners.worker.get_or_init(|| Worker::new(env.vm(), "WindowInfos")).run(move |env| {
        env.ignore(own.tell(env));
    });
}

impl Listeners {
    fn tell(&self, env: &Env) -> Result<(), Thrown> {
        let all = self.all.lock().clone();
        let (windows, displays) = (handles(env)?, displays(env)?);
        for listener in all.iter().filter_map(|l| l.get(env)) {
            let types =
                "([Landroid/view/InputWindowHandle;[Landroid/window/WindowInfosListener$DisplayInfo;)V";
            env.call::<()>(listener, "onWindowInfosChanged", types, (windows, displays))?;
        }
        Ok(())
    }
}

/// Gives the present state, and later changes to the listener.
fn listen(env: &Env, listener: Peer<Listener>) -> Result<Ref, Thrown> {
    let listeners = env.vm().extension::<Listeners>();
    {
        let mut all = listeners.all.lock();
        if !all.iter().any(|l| Arc::ptr_eq(l, &listener.0)) {
            all.push(listener.0.clone());
        }
    }
    let now = (handles(env)?, displays(env)?);
    env.new_object("android/util/Pair", "(Ljava/lang/Object;Ljava/lang/Object;)V", now)
}

pub(super) fn register(reg: &mut Registry) {
    type L = Peer<Listener>;
    reg.class(CLASS)
        .method("nativeCreate", "(Landroid/window/WindowInfosListener;)J", |env: &Env, object: Ref| {
            Peer::new(env, Listener(Arc::new(env.weak(object))))
        })
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<Listener>::finalizer(env))
        .method("nativeRegister", "(J)Landroid/util/Pair;", listen)
        .method("nativeUnregister", "(J)V", |env: &Env, listener: L| {
            env.vm().extension::<Listeners>().all.lock().retain(|l| !Arc::ptr_eq(l, &listener.0));
        });
}
