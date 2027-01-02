//! Codecs and sound.

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_vm::{Env, Thrown, Vm};
use serde_json::json;

use super::Part;

use crate::natives::media::{codec_list, outlets};
use crate::services::audio;
use crate::session::{Session, session};

pub(super) const CODECS: Part = Part {
    works: &["codecs"],
    fill: |vm, _, phone| phone.codecs = Some(codec_list::seen(vm)),
    only_shown: |_, phone| codec_list::not_supported(phone),
    ..Part::new("codecs")
};
pub(super) const AUDIO: Part = Part {
    works: &["audio"],
    fill,
    heard: outlets::tell_change,
    announce: audio::announce,
    ..Part::new("audio")
};

fn fill(vm: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let device = &session.device;
    let own = &mut phone.audio;
    own.sample_rate = Some(outlets::rate(device) as u32);
    own.frames_per_buffer = Some(outlets::frames(device) as u32);
    for has in [&mut own.has_low_latency, &mut own.has_pro, &mut own.is_headset_plugged] {
        has.get_or_insert(false);
    }
    own.volumes = audio::seen(vm);
}

/// What the names of the features of sound begin with.
pub(super) const FEATURE: &str = "android.hardware.audio.";

/// What `PackageManager` says of the sound of a phone.
pub(crate) fn features(phone: &Phone) -> impl Iterator<Item = &'static str> {
    let has = |flag: Option<bool>, name: &'static str| flag.unwrap_or_default().then_some(name);
    let low_latency = has(phone.audio.has_low_latency, "android.hardware.audio.low_latency");
    let pro = has(phone.audio.has_pro, "android.hardware.audio.pro");
    low_latency.into_iter().chain(pro)
}

/// The app has set a volume. A phone has it as its own from then on, also in its settings.
pub(crate) fn keep_volume(env: &Env, field: &str, volume: i32) -> Result<(), Thrown> {
    let session = session(env);
    if *session.device.phone() == Phone::default() {
        return Ok(());
    }
    let change = session.device.change_phone(&json!({ "audio": { "volumes": { field: volume } } }));
    match change {
        Ok(change) => super::settings::follow(env, &change),
        Err(e) => {
            session.log_error("AudioService", &format!("the phone does not keep a volume: {}", e.message));
            Ok(())
        }
    }
}
