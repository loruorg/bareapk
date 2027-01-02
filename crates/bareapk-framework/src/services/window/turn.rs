//! The rotation of the screen: what it is, who wants to know it, and one that stays, whoever holds the device.

use bareapk_vm::{Env, Ref, Service};

use super::{Manager, watchers};
use crate::services::effects;

pub(super) fn methods(service: Service<Manager>) -> Service<Manager> {
    type M = Manager;
    service
        .method("getDefaultDisplayRotation", |m: &M, _: &Env| m.state().rotation())
        .method("watchRotation", |_: &M, env: &Env, watcher: Ref| watchers::add_for_rotation(env, watcher))
        .method("removeRotationWatcher", |_: &M, env: &Env, watcher: Ref| {
            watchers::remove_for_rotation(env, watcher);
        })
        // The screen turns at once, so it is never only proposed.
        .method("registerProposedRotationListener", |m: &M, _: &Env| m.state().rotation())
        .method("registerDisplayWindowListener", |_: &M, env: &Env, listener: Ref| {
            watchers::add(env, listener)
        })
        .method("unregisterDisplayWindowListener", |_: &M, env: &Env, listener: Ref| {
            watchers::remove(env, listener);
        })
        .method("isRotationFrozen", |_: &M, env: &Env| effects::is_turn_fixed(env))
        .method("isDisplayRotationFrozen", |_: &M, env: &Env| effects::is_turn_fixed(env))
        .method("freezeRotation", |m: &M, env: &Env, rotation: i32| {
            effects::fix_turn(env, rotation, m.state().rotation())
        })
        .method("freezeDisplayRotation", |m: &M, env: &Env, _display: i32, rotation: i32| {
            effects::fix_turn(env, rotation, m.state().rotation())
        })
        .method("thawRotation", |_: &M, env: &Env| effects::free_turn(env))
        .method("thawDisplayRotation", |_: &M, env: &Env| effects::free_turn(env))
}
