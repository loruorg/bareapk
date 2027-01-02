//! `android.media.AudioSystem`: what the device has for sound, and who may use it.

use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::outlets::{self, Outlet};
use super::{
    ERROR, INVALID_OPERATION, OUTPUT_LATENCY_MS, SUCCESS, microphone, new_number, stream_for, stream_of,
};
use crate::java;
use crate::raw::nothing;
use crate::session::session;

pub(crate) const LOWEST_RATE: i32 = 4000;
pub(crate) const HIGHEST_RATE: i32 = 192_000;
const CLASS: &str = "android/media/AudioSystem";

/// The volume of everything, as the bits of a float.
struct Master(AtomicU32);

impl Default for Master {
    fn default() -> Self {
        Master(AtomicU32::new(1.0f32.to_bits()))
    }
}

fn port(env: &Env, outlet: &Outlet, rate: i32) -> Result<Ref, Thrown> {
    let handle = env.new_object("android/media/AudioHandle", "(I)V", (outlet.id,))?;
    let rates = env.new_array_from::<i32>(&[rate])?;
    let masks = env.new_array_from::<i32>(outlet.masks)?;
    let none = env.new_array_from::<i32>(&[])?;
    // `ENCODING_PCM_16BIT` and `ENCODING_PCM_FLOAT`.
    let formats = env.new_array_from::<i32>(&[2, 4])?;
    let gains = env.new_object_array(env.find_class("android/media/AudioGain")?, 0)?;
    let (name, address) = (env.new_string(outlet.name)?, env.new_string(outlet.address)?);
    let text = "(Landroid/media/AudioHandle;Ljava/lang/String;[I[I[I[I[Landroid/media/AudioGain;\
                ILjava/lang/String;[I[I)V";
    let port = env.new_object(
        "android/media/AudioDevicePort",
        text,
        (handle, name, rates, masks, none, formats, gains, outlet.kind, address, none, none),
    )?;
    let config = env.new_object(
        "android/media/AudioDevicePortConfig",
        "(Landroid/media/AudioDevicePort;IIILandroid/media/AudioGainConfig;)V",
        (port, rate, env.elements::<i32>(masks)?.get(0), 2, Ref::NULL),
    )?;
    env.set_field(port, "mActiveConfig", config)?;
    Ok(port)
}

fn list_ports(env: &Env, ports: Ref, generation: Ref) -> Result<i32, Thrown> {
    if ports.is_null() || generation.is_null() {
        return Ok(super::BAD_VALUE);
    }
    let (session, number) = (session(env), outlets::generation(env.vm()));
    let rate = outlets::rate(&session.device);
    for outlet in outlets::outlets(&session.device) {
        env.call::<bool>(ports, "add", "(Ljava/lang/Object;)Z", (port(env, &outlet, rate)?,))?;
    }
    env.elements::<i32>(generation)?.set(0, number);
    Ok(SUCCESS)
}

/// `AudioDeviceAttributes` of an outlet.
pub(crate) fn attributes(env: &Env, outlet: &Outlet) -> Result<Ref, Thrown> {
    let text = "(ILjava/lang/String;)V";
    let address = env.new_string(outlet.address)?;
    env.new_object("android/media/AudioDeviceAttributes", text, (outlet.kind, address))
}

/// The outlet for a sound with these `AudioAttributes`.
pub(crate) fn output_for(env: &Env, attributes: Ref) -> Result<Outlet, Thrown> {
    Ok(outlets::output(&session(env), stream_of(env, attributes)?))
}

/// Writes the loudspeaker into an array that the caller has made.
fn devices(env: &Env, wish: Ref, out: Ref, _volume: bool) -> Result<i32, Thrown> {
    if out.is_null() || env.array_len(out) == 0 {
        return Ok(ERROR);
    }
    let device = attributes(env, &output_for(env, wish)?)?;
    env.elements::<Ref>(out)?.set(0, device);
    Ok(1)
}

/// Adds a `MicrophoneInfo` for each microphone of the phone itself. Nobody knows their places.
fn microphones(env: &Env, list: Ref) -> Result<i32, Thrown> {
    const CLASS: &str = "android/media/MicrophoneInfo";
    const PLACE: &str = "Landroid/media/MicrophoneInfo$Coordinate3F;";
    /// `LOCATION_MAINBODY` and `DIRECTIONALITY_OMNI`.
    const MAIN_BODY: i32 = 1;
    const OMNI: i32 = 1;
    let session = session(env);
    if list.is_null() || !session.device.phone().is_named() {
        return Ok(SUCCESS);
    }
    let own = outlets::outlets(&session.device);
    for (at, outlet) in (0..).zip(own.iter().filter(|outlet| outlet.is_input() && !outlet.address.is_empty()))
    {
        let (name, address) = (env.new_string(outlet.address)?, env.new_string(outlet.address)?);
        let place: Ref = env.static_field(CLASS, "POSITION_UNKNOWN")?;
        let way: Ref = env.static_field(CLASS, "ORIENTATION_UNKNOWN")?;
        let empty = || env.new_object("java/util/ArrayList", "()V", ());
        let types = format!(
            "(Ljava/lang/String;ILjava/lang/String;III{PLACE}{PLACE}Ljava/util/List;Ljava/util/List;FFFI)V"
        );
        // What Android has for "unknown".
        const NONE: f32 = -f32::MAX;
        let (answers, channels) = (empty()?, empty()?);
        let values = (
            name,
            outlet.kind,
            address,
            MAIN_BODY,
            0,
            at,
            place,
            way,
            answers,
            channels,
            NONE,
            NONE,
            NONE,
            OMNI,
        );
        let one = env.new_object(CLASS, &types, values)?;
        env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (one,))?;
    }
    Ok(SUCCESS)
}

/// How much softer a volume step is than the loudest one, in decibels.
fn decibels(_: &Env, _stream: i32, index: i32, _device: i32) -> f32 {
    if index <= 0 { -758.0 } else { ((index as f32 / 15.0).min(1.0) - 1.0) * 50.0 }
}

pub(super) fn register(reg: &mut Registry) {
    fn number(env: &Env) -> i32 {
        new_number(env.vm())
    }
    reg.class(CLASS)
        .method("native_getMaxChannelCount", "()I", |_: &Env| 30)
        .method("native_getMaxSampleRate", "()I", |_: &Env| HIGHEST_RATE)
        .method("native_getMinSampleRate", "()I", |_: &Env| LOWEST_RATE)
        .method("getPrimaryOutputSamplingRate", "()I", |env: &Env| outlets::rate_of(env.vm()))
        .method("getPrimaryOutputFrameCount", "()I", |env: &Env| outlets::frames(&session(env).device))
        .method("getOutputLatency", "(I)I", |_: &Env, _: i32| OUTPUT_LATENCY_MS)
        .method("newAudioSessionId", "()I", number)
        .method("newAudioPlayerId", "()I", number)
        .method("newAudioRecorderId", "()I", number)
        .method("isMicrophoneMuted", "()Z", |env: &Env| microphone::is_muted(env.vm()))
        .method("muteMicrophone", "(Z)I", |env: &Env, on: bool| {
            microphone::set_muted(env.vm(), on);
            SUCCESS
        })
        .method("listAudioPorts", "(Ljava/util/ArrayList;[I)I", list_ports)
        .method("listAudioPatches", "(Ljava/util/ArrayList;[I)I", |env: &Env, _: Ref, generation: Ref| {
            env.elements::<i32>(generation)?.set(0, outlets::generation(env.vm()));
            Ok::<_, Thrown>(SUCCESS)
        })
        .method(
            "getDevicesForAttributes",
            "(Landroid/media/AudioAttributes;[Landroid/media/AudioDeviceAttributes;Z)I",
            devices,
        )
        .method("getDeviceConnectionState", "(ILjava/lang/String;)I", |env: &Env, kind: i32, _: Ref| {
            i32::from(outlets::outlets(&session(env).device).iter().any(|outlet| outlet.kind == kind))
        })
        .method("getMicrophones", "(Ljava/util/ArrayList;)I", microphones)
        .method("isStreamActive", "(II)Z", |env: &Env, stream: i32, _past: i32| {
            super::mixer(env.vm()).is_group_active(stream as usize)
        })
        .method("getStreamVolumeDB", "(III)F", decibels)
        .method("getMasterVolume", "()F", |env: &Env| {
            f32::from_bits(env.vm().extension::<Master>().0.load(Ordering::Relaxed))
        })
        .method("setMasterVolume", "(F)I", |env: &Env, volume: f32| {
            env.vm().extension::<Master>().0.store(volume.to_bits(), Ordering::Relaxed);
            SUCCESS
        })
        .method("getParameters", "(Ljava/lang/String;)Ljava/lang/String;", |env: &Env, _: Ref| {
            java::text(env, Some(""))
        })
        .method(
            "getMaxVolumeIndexForAttributes",
            "(Landroid/media/AudioAttributes;)I",
            |env: &Env, a: Ref| {
                let usage = env.field::<i32>(a, "mUsage")?;
                Ok::<i32, Thrown>(crate::services::audio::highest(env, stream_for(usage)))
            },
        )
        // The device has no way for sound that an app can lay itself, no effects of a phone maker and no calls.
        .method("getForceUse", "(I)I", |_: &Env, _: i32| 0)
        .method("setForceUse", "(II)I", |_: &Env, _: i32, _: i32| SUCCESS)
        .method("getAudioHwSyncForSession", "(I)I", |_: &Env, _: i32| 0)
        .method("setPhoneState", "(II)I", |_: &Env, _: i32, _: i32| SUCCESS)
        .method("setParameters", "(Ljava/lang/String;)I", |_: &Env, _: Ref| SUCCESS)
        .method("createAudioPatch", CREATE_PATCH, |_: &Env, _: Ref, _: Ref, _: Ref| INVALID_OPERATION)
        .method("releaseAudioPatch", "(Landroid/media/AudioPatch;)I", |_: &Env, _: Ref| INVALID_OPERATION)
        .method("setAudioPortConfig", "(Landroid/media/AudioPortConfig;)I", |_: &Env, _: Ref| {
            INVALID_OPERATION
        })
        .method("startAudioSource", START_SOURCE, |_: &Env, _: Ref, _: Ref| 0)
        .method("stopAudioSource", "(I)I", |_: &Env, _: i32| INVALID_OPERATION);
    // Nothing of this exists on the device: `false`, an empty list or "no error".
    nothing(
        reg,
        CLASS,
        &[
            ("checkAudioFlinger", "()I"),
            ("systemReady", "()I"),
            (
                "canBeSpatialized",
                "(Landroid/media/AudioAttributes;Landroid/media/AudioFormat;[Landroid/media/AudioDeviceAttributes;)Z",
            ),
            ("getDirectPlaybackSupport", "(Landroid/media/AudioFormat;Landroid/media/AudioAttributes;)I"),
            ("getDirectProfilesForAttributes", "(Landroid/media/AudioAttributes;Ljava/util/ArrayList;)I"),
            ("getHwOffloadFormatsSupportedForBluetoothMedia", "(ILjava/util/ArrayList;)I"),
            ("getMasterBalance", "()F"),
            ("getMasterMono", "()Z"),
            ("getMasterMute", "()Z"),
            ("getPreferredMixerAttributes", "(Landroid/media/AudioAttributes;ILjava/util/List;)I"),
            ("getReportedSurroundFormats", "(Ljava/util/ArrayList;)I"),
            ("getSupportedMixerAttributes", "(ILjava/util/List;)I"),
            ("getSurroundFormats", "(Ljava/util/Map;)I"),
            ("isBluetoothVariableLatencyEnabled", "()Z"),
            ("isCallScreeningModeSupported", "()Z"),
            ("isHapticPlaybackSupported", "()Z"),
            ("isSourceActive", "(I)Z"),
            ("isStreamActiveRemotely", "(II)Z"),
            ("isUltrasoundSupported", "()Z"),
            ("native_get_offload_support", "(IIIII)I"),
            ("native_register_dynamic_policy_callback", "()V"),
            ("native_register_recording_callback", "()V"),
            ("native_register_routing_callback", "()V"),
            ("native_register_vol_range_init_req_callback", "()V"),
            ("setAllowedCapturePolicy", "(II)I"),
            ("supportsBluetoothVariableLatency", "()Z"),
        ],
    );
    reg.class("android/media/AudioPortEventHandler").method(
        "native_setup",
        "(Ljava/lang/Object;)V",
        |env: &Env, _: Ref, handler: Ref| outlets::watch_list(env, handler),
    );
    // The reference to it is a weak one.
    nothing(reg, "android/media/AudioPortEventHandler", &[("native_finalize", "()V")]);
}

const CREATE_PATCH: &str = "([Landroid/media/AudioPatch;[Landroid/media/AudioPortConfig;\
                            [Landroid/media/AudioPortConfig;)I";
const START_SOURCE: &str = "(Landroid/media/AudioPortConfig;Landroid/media/AudioAttributes;)I";
