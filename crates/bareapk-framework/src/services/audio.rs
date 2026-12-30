//! `IAudioService`: volumes, modes and who may play. The sound itself does not come here.

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;

/// Highest volumes of the streams `AudioManager.STREAM_*`, in their order, and what they have at the start.
const HIGHEST: [i32; 12] = [5, 7, 7, 15, 7, 7, 15, 7, 15, 15, 15, 15];
const START: [i32; 12] = [4, 5, 5, 10, 6, 5, 10, 5, 10, 10, 10, 10];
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
/// `AudioManager.AUDIOFOCUS_*`.
const GRANTED: i32 = 1;
const GAIN: i32 = 1;

struct Focus {
    client: String,
    /// `IAudioFocusDispatcher`, which can be null.
    listener: Arc<Global>,
    /// What the holder has lost, as a negative number, or 0.
    lost: i32,
}

struct Audio {
    volumes: Mutex<[i32; 12]>,
    muted: Mutex<[bool; 12]>,
    ringer: AtomicI32,
    mode: AtomicI32,
    players: AtomicI32,
    /// The last one holds the focus.
    focus: Mutex<Vec<Focus>>,
}

fn index(stream: i32) -> usize {
    usize::try_from(stream).ok().filter(|s| *s < HIGHEST.len()).unwrap_or(3)
}

fn lowest(stream: i32) -> i32 {
    if stream == 0 { LOWEST_CALL } else { 0 }
}

fn tell(env: &Env, listener: &Global, client: &str, change: i32) -> Result<(), Thrown> {
    let listener = listener.get(env);
    if listener.is_null() {
        return Ok(());
    }
    let client = env.new_string(client)?;
    env.call(listener, "dispatchAudioFocusChange", "(ILjava/lang/String;)V", (change, client))
}

impl Audio {
    fn volume(&self, _env: &Env, stream: i32) -> i32 {
        let at = index(stream);
        if self.muted.lock()[at] { 0 } else { self.volumes.lock()[at] }
    }

    fn set_volume(&self, _env: &Env, stream: i32, volume: i32) {
        let at = index(stream);
        self.volumes.lock()[at] = volume.clamp(lowest(stream), HIGHEST[at]);
        self.muted.lock()[at] = false;
    }

    /// `AudioManager.ADJUST_*`: 1 louder, -1 softer, -100 off, 100 on, 101 the other of both.
    fn adjust(&self, env: &Env, stream: i32, how: i32) {
        let at = index(stream);
        match how {
            1 | -1 => {
                let now = self.volumes.lock()[at];
                self.set_volume(env, stream, now + how);
            }
            -100 => self.muted.lock()[at] = true,
            100 => self.muted.lock()[at] = false,
            101 => {
                let mut muted = self.muted.lock();
                muted[at] = !muted[at];
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn request(
        &self,
        env: &Env,
        _attributes: Ref,
        gain: i32,
        _binder: Ref,
        listener: Ref,
        client: Option<String>,
    ) -> Result<i32, Thrown> {
        let client = client.unwrap_or_default();
        let new = Focus { client: client.clone(), listener: Arc::new(env.global(listener)), lost: 0 };
        let loser = {
            let mut all = self.focus.lock();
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
        let client = client.unwrap_or_default();
        let next = {
            let mut all = self.focus.lock();
            all.retain(|f| f.client != client);
            all.last_mut().filter(|f| f.lost != 0).map(|f| {
                f.lost = 0;
                (f.listener.clone(), f.client.clone())
            })
        };
        if let Some((listener, client)) = next {
            tell(env, &listener, &client, GAIN)?;
        }
        Ok(GRANTED)
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type A = Audio;
    let audio = Audio {
        volumes: Mutex::new(START),
        muted: Mutex::default(),
        ringer: AtomicI32::new(RINGER_NORMAL),
        mode: AtomicI32::new(0),
        players: AtomicI32::new(0),
        focus: Mutex::default(),
    };
    let ringer = |a: &A, _: &Env| a.ringer.load(Ordering::Relaxed);
    let next = |a: &A, _: &Env| a.players.fetch_add(1, Ordering::Relaxed) + 1;
    fn quiet(_: &A, _: &Env) {}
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
        .method("isMicrophoneMuted", |_: &A, _: &Env| false)
        .method("isVolumeFixed", |_: &A, _: &Env| false)
        .method("getRingerModeExternal", ringer)
        .method("getRingerModeInternal", ringer)
        .method("setRingerModeExternal", |a: &A, _: &Env, mode: i32| a.ringer.store(mode, Ordering::Relaxed))
        .method("getMode", |a: &A, _: &Env| a.mode.load(Ordering::Relaxed))
        .method("setMode", |a: &A, _: &Env, mode: i32| a.mode.store(mode, Ordering::Relaxed))
        .method("requestAudioFocus", A::request)
        .method("abandonAudioFocus", A::abandon)
        .method("isMusicActive", |_: &A, _: &Env| false)
        .method("isSpeakerphoneOn", |_: &A, _: &Env| false)
        .method("isBluetoothScoOn", |_: &A, _: &Env| false)
        .method("isBluetoothA2dpOn", |_: &A, _: &Env| false)
        .method("isAudioServerRunning", |_: &A, _: &Env| true)
        .method("isSpatializerAvailable", |_: &A, _: &Env| false)
        .method("isSpatializerEnabled", |_: &A, _: &Env| false)
        .method("getSpatializerImmersiveAudioLevel", |_: &A, _: &Env| 0)
        // Numbers for players and recorders, by which they report what they do.
        .method("trackPlayer", next)
        .method("trackRecorder", next)
        .method("playerAttributes", quiet)
        .method("playerEvent", quiet)
        .method("playerSessionId", quiet)
        .method("releasePlayer", quiet)
        .method("releaseRecorder", quiet)
        .method("playSoundEffect", quiet)
        .method("playSoundEffectVolume", quiet)
        .method("registerPlaybackCallback", quiet)
        .method("unregisterPlaybackCallback", quiet)
        .method("registerRecordingCallback", quiet)
        .method("registerAudioServerStateDispatcher", quiet)
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_have_their_range() {
        assert!(START.iter().zip(HIGHEST).all(|(start, highest)| *start > 0 && *start <= highest));
        assert_eq!([index(3), index(-1), index(99), index(11)], [3, 3, 3, 11]);
        assert_eq!([lowest(0), lowest(3)], [1, 0]);
    }
}
