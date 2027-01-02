//! `IAudioService`: volumes, modes and who may play. The sound itself does not come here.

mod players;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use bareapk_control::LogLevel;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use super::activity::broadcasts::{self, broadcasts, put_int};
use super::disturb::disturb;
use super::given::{Audience, Given};
use crate::natives::media::{self, microphone};
use crate::natives::os::remote;
use crate::session::{Session, app_user};
use players::Players;

/// Highest volumes of the streams `AudioManager.STREAM_*`, in their order. They start there, because the computer has a volume
/// of its own.
const HIGHEST: [i32; 12] = [5, 7, 7, 15, 7, 7, 15, 7, 15, 15, 15, 15];
const MUSIC: usize = 3;
/// The voice of a call cannot be turned off.
const LOWEST_CALL: i32 = 1;

/// What the holder of the focus loses when another player asks for `gain`: for good, for a while, or only some volume.
fn loss(gain: i32) -> i32 {
    match gain {
        2 | 4 => -2,
        3 => -3,
        _ => -1,
    }
}

/// `AudioManager.RINGER_MODE_NORMAL`.
const RINGER_NORMAL: i32 = 2;
/// `AudioManager.RINGER_MODE_SILENT`.
const RINGER_SILENT: i32 = 0;
/// `AudioManager.SCO_AUDIO_STATE_*`: the sound of a headset for calls.
const HEADSET_OFF: i32 = 0;
const HEADSET_FAILED: i32 = -1;
/// `AudioManager.AUDIOFOCUS_*`.
const GRANTED: i32 = 1;
const GAIN: i32 = 1;

/// Those that want the focus. The last one holds it.
#[derive(Default)]
struct Holders(Mutex<Vec<Focus>>);

struct Focus {
    client: String,
    gain: i32,
    /// `IAudioFocusDispatcher`, which can be null.
    listener: Given,
    /// What the holder has lost, as a negative number, or 0.
    lost: i32,
    /// What ends with the process of the holder. Nobody hears of the end of an object that is collected.
    _life: Global,
}

impl Holders {
    /// One wants the focus no more. The one below it gets it back.
    fn leave(&self, env: &Env, client: &str) -> Result<(), Thrown> {
        let next = {
            let mut all = self.0.lock();
            all.retain(|f| f.client != client);
            all.last_mut().filter(|f| f.lost != 0).map(|f| {
                f.lost = 0;
                (f.listener.clone(), f.client.clone())
            })
        };
        next.map_or(Ok(()), |(listener, client)| tell(env, &listener, &client, GAIN))
    }
}

struct Audio {
    session: Arc<Session>,
    volumes: Mutex<[i32; 12]>,
    muted: Mutex<[bool; 12]>,
    ringer: AtomicI32,
    mode: AtomicI32,
    /// `IAudioModeDispatcher`s, which hear of a new mode.
    mode_listeners: Audience,
    /// What the app has chosen. The device has no other loudspeaker.
    speakerphone: AtomicBool,
    players: Arc<Players>,
    /// `AudioAttributes.ALLOW_CAPTURE_BY_*`.
    capture: AtomicI32,
    focus: Arc<Holders>,
}

/// How loud a stream is at a part of its highest volume. The ear hears equal steps in decibels.
fn loudness(part: f32) -> f32 {
    /// Volume in percent and decibels, as phones have it for music.
    const CURVE: [(f32, f32); 5] = [(0.0, -80.0), (1.0, -58.0), (20.0, -40.0), (60.0, -17.0), (100.0, 0.0)];
    if part <= 0.0 {
        return 0.0;
    }
    let part = (part * 100.0).min(100.0);
    let at = CURVE.partition_point(|(p, _)| *p < part).max(1);
    let ((p0, d0), (p1, d1)) = (CURVE[at - 1], CURVE[at]);
    10f32.powf((d0 + (d1 - d0) * (part - p0) / (p1 - p0)) / 20.0)
}

/// The loudest volume of a stream.
pub(crate) fn highest(stream: i32) -> i32 {
    HIGHEST[index(stream)]
}

fn index(stream: i32) -> usize {
    usize::try_from(stream).ok().filter(|s| *s < HIGHEST.len()).unwrap_or(3)
}

fn lowest(stream: i32) -> i32 {
    if stream == 0 { LOWEST_CALL } else { 0 }
}

fn tell(env: &Env, listener: &Given, client: &str, change: i32) -> Result<(), Thrown> {
    if listener.get(env).is_null() {
        return Ok(());
    }
    let client = env.new_string(client)?;
    let types = "(ILjava/lang/String;)V";
    listener.tell(env, |listener| env.call(listener, "dispatchAudioFocusChange", types, (change, client)))
}

impl Audio {
    /// An app without the permission changes nothing. It hears no error, only the log has a line.
    fn may_change(&self, what: &str) -> bool {
        let may = self.session.may("android.permission.MODIFY_AUDIO_SETTINGS");
        if !may {
            let text = format!("Audio Settings Permission Denial: {what}() without MODIFY_AUDIO_SETTINGS");
            self.session.log.write(0, LogLevel::Warn, "AS.AudioService".into(), text);
        }
        may
    }

    fn set_mode(&self, env: &Env, mode: i32) -> Result<(), Thrown> {
        if !self.may_change("setMode") {
            return Ok(());
        }
        if self.mode.swap(mode, Ordering::Relaxed) == mode {
            return Ok(());
        }
        self.mode_listeners
            .tell(env, |listener| env.call(listener, "dispatchAudioModeChanged", "(I)V", (mode,)))
    }

    fn volume(&self, _env: &Env, stream: i32) -> i32 {
        let at = index(stream);
        if self.muted.lock()[at] { 0 } else { self.volumes.lock()[at] }
    }

    fn set_volume(&self, env: &Env, stream: i32, volume: i32) -> Result<(), Thrown> {
        let (at, before) = (index(stream), self.volume(env, stream));
        self.volumes.lock()[at] = volume.clamp(lowest(stream), HIGHEST[at]);
        let was_muted = std::mem::replace(&mut self.muted.lock()[at], false);
        self.apply(env, stream);
        self.tell_volume(env, stream, before)?;
        if was_muted { self.tell_mute(env, stream, false) } else { Ok(()) }
    }

    fn mute(&self, env: &Env, stream: i32, change: impl FnOnce(bool) -> bool) -> Result<(), Thrown> {
        let before = self.volume(env, stream);
        let (was, is) = {
            let mut muted = self.muted.lock();
            let m = &mut muted[index(stream)];
            let was = std::mem::replace(m, change(*m));
            (was, *m)
        };
        if was == is {
            return Ok(());
        }
        self.apply(env, stream);
        self.tell_volume(env, stream, before)?;
        self.tell_mute(env, stream, is)
    }

    /// Tells all receivers that a stream has another volume.
    fn tell_volume(&self, env: &Env, stream: i32, before: i32) -> Result<(), Thrown> {
        let now = self.volume(env, stream);
        if now == before || !broadcasts::exist(env.vm()) {
            return Ok(());
        }
        let stream = index(stream) as i32;
        broadcasts(env).send_system(env, "android.media.VOLUME_CHANGED_ACTION", |intent| {
            for (name, value) in [
                ("EXTRA_VOLUME_STREAM_TYPE", stream),
                ("EXTRA_VOLUME_STREAM_TYPE_ALIAS", stream),
                ("EXTRA_VOLUME_STREAM_VALUE", now),
                ("EXTRA_PREV_VOLUME_STREAM_VALUE", before),
            ] {
                put_int(env, intent, &format!("android.media.{name}"), value)?;
            }
            Ok(())
        })
    }

    fn tell_mute(&self, env: &Env, stream: i32, muted: bool) -> Result<(), Thrown> {
        if !broadcasts::exist(env.vm()) {
            return Ok(());
        }
        broadcasts(env).send_system(env, "android.media.STREAM_MUTE_CHANGED_ACTION", |intent| {
            put_int(env, intent, "android.media.EXTRA_VOLUME_STREAM_TYPE", index(stream) as i32)?;
            let name = env.new_string("android.media.EXTRA_STREAM_VOLUME_MUTED")?;
            let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
            env.call::<Ref>(intent, "putExtra", types, (name, muted)).map(|_| ())
        })
    }

    fn set_ringer(&self, env: &Env, mode: i32) -> Result<(), Thrown> {
        let was_silent = self.ringer.load(Ordering::Relaxed) == RINGER_SILENT;
        disturb(env).check_ringer(env, mode == RINGER_SILENT, was_silent)?;
        if self.ringer.swap(mode, Ordering::Relaxed) == mode || !broadcasts::exist(env.vm()) {
            return Ok(());
        }
        broadcasts(env).send_system(env, "android.media.RINGER_MODE_CHANGED", |intent| {
            put_int(env, intent, "android.media.EXTRA_RINGER_MODE", mode)
        })
    }

    fn mute_microphone(&self, env: &Env, on: bool) -> Result<(), Thrown> {
        if !self.may_change("setMicrophoneMute") {
            return Ok(());
        }
        if !media::set_deaf(&self.session, on) || !broadcasts::exist(env.vm()) {
            return Ok(());
        }
        broadcasts(env).send_system(env, "android.media.action.MICROPHONE_MUTE_CHANGED", |_| Ok(()))
    }

    /// There is no headset, so an app that waits for one hears at once that it failed.
    fn start_headset(&self, env: &Env) -> Result<(), Thrown> {
        if !broadcasts::exist(env.vm()) {
            return Ok(());
        }
        broadcasts(env).send_system(env, "android.media.ACTION_SCO_AUDIO_STATE_UPDATED", |intent| {
            put_int(env, intent, "android.media.extra.SCO_AUDIO_STATE", HEADSET_FAILED)?;
            put_int(env, intent, "android.media.extra.SCO_AUDIO_PREVIOUS_STATE", HEADSET_OFF)
        })
    }

    /// Gives the volume of a stream to the mixer.
    fn apply(&self, env: &Env, stream: i32) {
        let part = self.volume(env, stream) as f32 / highest(stream) as f32;
        media::set_level(&self.session, index(stream), loudness(part));
    }

    /// `AudioManager.ADJUST_*`: 1 louder, -1 softer, -100 off, 100 on, 101 the other of both.
    fn adjust(&self, env: &Env, stream: i32, how: i32) -> Result<(), Thrown> {
        let at = index(stream);
        match how {
            1 | -1 => {
                let now = self.volumes.lock()[at];
                self.set_volume(env, stream, now + how)
            }
            -100 => self.mute(env, stream, |_| true),
            100 => self.mute(env, stream, |_| false),
            101 => self.mute(env, stream, |now| !now),
            _ => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn request(
        &self,
        env: &Env,
        _attributes: Ref,
        gain: i32,
        binder: Ref,
        listener: Ref,
        client: Option<String>,
    ) -> Result<i32, Thrown> {
        let client = client.unwrap_or_default();
        let (listener, life) = (Given::new(env, listener), env.global(binder));
        let new = Focus { client: client.clone(), gain, listener, lost: 0, _life: life };
        if !binder.is_null() {
            // Nobody else gives up the focus of a process that is gone.
            let (focus, client) = (Arc::downgrade(&self.focus), client.clone());
            remote::when_gone(env, binder, move |env| {
                env.ignore(focus.upgrade().map_or(Ok(()), |focus| focus.leave(env, &client)));
            })?;
        }
        let loser = {
            let mut all = self.focus.0.lock();
            all.retain(|f| f.client != client);
            // A gain for good ends the wish of all others. A short one lets them come back.
            let loser = all.last_mut().map(|f| {
                f.lost = loss(gain);
                (f.listener.clone(), f.client.clone())
            });
            if gain == GAIN {
                all.clear();
            }
            all.push(new);
            loser
        };
        if let Some((listener, client)) = loser {
            tell(env, &listener, &client, loss(gain))?;
        }
        Ok(GRANTED)
    }

    fn abandon(&self, env: &Env, _listener: Ref, client: Option<String>) -> Result<i32, Thrown> {
        self.focus.leave(env, &client.unwrap_or_default())?;
        Ok(GRANTED)
    }
}

/// What `dumpsys audio` prints: who holds the focus, how loud each stream is, and the players.
pub(crate) fn describe(env: &Env) -> Result<String, Thrown> {
    const STREAMS: [&str; 12] = [
        "VOICE_CALL",
        "SYSTEM",
        "RING",
        "MUSIC",
        "ALARM",
        "NOTIFICATION",
        "BLUETOOTH_SCO",
        "SYSTEM_ENFORCED",
        "DTMF",
        "TTS",
        "ACCESSIBILITY",
        "ASSISTANT",
    ];
    /// `AudioManager.AUDIOFOCUS_GAIN*` and what one can lose.
    const GAINS: [&str; 5] =
        ["none", "GAIN", "GAIN_TRANSIENT", "GAIN_TRANSIENT_MAY_DUCK", "GAIN_TRANSIENT_EXCLUSIVE"];
    const LOSSES: [&str; 4] = ["none", "LOSS", "LOSS_TRANSIENT", "LOSS_TRANSIENT_CAN_DUCK"];
    let name =
        |names: &[&'static str], at: i32| names.get(at.unsigned_abs() as usize).copied().unwrap_or("unknown");
    let service = super::interface(env, "audio")?;
    let (package, uid) = (crate::session::session(env).app.package().to_owned(), app_user(env));
    let mut out = String::from("Audio Focus stack entries (last is top of stack):\n");
    for f in &*env.vm().extension::<Holders>().0.lock() {
        let (gain, loss) = (name(&GAINS, f.gain), name(&LOSSES, f.lost));
        out += &format!(
            "  pack: {package} -- client: {} -- gain: {gain} -- loss: {loss} -- uid: {uid}\n",
            f.client
        );
    }
    out += "\nStream volumes (device: index)\n";
    for (stream, name) in (0..).zip(STREAMS) {
        let volume: i32 = env.call(service, "getStreamVolume", "(I)I", (stream,))?;
        let muted: bool = env.call(service, "isStreamMute", "(I)Z", (stream,))?;
        let (low, high) = (lowest(stream), HIGHEST[index(stream)]);
        out += &format!(
            "- STREAM_{name}:\n   Muted: {muted}\n   Min: {low}\n   Max: {high}\n   streamVolume:{volume}\n"
        );
    }
    out += "\n  players:\n";
    Ok(out + &env.vm().extension::<Players>().describe(uid))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type A = Audio;
    let audio = Audio {
        session: context.session.clone(),
        volumes: Mutex::new(HIGHEST),
        muted: Mutex::default(),
        ringer: AtomicI32::new(RINGER_NORMAL),
        mode: AtomicI32::new(0),
        mode_listeners: Audience::default(),
        speakerphone: AtomicBool::new(false),
        players: env.vm().extension(),
        // Everybody may, as long as the app does not say something else.
        capture: AtomicI32::new(1),
        focus: env.vm().extension(),
    };
    let ringer = |a: &A, _: &Env| a.ringer.load(Ordering::Relaxed);
    fn quiet(_: &A, _: &Env) {}
    /// Nobody is told what other apps play or record.
    fn empty(_: &A, env: &Env) -> Result<Ref, Thrown> {
        env.new_object("java/util/ArrayList", "()V", ())
    }
    /// Every kind of sound goes to the loudspeaker.
    fn outputs(_: &A, env: &Env) -> Result<Ref, Thrown> {
        let list = env.new_object("java/util/ArrayList", "()V", ())?;
        let speaker = env.new_object(
            "android/media/AudioDeviceAttributes",
            "(ILjava/lang/String;)V",
            (media::OUT_SPEAKER, env.new_string("")?),
        )?;
        env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (speaker,))?;
        Ok(list)
    }
    context
        .service(audio)
        .method("getStreamVolume", A::volume)
        .method("getLastAudibleStreamVolume", |a: &A, _: &Env, stream: i32| a.volumes.lock()[index(stream)])
        .method("getStreamMaxVolume", |_: &A, _: &Env, stream: i32| HIGHEST[index(stream)])
        .method("getStreamMinVolume", |_: &A, _: &Env, stream: i32| lowest(stream))
        .method("setStreamVolume", A::set_volume)
        .method("setStreamVolumeWithAttribution", A::set_volume)
        .method("adjustStreamVolume", A::adjust)
        .method("adjustStreamVolumeWithAttribution", A::adjust)
        .method("isStreamMute", |a: &A, _: &Env, stream: i32| a.muted.lock()[index(stream)])
        .method("areNavigationRepeatSoundEffectsEnabled", |_: &A, _: &Env| false)
        .method("isHomeSoundEffectEnabled", |_: &A, _: &Env| false)
        .method("isStreamAffectedByMute", |_: &A, _: &Env| true)
        .method("isMasterMute", |_: &A, _: &Env| false)
        .method("isMicrophoneMuted", |_: &A, env: &Env| microphone::is_muted(env.vm()))
        .method("setMicrophoneMute", A::mute_microphone)
        .method("isVolumeFixed", |_: &A, _: &Env| false)
        .method("getRingerModeExternal", ringer)
        .method("getRingerModeInternal", ringer)
        .method("setRingerModeExternal", A::set_ringer)
        .method("getMode", |a: &A, _: &Env| a.mode.load(Ordering::Relaxed))
        .method("setMode", A::set_mode)
        .method("registerModeDispatcher", |a: &A, env: &Env, listener: Ref| {
            a.mode_listeners.add(env, listener, ())
        })
        .method("unregisterModeDispatcher", |a: &A, env: &Env, listener: Ref| {
            a.mode_listeners.remove(env, listener);
        })
        .method("requestAudioFocus", A::request)
        .method("abandonAudioFocus", A::abandon)
        .method("isMusicActive", |a: &A, _: &Env, remotely: bool| {
            !remotely && media::is_group_active(&a.session, MUSIC)
        })
        .method("getDevicesForAttributesUnprotected", outputs)
        .method("getCommunicationDevice", |_: &A, _: &Env| media::SPEAKER)
        .method("isSpeakerphoneOn", |a: &A, _: &Env| a.speakerphone.load(Ordering::Relaxed))
        .method("setSpeakerphoneOn", |a: &A, _: &Env, _: Ref, on: bool| {
            if a.may_change("setSpeakerphoneOn") {
                a.speakerphone.store(on, Ordering::Relaxed);
            }
        })
        .method("setBluetoothScoOn", quiet)
        .method("startBluetoothSco", A::start_headset)
        .method("stopBluetoothSco", quiet)
        .method("isBluetoothScoOn", |_: &A, _: &Env| false)
        .method("isBluetoothA2dpOn", |_: &A, _: &Env| false)
        .method("isAudioServerRunning", |_: &A, _: &Env| true)
        .method("isSpatializerAvailable", |_: &A, _: &Env| false)
        .method("isSpatializerEnabled", |_: &A, _: &Env| false)
        .method("getSpatializerImmersiveAudioLevel", |_: &A, _: &Env| 0)
        .method("canBeSpatialized", |_: &A, _: &Env| false)
        .method("isHeadTrackerAvailable", |_: &A, _: &Env| false)
        // Numbers for players and recorders, by which they report what they do.
        .method("trackPlayer", |a: &A, env: &Env, card: Ref| a.players.add(env, card))
        .method("trackRecorder", |a: &A, _: &Env| a.players.number())
        .method("playerAttributes", |a: &A, env: &Env, number: i32, attributes: Ref| {
            a.players.set_attributes(env, number, attributes)
        })
        .method("playerEvent", |a: &A, _: &Env, number: i32, event: i32| a.players.event(number, event))
        .method("playerSessionId", |a: &A, _: &Env, number: i32, session: i32| {
            a.players.set_session(number, session);
        })
        .method("releasePlayer", |a: &A, _: &Env, number: i32| a.players.remove(number))
        .method("releaseRecorder", quiet)
        .method("playSoundEffect", quiet)
        .method("playSoundEffectVolume", quiet)
        .method("registerPlaybackCallback", quiet)
        .method("unregisterPlaybackCallback", quiet)
        .method("registerRecordingCallback", quiet)
        .method("registerAudioServerStateDispatcher", quiet)
        .method("getActivePlaybackConfigurations", empty)
        .method("getActiveRecordingConfigurations", empty)
        .method("getAllowedCapturePolicy", |a: &A, _: &Env| a.capture.load(Ordering::Relaxed))
        .method("setAllowedCapturePolicy", |a: &A, _: &Env, policy: i32| {
            a.capture.store(policy, Ordering::Relaxed);
            0
        })
        .method("isStreamAffectedByRingerMode", |_: &A, _: &Env, stream: i32| {
            matches!(index(stream), 1 | 2 | 5)
        })
        .method("isValidRingerMode", |_: &A, _: &Env, mode: i32| (0..=RINGER_NORMAL).contains(&mode))
        .method("getAvailableCommunicationDeviceIds", |_: &A, env: &Env| {
            env.new_array_from(&[media::SPEAKER])
        })
        .method("setCommunicationDevice", |_: &A, _: &Env, _: Ref, device: i32| {
            device == 0 || device == media::SPEAKER
        })
        .method("startWatchingRoutes", |_: &A, env: &Env| {
            // A new one says that the sound comes from the loudspeaker. The computer changes its own without a word.
            env.new_object("android/media/AudioRoutesInfo", "()V", ())
        })
        // The device has one loudspeaker and one microphone, which never change, no surround sound, no motor, and no sounds for
        // keys or a camera.
        .method("hasHapticChannels", |_: &A, _: &Env| false)
        .method("getVibrateSetting", |_: &A, _: &Env| 0)
        .method("setVibrateSetting", quiet)
        .method("shouldVibrate", |_: &A, _: &Env| false)
        .method("isCameraSoundForced", |_: &A, _: &Env| false)
        .method("isCallScreeningModeSupported", |_: &A, _: &Env| false)
        .method("unregisterAudioFocusClient", quiet)
        .method("registerPreferredMixerAttributesDispatcher", quiet)
        .method("unregisterPreferredMixerAttributesDispatcher", quiet)
        .method("isUltrasoundSupported", |_: &A, _: &Env| false)
        .method("isHotwordStreamSupported", |_: &A, _: &Env| false)
        .method("isVolumeControlUsingVolumeGroups", |_: &A, _: &Env| false)
        .method("isSurroundFormatEnabled", |_: &A, _: &Env| false)
        .method("getEncodedSurroundMode", |_: &A, _: &Env| 0)
        .method("getReportedSurroundFormats", empty)
        .method("loadSoundEffects", |_: &A, _: &Env| false)
        .method("getRingtonePlayer", |_: &A, _: &Env| Ref::NULL)
        .method("getFocusRampTimeMs", |_: &A, _: &Env| 0)
        .method("getFadeOutDurationOnFocusLossMillis", |_: &A, _: &Env| 0i64)
        .method("unloadSoundEffects", quiet)
        .method("forceVolumeControlStream", quiet)
        .method("unregisterRecordingCallback", quiet)
        .method("unregisterAudioServerStateDispatcher", quiet)
        .method("registerCommunicationDeviceDispatcher", quiet)
        .method("unregisterCommunicationDeviceDispatcher", quiet)
        .method("registerStreamAliasingDispatcher", quiet)
        .method("registerSpatializerCallback", quiet)
        .method("unregisterSpatializerCallback", quiet)
        .method("registerSpatializerHeadTrackerAvailableCallback", quiet)
        .method("registerStrategyPreferredDevicesDispatcher", quiet)
        .method("unregisterStrategyPreferredDevicesDispatcher", quiet)
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_have_their_range() {
        assert_eq!((loudness(0.0), loudness(1.0)), (0.0, 1.0));
        assert!((1..=15).all(|n| loudness(n as f32 / 15.0) > loudness((n - 1) as f32 / 15.0)));
        assert_eq!([index(3), index(-1), index(99), index(11)], [3, 3, 3, 11]);
        assert_eq!([lowest(0), lowest(3)], [1, 0]);
    }
}
