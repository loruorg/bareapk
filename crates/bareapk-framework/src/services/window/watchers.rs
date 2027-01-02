//! Tools that want to know when the screen has another size, rotation or language: `IDisplayWindowListener`, and `IRotationWatcher`
//! for the rotation alone.

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use crate::services::display::DEFAULT_DISPLAY;
use crate::services::given::Audience;
use crate::session::{Session, session};

#[derive(Default)]
struct Watchers {
    displays: Audience,
    rotations: Audience,
    /// What those of the rotation know.
    rotation: Mutex<i32>,
}

/// Gives the displays that are there already. The displays of apps do not count, because a tool watches the screen.
pub(super) fn add(env: &Env, listener: Ref) -> Result<Ref, Thrown> {
    env.vm().extension::<Watchers>().displays.add(env, listener, ())?;
    env.new_array_from(&[DEFAULT_DISPLAY])
}

pub(super) fn remove(env: &Env, listener: Ref) {
    env.vm().extension::<Watchers>().displays.remove(env, listener);
}

/// Gives the rotation that it is now.
pub(super) fn add_for_rotation(env: &Env, watcher: Ref) -> Result<i32, Thrown> {
    let (all, now) = (env.vm().extension::<Watchers>(), session(env).device.state().rotation());
    if all.rotations.is_empty() {
        *all.rotation.lock() = now;
    }
    all.rotations.add(env, watcher, ())?;
    Ok(now)
}

pub(super) fn remove_for_rotation(env: &Env, watcher: Ref) {
    env.vm().extension::<Watchers>().rotations.remove(env, watcher);
}

/// The device has another configuration.
pub(super) fn tell(env: &Env, session: &Session) -> Result<(), Thrown> {
    let all = env.vm().extension::<Watchers>();
    if !all.rotations.is_empty() {
        let now = session.device.state().rotation();
        let before = std::mem::replace(&mut *all.rotation.lock(), now);
        if before != now {
            all.rotations.tell(env, |watcher| env.call(watcher, "onRotationChanged", "(I)V", (now,)))?;
        }
    }
    if all.displays.is_empty() {
        return Ok(());
    }
    let configuration = session.device.configuration(env)?;
    let types = "(ILandroid/content/res/Configuration;)V";
    all.displays.tell(env, |listener| {
        env.call(listener, "onDisplayConfigurationChanged", types, (DEFAULT_DISPLAY, configuration))
    })
}
