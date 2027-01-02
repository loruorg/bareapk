//! The end of a session: its activities stop or go, and whoever waits for that hears of it.

use std::sync::atomic::Ordering;
use std::sync::mpsc::SyncSender;

use bareapk_vm::{Env, Thrown};

use super::{Item, Record, Stack, State};
use crate::natives::os::looper;
use crate::services::window;

impl Stack {
    /// The end of the session waits no more for an activity.
    pub(super) fn note_closed(&self, id: u64) {
        if let Some((waiting, tell)) = &mut *self.closing.lock() {
            waiting.retain(|w| *w != id);
            if waiting.is_empty() {
                // Whoever waited may have given up.
                let _ = tell.try_send(());
            }
        }
    }

    /// Stops all activities because the session ends, and tells `done` when they have saved their state. The platform waits
    /// in `onStop` for settings that are still to be written.
    pub fn close(&self, env: &Env, done: SyncSender<()>) -> Result<(), Thrown> {
        let open: Vec<u64> = {
            let records = self.records.lock();
            let is_open = |r: &&Record| matches!(r.state, State::Resumed | State::Pausing | State::Paused);
            records.list.iter().filter(is_open).map(|r| r.id).collect()
        };
        if open.is_empty() {
            let _ = done.try_send(());
        }
        *self.closing.lock() = Some((open.clone(), done));
        for id in open {
            // The app goes through the states in between by itself.
            let item = Item::new(env, "StopActivityItem")?;
            self.send(env, id, &[], Some(item.object))?;
        }
        Ok(())
    }

    /// Nothing is left to show. The last activities go away, and then the session ends. When the app has left notifications
    /// or services, a person still needs them, and the home screen comes. It comes too while somebody controls the device, and when
    /// it is the one of the app that has ended: behind it is nothing. One that ends again before it has a picture stays away.
    /// Tests of the app itself go on without a screen, and wait until the last activity is gone.
    pub(super) fn end(&self, env: &Env) -> Result<(), Thrown> {
        let was_home = self.records.lock().list.iter().any(|r| r.class == crate::system::HOME);
        let stays =
            || !was_home && !self.session.has_tests() && super::super::has_remains(env, &self.session);
        let home_returns = || self.has_lost_home() && !self.home_again.swap(true, Ordering::Relaxed);
        if self.session.is_controlled() || stays() || home_returns() {
            return self.open_home(env);
        }
        window::windows(env).leave();
        // The windows hear first that they have lost the focus.
        match looper::main(env.vm()) {
            Some(main) => {
                main.post(|env| super::super::stack(env).destroy_ended(env));
                Ok(())
            }
            None => self.destroy_ended(env),
        }
    }

    /// If the home screen of the app is among the activities that have ended.
    fn has_lost_home(&self) -> bool {
        let Some(home) = self.own_home().filter(|_| !self.session.has_tests()) else { return false };
        self.records.lock().list.iter().any(|r| r.finishing && r.class == home.name)
    }

    /// Destroys the activities that have ended. Tests can have started the next one meanwhile, which stays.
    fn destroy_ended(&self, env: &Env) -> Result<(), Thrown> {
        let _turn = self.turn(env);
        let left: Vec<u64> = {
            let records = self.records.lock();
            let ended = |r: &&Record| r.finishing && r.state != State::Destroying;
            records.list.iter().filter(ended).map(|r| r.id).collect()
        };
        left.into_iter().try_for_each(|id| self.destroy(env, id))
    }
}
