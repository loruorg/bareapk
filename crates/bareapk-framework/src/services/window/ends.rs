//! How windows go away: one by one, or all of an activity whose process has ended.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::{BASE, Window, Windows};
use crate::natives::os::remote;
use crate::services::alarm;
use crate::services::given::binder_of;

impl Windows {
    /// A window goes with its process.
    pub(super) fn watch(self: &Arc<Self>, env: &Env, window: Ref) -> Result<(), Thrown> {
        // The list holds the window as long as it is there, and the kernel holds what waits here, so this holds neither.
        let (own, object) = (Arc::downgrade(self), env.weak(window));
        remote::when_gone(env, binder_of(env, window), move |env| {
            if let (Some(own), Some(window)) = (own.upgrade(), object.get(env)) {
                own.remove(env, window);
            }
        })
    }

    pub(super) fn remove(self: &Arc<Self>, env: &Env, window: Ref) {
        /// So long a picture stays when the activity draws nothing more.
        const FROZEN_MS: i64 = 2000;
        let binder = binder_of(env, window);
        let gone = [&self.list, &self.apart].into_iter().find_map(|all| {
            let mut all = all.lock();
            let at = all.iter().position(|w| w.binder.get(env) == binder)?;
            Some(all.remove(at))
        });
        let last =
            gone.filter(|w| w.kind == BASE && w.visible && w.is_drawn && self.is_held(env, w.token.get(env)));
        if let Some(w) = last {
            self.last.lock().push((w.owner, w.layer));
            let own = self.clone();
            alarm::after(env, FROZEN_MS, move |env| {
                own.forget_last(env, None);
                Ok(())
            });
        }
        self.changed(env);
    }

    /// The process of an activity has ended, and with it all windows of the activity.
    pub fn forget_activity(&self, env: &Env, token: Ref) {
        for all in [&self.list, &self.apart] {
            let gone: Vec<Window> = all.lock().extract_if(.., |w| w.owner.get(env) == token).collect();
            drop(gone);
        }
        self.forget_last(env, Some(token));
        self.changed(env);
    }

    /// Takes the last picture of an activity from the screen, or of all.
    pub(super) fn forget_last(&self, env: &Env, token: Option<Ref>) {
        let is_less = {
            let mut last = self.last.lock();
            let before = last.len();
            last.retain(|(of, _)| token.is_some_and(|token| of.get(env) != token));
            last.len() < before
        };
        if is_less {
            self.changed(env);
        }
    }
}
