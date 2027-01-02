//! The phone that the app sees, which the option `device` describes: what of it reaches the app, and how a change gets there.
//!
//! The values are in `session.device`, once for all processes. Whoever needs one asks [`Device::phone`] in the moment of a question and
//! keeps no copy. Each part has a file of its own here. What it does not know stays as it is without `device`.
//!
//! [`Device::phone`]: crate::device::Device::phone

pub(crate) mod battery;
pub(crate) mod bluetooth;
mod build;
mod clock;
pub(crate) mod features;
mod files;
#[cfg(any(feature = "gl", feature = "gl-remote"))]
pub(crate) mod graphics;
#[cfg(not(any(feature = "gl", feature = "gl-remote")))]
#[path = "../without/graphics.rs"]
pub(crate) mod graphics;
mod hardware;
mod identity;
pub(crate) mod media;
pub(crate) mod network;
pub(crate) mod packages;
pub(crate) mod place;
mod records;
mod region;
pub(crate) mod route;
mod screen;
mod senses;
mod settings;
mod settle;
mod sim;
mod web;

use std::sync::Arc;

use bareapk_control::phone::Change;
use bareapk_control::{Failure, Phone};
use bareapk_vm::{Env, Thrown, Vm};
use parking_lot::RwLock;
use serde_json::Value;

pub(crate) use build::{name_kernel, properties};
pub(crate) use clock::{Start, of_kernel_clock};
pub(crate) use files::give_files;
pub(crate) use hardware::{heap, of_kernel};
pub(crate) use identity::home_process;
pub(crate) use settings::{Row, rows};
pub(crate) use settle::settle;
#[cfg(feature = "pages")]
pub(crate) use web::card;

use crate::session::Session;

/// The one place of the values. Asking is cheap: it gives a pointer.
#[derive(Debug)]
pub(crate) struct Store(RwLock<Arc<Phone>>);

impl Store {
    pub fn new(phone: Option<&Phone>) -> Self {
        Self(RwLock::new(Arc::new(phone.cloned().unwrap_or_default())))
    }

    pub fn now(&self) -> Arc<Phone> {
        self.0.read().clone()
    }

    /// An error says what is wrong, and then the phone is as before.
    pub fn change(&self, json: &Value) -> Result<Change, Failure> {
        let mut phone = self.0.write();
        let change = phone.change(json)?;
        check(&change.phone)?;
        *phone = Arc::new(change.phone.clone());
        Ok(change)
    }
}

/// What only this computer can say of a phone that is right by itself.
fn check(phone: &Phone) -> Result<(), Failure> {
    hardware::check_features(phone)?;
    features::check(phone)?;
    packages::check(phone)?;
    clock::check(phone)?;
    files::check(phone)
}

/// Checks the phone of a start.
pub(crate) fn check_start(phone: &Phone) -> Result<(), Failure> {
    phone.check()?;
    graphics::check(phone)?;
    clock::check_start(phone)?;
    check(phone)
}

/// A part of the phone, such as `battery`.
struct Part {
    /// The field of [`Phone`].
    name: &'static str,
    /// Its fields that reach the app, with their whole path. The name of the part stands for all of them.
    works: &'static [&'static str],
    /// Puts in what the app sees now, where the phone has nothing.
    fill: fn(&Arc<Vm>, &Session, &mut Phone),
    /// Values that the app sees and that do nothing, each with its whole path, beside the fields that are not in `works`.
    only_shown: fn(&Arc<Vm>, &Phone) -> Vec<String>,
    /// Tells the listeners and callbacks of this runtime after a change in the part. Each process hears it, on its main thread.
    heard: fn(&Env, &Change) -> Result<(), Thrown>,
    /// Sends the broadcasts after a change in the part, and a new configuration. This comes after `heard`, once for all processes.
    announce: fn(&Env, &Change) -> Result<(), Thrown>,
}

impl Part {
    /// A part that does nothing yet.
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            works: &[],
            fill: |_, _, _| (),
            only_shown: |_, _| Vec::new(),
            heard: |_, _| Ok(()),
            announce: |_, _| Ok(()),
        }
    }
}

const PARTS: [Part; 26] = [
    identity::IDENTITY,
    build::BUILD,
    hardware::PROCESSOR,
    hardware::MEMORY,
    graphics::GRAPHICS,
    screen::SCREEN,
    battery::BATTERY,
    place::PLACE,
    network::NETWORK,
    sim::SIM,
    senses::SENSORS,
    senses::CAMERAS,
    media::CODECS,
    media::AUDIO,
    bluetooth::BLUETOOTH,
    features::FEATURES,
    packages::APPS,
    settings::SETTINGS,
    region::REGION,
    clock::CLOCK,
    web::WEB,
    files::FILES,
    records::CONTACTS,
    records::MESSAGES,
    records::CALLS,
    records::CALENDAR,
];

/// Tells the listeners of this runtime that the phone has changed.
pub(crate) fn heard(env: &Env, change: &Change) -> Result<(), Thrown> {
    of_change(change).try_for_each(|part| (part.heard)(env, change))?;
    crate::web::phone_changed(env.vm());
    Ok(())
}

/// Tells all apps that the phone has changed. Only the first process does this, after [`heard`].
pub(crate) fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    // Each part can have a setting, and an app that hears of a change reads it there.
    settings::follow(env, change)?;
    of_change(change).try_for_each(|part| (part.announce)(env, change))?;
    // The configuration is a new one only now.
    crate::web::phone_changed(env.vm());
    Ok(())
}

fn of_change(change: &Change) -> impl Iterator<Item = &'static Part> {
    PARTS.iter().filter(|part| change.has(part.name))
}

/// The phone with all values that the app sees now.
pub(crate) fn seen(vm: &Arc<Vm>, session: &Session) -> Phone {
    let mut phone = (*session.device.phone()).clone();
    PARTS.iter().for_each(|part| (part.fill)(vm, session, &mut phone));
    phone
}

/// What somebody has given and what does nothing, each with its path. A part of which nothing works stands there alone.
pub(crate) fn not_supported(vm: &Arc<Vm>, phone: &Phone) -> Result<Vec<String>, Failure> {
    let fields = phone.fields()?;
    let mut all = Vec::new();
    for part in &PARTS {
        let own = || fields.iter().filter(|field| is_in(field, part.name));
        if part.works.is_empty() {
            all.extend(own().next().map(|_| part.name.to_owned()));
            continue;
        }
        all.extend(own().filter(|field| !part.works.iter().any(|works| is_in(field, works))).cloned());
        all.extend((part.only_shown)(vm, phone));
    }
    Ok(all.into_iter().map(|path| format!("device.{path}")).collect())
}

/// If a path is this one or inside of it.
fn is_in(path: &str, of: &str) -> bool {
    path.strip_prefix(of).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fields that `works` names are fields of the phone.
    #[test]
    fn each_part_is_there_once() {
        let schema = Phone::schema();
        let names: Vec<&str> = PARTS.iter().map(|part| part.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        let known: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(sorted, known);
        for path in PARTS.iter().flat_map(|part| part.works) {
            let field = path.split('.').fold(schema, |schema, name| &schema["properties"][name]);
            assert!(field.is_object(), "{path}");
        }
    }
}
