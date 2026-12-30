//! Changes of the device while activities live: rotation, size, language and theme.
//!
//! An activity that says in its manifest that it takes a change by itself is told about it. All others are made again.
//! Activities that nobody sees get their turn when they come back.

use bareapk_control::Event;
use bareapk_vm::{Env, Ref, Thrown};

use super::{Item, Stack, State};
use crate::device::State as DeviceState;
use crate::services::{display, window};

/// `Configuration.diff` counts from this version of the resources. Such changes never make an activity again.
const ASSETS_CHANGED: i32 = i32::MIN;

/// What an activity has to hear about changes of the device.
#[derive(Default)]
pub(super) struct Missed {
    pub items: Vec<Ref>,
    /// The activity is destroyed and made again.
    pub makes_again: bool,
}

impl Stack {
    /// Changes the device and tells everybody.
    pub fn change_device(&self, env: &Env, change: impl FnOnce(&mut DeviceState)) -> Result<(), Thrown> {
        let device = &self.session.device;
        let (before, size) = (device.configuration(env)?, device.state().size());
        device.change(change);
        let after = device.configuration(env)?;
        let text = "(Landroid/content/res/Configuration;)I";
        let changes: i32 = env.call::<i32>(before, "diffPublicOnly", text, (after,))? & !ASSETS_CHANGED;
        if changes == 0 {
            return Ok(());
        }
        let item = Item::new(env, "ConfigurationChangeItem")?.set("mConfiguration", after);
        self.send_to(env, Ref::NULL, &[item.object], None)?;
        display::changed(env)?;
        let (shown, hidden) = {
            let mut records = self.records.lock();
            let made = |r: &&mut super::Record| r.state != State::Waiting;
            records.list.iter_mut().filter(made).for_each(|r| r.changes |= changes);
            // Down to the first activity that covers all below it.
            let alive = records.list.iter().rev().filter(|r| !r.finishing);
            let mut covered = false;
            let seen = alive.take_while(|r| !std::mem::replace(&mut covered, !r.translucent));
            let shown: Vec<u64> = seen.filter(|r| r.state != State::Waiting).map(|r| r.id).collect();
            let hidden = records.list.iter().filter(|r| !shown.contains(&r.id));
            let hidden: Vec<_> = hidden.map(|r| r.token.clone()).collect();
            (shown, hidden)
        };
        for id in shown {
            let missed = self.missed_changes(env, id)?;
            if missed.items.is_empty() {
                continue;
            }
            // Only an activity that is made again has to get back into its state.
            let state = if !missed.makes_again {
                None
            } else if self.with(id, |r| r.state) == Some(State::Resumed) {
                Some(self.resume_item(env)?)
            } else {
                // It is seen below another one, and stays so.
                Some(Item::new(env, "PauseActivityItem")?.set("mDontReport", true).object)
            };
            self.send(env, id, &missed.items, state)?;
        }
        if let Some(windows) = window::windows_of(env.vm()) {
            windows.device_changed(env, &hidden)?;
        }
        let now = device.state().size();
        if now != size {
            self.session.host.event(Event::Resized { width: now.0 as u32, height: now.1 as u32 });
        }
        Ok(())
    }

    /// Starts the stopped activities again that can be seen through those above them.
    pub(super) fn uncover(&self, env: &Env) -> Result<(), Thrown> {
        let seen: Vec<u64> = {
            let mut records = self.records.lock();
            let alive = records.list.iter_mut().rev().filter(|r| !r.finishing);
            let mut covered = false;
            let seen = alive.take_while(|r| !std::mem::replace(&mut covered, !r.translucent));
            let stopped = seen.filter(|r| r.state == State::Stopped);
            stopped.map(|r| (r.state = State::Paused, r.id).1).collect()
        };
        for id in seen {
            let missed = self.missed_changes(env, id)?;
            let start = Item::new(env, "StartActivityItem")?;
            self.send(env, id, &missed.items, Some(start.object))?;
        }
        Ok(())
    }

    /// What an activity has to hear about changes since it was last told.
    pub(super) fn missed_changes(&self, env: &Env, id: u64) -> Result<Missed, Thrown> {
        let missed = self.with(id, |r| (std::mem::take(&mut r.changes), r.info.clone()));
        let Some((changes, info)) = missed.filter(|(changes, _)| *changes != 0) else {
            return Ok(Missed::default());
        };
        let takes: i32 = env.call(info.get(env), "getRealConfigChanged", "()I", ())?;
        let overrides = self.session.device.overrides(env)?;
        if changes & !takes == 0 {
            let item = Item::new(env, "ActivityConfigurationChangeItem")?.set("mConfiguration", overrides);
            return Ok(Missed { items: vec![item.object], makes_again: false });
        }
        let token = self.with(id, |r| r.token.clone());
        let has_window = window::windows_of(env.vm())
            .zip(token)
            .is_some_and(|(windows, token)| windows.hold(env, token.get(env)));
        let config = self.session.device.configuration(env)?;
        let text = "(Landroid/content/res/Configuration;Landroid/content/res/Configuration;)V";
        let merged = env.new_object("android/util/MergedConfiguration", text, (config, overrides))?;
        let results = self.results(env, id)?;
        let item = Item::new(env, "ActivityRelaunchItem")?
            .set("mConfigChanges", changes)
            .set("mConfig", merged)
            .set("mPendingResults", results.unwrap_or_default())
            // The old window stays until the new one has drawn. An activity that has none yet must add its own.
            .set("mPreserveWindow", has_window);
        Ok(Missed { items: vec![item.object], makes_again: true })
    }

    /// Holds the device as the top activity wants it.
    pub(super) fn follow_orientation(&self, env: &Env) -> Result<(), Thrown> {
        let wanted = self.top().and_then(|id| self.with(id, |r| (!r.translucent).then_some(r.orientation)));
        match wanted.flatten().filter(|w| *w != self.session.device.state().requested) {
            Some(wanted) => self.change_device(env, |state| state.requested = wanted),
            None => Ok(()),
        }
    }
}
