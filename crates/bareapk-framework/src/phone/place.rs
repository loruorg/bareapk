//! Where the phone is.

use bareapk_control::phone::{Change, Place, Provider};
use bareapk_vm::{Env, Thrown};
use serde_json::{Value, json};

use super::Part;
use crate::device::Device;
use crate::services::activity::broadcasts::{self, broadcasts};
use crate::services::location::{self, Position};
use crate::services::satellites;

pub(super) const PLACE: Part = Part {
    works: &[
        "place.latitude",
        "place.longitude",
        "place.altitude",
        "place.accuracy",
        "place.vertical_accuracy",
        "place.speed",
        "place.bearing",
        "place.providers",
        "place.is_on",
        "place.satellites",
    ],
    fill: |_, session, phone| phone.place = seen(&session.device),
    heard: |env, change| {
        if change.has("place.is_on") || change.has("place.providers") {
            location::switched(env)?;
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
    let given = device.phone().place.clone();
    let mut out = Place {
        providers: Some(given.providers.clone().unwrap_or_else(|| ALL.into())),
        is_on: Some(given.is_on.unwrap_or(true)),
        satellites: Some(given.satellites.unwrap_or(satellites::USUAL)),
        ..given
    };
    if let Some(at) = position_of(&out) {
        out.altitude = Some(at.altitude);
        out.accuracy = out.accuracy.or(Some(ACCURACY));
        out.vertical_accuracy = Some(at.vertical_accuracy.into());
        out.speed = Some(at.speed.into());
    }
    out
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
    let phone = device.phone();
    if phone.place.is_on == Some(false) { None } else { position_of(&phone.place) }
}

pub(crate) fn is_on(device: &Device) -> bool {
    device.phone().place.is_on.unwrap_or(true)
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
    } })
}

/// Tells all apps that a person has switched the location on or off.
fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    if !change.has("place.is_on") || !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    let is_on = change.phone.place.is_on.unwrap_or(true);
    let flag = |intent, name: &str| {
        let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
        env.call::<bareapk_vm::Ref>(intent, "putExtra", types, (env.new_string(name)?, is_on)).map(drop)
    };
    let all = broadcasts(env);
    all.send_system(env, "android.location.MODE_CHANGED", |intent| {
        flag(intent, "android.location.extra.LOCATION_ENABLED")
    })?;
    for name in ["gps", "network"] {
        if !has_provider(&crate::session::session(env).device, name) {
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
