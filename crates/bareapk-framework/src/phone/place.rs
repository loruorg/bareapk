//! Where the phone is.

use std::time::Instant;

use bareapk_control::Phone;
use bareapk_control::phone::{Change, Place, Provider};
use bareapk_vm::{Env, Thrown};
use serde_json::{Value, json};

use super::{Part, route};
use crate::device::Device;
use crate::services::activity::broadcasts::{self, broadcasts};
use crate::services::location::{self, Position};
use crate::services::satellites;
use crate::session::session;

pub(super) const PLACE: Part = Part {
    works: &["place"],
    fill: |_, session, phone| phone.place = seen(&session.device),
    heard: |env, change| {
        let (before, now) = (&change.before, &change.phone);
        if is_on_in(before) != is_on_in(now) || before.place.providers != now.place.providers {
            location::switched(env)?;
        }
        if change.has("place.route") {
            session(env).device.departure.again();
        }
        location::changed(env)
    },
    announce: |env, change| announce(env, change),
    ..Part::new("place")
};

/// Meters, for somebody who says only where the phone is.
const ACCURACY: f64 = 5.0;
const ALL: [Provider; 3] = [Provider::Gps, Provider::Network, Provider::Fused];

/// The place with each value that an app can see. Before somebody has said where the phone is, it does not know it.
fn seen(device: &Device) -> Place {
    let given = now(device);
    let mut out = Place {
        providers: Some(given.providers.clone().unwrap_or_else(|| ALL.into())),
        is_on: Some(given.is_on.unwrap_or(true)),
        satellites: Some(given.satellites.unwrap_or(satellites::USUAL)),
        ..given
    };
    if let Some(at) = position_of(&out) {
        out.altitude = Some(at.altitude);
        out.accuracy = out.accuracy.or(Some(ACCURACY));
        out.vertical_accuracy = out.vertical_accuracy.or(Some(at.vertical_accuracy.into()));
        out.speed = out.speed.or(Some(at.speed.into()));
    }
    out
}

/// What somebody has said of the place, with the way that the phone has gone.
fn now(device: &Device) -> Place {
    let mut place = device.phone().place.clone();
    if place.route.is_some() {
        route::follow(&mut place, device.departure.at().elapsed().as_secs_f64());
    }
    place
}

/// When the phone has set out, if it is on its way.
pub(crate) fn departure(device: &Device) -> Option<Instant> {
    device.phone().place.route.as_ref().map(|_| device.departure.at())
}

fn position_of(place: &Place) -> Option<Position> {
    let accuracy = place.accuracy.unwrap_or(ACCURACY) as f32;
    Some(Position {
        latitude: place.latitude?,
        longitude: place.longitude?,
        altitude: place.altitude.unwrap_or_default(),
        accuracy,
        // A height is less exact than a place.
        vertical_accuracy: place.vertical_accuracy.map_or(accuracy * 1.5, |v| v as f32),
        speed: place.speed.unwrap_or_default() as f32,
        bearing: place.bearing.map(|v| v as f32),
    })
}

/// Where the phone is, when it knows that and may say it.
pub(crate) fn position(device: &Device) -> Option<Position> {
    if is_on(device) { position_of(&now(device)) } else { None }
}

fn is_on_in(phone: &Phone) -> bool {
    phone.place.is_on.unwrap_or(true)
}

pub(crate) fn is_on(device: &Device) -> bool {
    is_on_in(&device.phone())
}

/// If the phone has this way to find its place. `name` is the one of Android.
pub(crate) fn has_provider(device: &Device, name: &str) -> bool {
    let kind = match name {
        "passive" => return true,
        "gps" => Provider::Gps,
        "network" => Provider::Network,
        "fused" => Provider::Fused,
        _ => return false,
    };
    device.phone().place.providers.as_ref().is_none_or(|all| all.contains(&kind))
}

pub(crate) fn satellites(device: &Device) -> usize {
    device.phone().place.satellites.unwrap_or(satellites::USUAL).into()
}

/// The change that the older action `set_location` and apps for tests ask for.
pub(crate) fn simple(at: &Position) -> Value {
    json!({ "place": {
        "latitude": at.latitude,
        "longitude": at.longitude,
        "altitude": at.altitude,
        "accuracy": at.accuracy,
        "vertical_accuracy": null,
        "speed": null,
        "bearing": null,
        "route": null,
    } })
}

/// Tells all apps that a person has switched the location on or off.
fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    let is_on = is_on_in(&change.phone);
    if is_on == is_on_in(&change.before) || !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    let flag = |intent, name: &str| {
        let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
        env.call::<bareapk_vm::Ref>(intent, "putExtra", types, (env.new_string(name)?, is_on)).map(drop)
    };
    let all = broadcasts(env);
    all.send_system(env, "android.location.MODE_CHANGED", |intent| {
        flag(intent, "android.location.extra.LOCATION_ENABLED")
    })?;
    for name in ["gps", "network"] {
        if !has_provider(&session(env).device, name) {
            continue;
        }
        all.send_system(env, "android.location.PROVIDERS_CHANGED", |intent| {
            let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
            let key = env.new_string("android.location.extra.PROVIDER_NAME")?;
            env.call::<bareapk_vm::Ref>(intent, "putExtra", types, (key, env.new_string(name)?))?;
            flag(intent, "android.location.extra.PROVIDER_ENABLED")
        })?;
    }
    Ok(())
}
