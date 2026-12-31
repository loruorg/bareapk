//! Changes of the device while activities live: rotation, size, language and theme.
//!
//! An activity that says in its manifest that it takes a change by itself is told about it. All others are made again, but
//! not for another size at which the app has the same resources.
//! Activities that nobody sees get their turn when they come back.

use std::sync::Arc;

use bareapk_control::Event;
use bareapk_vm::{Env, Global, Ref, Thrown};

use super::{Item, Record, Stack, State};
use crate::device::State as DeviceState;
use crate::services::{display, window};

/// `Configuration.diff` counts from this version of the resources. Such changes never make an activity again.
const ASSETS_CHANGED: i32 = i32::MIN;

/// `ActivityInfo.CONFIG_*`.
const SCREEN_LAYOUT: i32 = 0x100;
const SCREEN_SIZE: i32 = 0x400;
const SMALLEST_SCREEN_SIZE: i32 = 0x800;
const DENSITY: i32 = 0x1000;

/// What an activity has to hear about changes of the device.
#[derive(Default)]
pub(super) struct Missed {
    pub items: Vec<Ref>,
    /// The activity is destroyed and made again.
    pub makes_again: bool,
}

impl Stack {
    /// The activity says at which sizes the app has other resources. `sizes` is a `SizeConfigurationBuckets`.
    pub fn set_sizes(&self, env: &Env, token: Ref, sizes: Ref) {
        let sizes = (!sizes.is_null()).then(|| Arc::new(env.global(sizes)));
        if let Some(id) = self.find(env, token) {
            self.with(id, |r| r.sizes = sizes);
        }
    }

    /// Notes a change from one `Configuration` to another for all activities that were made.
    fn note(&self, env: &Env, changes: i32, before: Ref, after: Ref) -> Result<(), Thrown> {
        const CLASS: &str = "android/window/SizeConfigurationBuckets";
        const CONFIG: &str = "Landroid/content/res/Configuration;";
        let made: Vec<(u64, Option<Arc<Global>>)> = {
            let records = self.records.lock();
            let made = records.list.iter().filter(|r| r.state != State::Waiting);
            made.map(|r| (r.id, r.sizes.clone())).collect()
        };
        for (id, sizes) in made {
            let sizes = sizes.as_ref().map_or(Ref::NULL, |s| s.get(env));
            let text = format!("(I{CONFIG}{CONFIG}L{CLASS};)I");
            let large: i32 = env.call_static(CLASS, "filterDiff", &text, (changes, before, after, sizes))?;
            self.with(id, |r| {
                r.changes |= changes;
                r.large_changes |= large;
            });
        }
        Ok(())
    }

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
        self.note(env, changes, before, after)?;
        let (shown, hidden) = {
            let records = self.records.lock();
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

    /// Gives the app a screen for a window of this size and density. An app keeps its density when an activity would be made
    /// again for another one. Then its screen has fewer or more pixels than the window, and everything in it the right size.
    pub fn fit_window(&self, env: &Env, width: u32, height: u32, density: u32) -> Result<(), Thrown> {
        let present = self.session.device.state().display.density;
        let density_stays = density != present && !self.all_take(env, DENSITY)?;
        let screen = if density_stays {
            (rescaled(width, density, present), rescaled(height, density, present), present)
        } else {
            (width, height, density)
        };
        self.change_device(env, move |state| {
            (state.display.width, state.display.height, state.display.density) = screen;
        })
    }

    /// Whether every activity that lives takes a change by itself, also those that nobody sees now.
    fn all_take(&self, env: &Env, change: i32) -> Result<bool, Thrown> {
        let infos: Vec<_> = {
            let records = self.records.lock();
            let made = records.list.iter().filter(|r| r.state != State::Waiting && !r.finishing);
            made.map(|r| r.info.clone()).collect()
        };
        for info in infos {
            if taken_by(env, info.get(env))? & change == 0 {
                return Ok(false);
            }
        }
        Ok(true)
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
        let taken = |r: &mut Record| {
            (std::mem::take(&mut r.changes), std::mem::take(&mut r.large_changes), r.info.clone())
        };
        let Some((_, changes, info)) = self.with(id, taken).filter(|(all, ..)| *all != 0) else {
            return Ok(Missed::default());
        };
        let takes = taken_by(env, info.get(env))?;
        let overrides = self.session.device.overrides(env)?;
        if changes & !takes == 0 {
            let item = Item::new(env, "ActivityConfigurationChangeItem")?.set("mConfiguration", overrides);
            return Ok(Missed { items: vec![item.object], makes_again: false });
        }
        let token = self.with(id, |r| r.token.clone());
        if let Some((windows, token)) = window::windows_of(env.vm()).zip(token) {
            windows.hold(env, token.get(env));
        }
        let config = self.session.device.configuration(env)?;
        let text = "(Landroid/content/res/Configuration;Landroid/content/res/Configuration;)V";
        let merged = env.new_object("android/util/MergedConfiguration", text, (config, overrides))?;
        let results = self.results(env, id)?;
        let item = Item::new(env, "ActivityRelaunchItem")?
            .set("mConfigChanges", changes)
            .set("mConfig", merged)
            .set("mPendingResults", results.unwrap_or_default());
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

/// The changes that an activity takes by itself, as its `ActivityInfo` says.
///
/// The screen of a phone gets another size only when somebody turns it, and then its layout and its shorter side stay. A
/// window changes all three together. So an activity that takes another size takes these too: many games name only the size.
fn taken_by(env: &Env, info: Ref) -> Result<i32, Thrown> {
    let takes: i32 = env.call(info, "getRealConfigChanged", "()I", ())?;
    Ok(if takes & SCREEN_SIZE == 0 { takes } else { takes | SCREEN_LAYOUT | SMALLEST_SCREEN_SIZE })
}

/// Pixels of one density in another one.
fn rescaled(pixels: u32, from: u32, to: u32) -> u32 {
    let (pixels, from, to) = (u64::from(pixels), u64::from(from.max(1)), u64::from(to));
    ((pixels * to + from / 2) / from).clamp(1, i32::MAX as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::rescaled;

    #[test]
    fn a_length_keeps_its_size() {
        assert_eq!((rescaled(822, 320, 160), rescaled(411, 160, 320)), (411, 822));
        assert_eq!((rescaled(1001, 320, 480), rescaled(3, 960, 72)), (1502, 1));
        assert_eq!(rescaled(u32::MAX, 1, u32::MAX), i32::MAX as u32);
    }
}
