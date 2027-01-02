//! Where sound leaves the device and where it comes in: the loudspeakers and microphones that an app sees, which of them is in use,
//! and who hears of a change. `AudioManager`, `AudioTrack`, `AudioRecord`, `AAudio` and the shell all ask here.
//!
//! The sound itself goes to the output of the computer at the rate of that one. A phone with another rate or a headset only changes what
//! an app hears about it.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use bareapk_control::Phone;
use bareapk_control::phone::Change;
use bareapk_vm::{Env, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::events::Listener;
use super::system::LOWEST_RATE;
use crate::device::Device;
use crate::services::activity::broadcasts::{self, broadcasts};
use crate::services::telephony::has_modem;
use crate::session::{self, Session};

/// The rate of a phone that does not say another one, and the frames that it takes at once.
const RATE: i32 = 48_000;
const FRAMES: i32 = 960;

/// A loudspeaker, a microphone or another end of sound, as `AudioDeviceInfo` shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Outlet {
    pub id: i32,
    /// `AudioSystem.DEVICE_*`.
    pub kind: i32,
    /// Its name as `dumpsys` has it.
    pub label: &'static str,
    /// Empty for a part of a phone. Android shows the model of the phone there.
    pub name: &'static str,
    pub address: &'static str,
    /// The numbers of channels, as `AudioFormat.CHANNEL_*`.
    pub masks: &'static [i32],
}

/// The bit of `DEVICE_IN_*`.
const IN: i32 = i32::MIN;
const OUT_MONO: i32 = 4;
const OUT_STEREO: i32 = 12;
const IN_MONO: i32 = 16;
const IN_STEREO: i32 = 12;

pub(crate) const SPEAKER: Outlet = Outlet {
    id: 2,
    kind: 0x2,
    label: "speaker",
    name: "Speaker",
    address: "",
    masks: &[OUT_STEREO, OUT_MONO],
};
const MICROPHONE: Outlet = Outlet {
    id: 3,
    kind: IN | 0x4,
    label: "builtin_mic",
    name: "Built-In Mic",
    address: "",
    masks: &[IN_MONO, IN_STEREO],
};
const EARPIECE: Outlet =
    Outlet { id: 4, kind: 0x1, label: "earpiece", name: "", address: "", masks: &[OUT_MONO] };
const CALL_OUT: Outlet =
    Outlet { id: 5, kind: 0x1_0000, label: "telephony_tx", name: "", address: "", masks: &[OUT_MONO] };
const BACK_MICROPHONE: Outlet =
    Outlet { id: 6, kind: IN | 0x80, label: "back_mic", name: "", address: "back", masks: MICROPHONE.masks };
const CALL_IN: Outlet =
    Outlet { id: 7, kind: IN | 0x40, label: "telephony_rx", name: "", address: "", masks: &[IN_MONO] };
/// The name is that of the switch in the socket, which Android shows for each headset with a wire.
pub(crate) const HEADSET: Outlet =
    Outlet { id: 8, kind: 0x4, label: "headset", name: "h2w", address: "", masks: SPEAKER.masks };
const HEADSET_MICROPHONE: Outlet =
    Outlet { id: 9, kind: IN | 0x10, label: "headset", name: "h2w", address: "", masks: &[IN_MONO] };

impl Outlet {
    pub fn is_input(&self) -> bool {
        self.kind & IN != 0
    }
}

pub(crate) fn has_headset(phone: &Phone) -> bool {
    phone.audio.is_headset_plugged.unwrap_or_default()
}

/// All of them that an app sees now.
pub(crate) fn outlets(device: &Device) -> Vec<Outlet> {
    let phone = device.phone();
    let (speaker, microphone) = if phone.is_named() {
        (Outlet { name: "", ..SPEAKER }, Outlet { name: "", address: "bottom", ..MICROPHONE })
    } else {
        (SPEAKER, MICROPHONE)
    };
    let calls = has_modem(device);
    [
        (EARPIECE, calls),
        (speaker, true),
        (CALL_OUT, calls),
        (HEADSET, has_headset(&phone)),
        (microphone, true),
        (BACK_MICROPHONE, phone.is_named()),
        (CALL_IN, calls),
        (HEADSET_MICROPHONE, has_headset(&phone)),
    ]
    .into_iter()
    .filter_map(|(outlet, is_there)| is_there.then_some(outlet))
    .collect()
}

/// The rate of the loudspeaker as the app knows it.
pub(crate) fn rate(device: &Device) -> i32 {
    device.phone().audio.sample_rate.map_or(RATE, |rate| (rate as i32).max(LOWEST_RATE))
}

/// The frames that the loudspeaker takes at once, at its rate. None when the phone does not say it.
pub(crate) fn given_frames(device: &Device) -> Option<i32> {
    device.phone().audio.frames_per_buffer.map(|frames| frames as i32)
}

pub(crate) fn frames(device: &Device) -> i32 {
    given_frames(device).unwrap_or(FRAMES)
}

/// The rate for a stream of an app that leaves the choice to the device.
pub(crate) fn rate_of(vm: &Vm) -> i32 {
    session::of(vm).map_or(RATE, |session| rate(&session.device))
}

/// The mixers as `dumpsys media.audio_flinger` has them.
pub(crate) fn describe(session: &Session) -> String {
    let (rate, frames) = (rate(&session.device), frames(&session.device));
    let thread = |title: &str, name: &str, kind: &str, way: &str, outlet: Outlet, channels: i32| {
        let (size, Outlet { kind: number, label, .. }) = (2 * channels, outlet);
        format!(
            "{title} thread, name {name}, type {kind}:\n  Sample rate: {rate} Hz\n  HAL frame count: {frames}\n  \
             HAL format: 0x1 (AUDIO_FORMAT_PCM_16_BIT)\n  HAL buffer size: {} bytes\n  Channel count: {channels}\n  \
             {way} device: {number:#x} ({label})\n\n",
            frames * size
        )
    };
    thread("Output", "AudioOut_D", "0 (MIXER)", "Output", output(session, 3), 2)
        + &thread("Input", "AudioIn_16", "3 (RECORD)", "Input", input(session), 1)
}

/// The one for calls, in all processes.
#[derive(Default)]
struct ForCalls {
    /// What an app has chosen, or 0.
    chosen: AtomicI32,
    /// What those who listen know of.
    told: AtomicI32,
}

/// Chooses it. False for one that is not there.
pub(crate) fn choose_for_calls(session: &Session, id: i32) -> bool {
    let is_there = id == 0 || for_calls(&session.device).iter().any(|outlet| outlet.id == id);
    if is_there {
        session.state::<ForCalls>().chosen.store(id, Ordering::Relaxed);
    }
    is_there
}

/// The one that is in use for calls, when those who listen have not heard of it yet.
pub(crate) fn news_for_calls(session: &Session) -> Option<i32> {
    let now = output(session, 0).id;
    let told = session.state::<ForCalls>().told.swap(now, Ordering::Relaxed);
    (told != now).then_some(now)
}

/// Those that a person can talk with.
pub(crate) fn for_calls(device: &Device) -> Vec<Outlet> {
    let can = |outlet: &Outlet| [EARPIECE, SPEAKER, HEADSET].iter().any(|own| own.id == outlet.id);
    outlets(device).into_iter().filter(can).collect()
}

/// Where the sound of a stream `AudioManager.STREAM_*` comes out.
pub(crate) fn output(session: &Session, stream: i32) -> Outlet {
    let all = outlets(&session.device);
    let find = |id: i32| all.iter().find(|outlet| outlet.id == id).copied();
    // `STREAM_VOICE_CALL`, `STREAM_BLUETOOTH_SCO` and `STREAM_DTMF`.
    let own = if matches!(stream, 0 | 6 | 8) {
        let chosen = session.state::<ForCalls>().chosen.load(Ordering::Relaxed);
        find(chosen).or_else(|| find(HEADSET.id)).or_else(|| find(EARPIECE.id))
    } else {
        find(HEADSET.id)
    };
    own.or_else(|| find(SPEAKER.id)).unwrap_or(SPEAKER)
}

/// Where the sound of a recording comes in.
pub(crate) fn input(session: &Session) -> Outlet {
    let all = outlets(&session.device);
    let find = |id: i32| all.iter().find(|outlet| outlet.id == id).copied();
    find(HEADSET_MICROPHONE.id).or_else(|| find(MICROPHONE.id)).unwrap_or(MICROPHONE)
}

/// What a player or a recording wishes, and whether that is there.
#[derive(Default)]
pub(crate) struct Wish(AtomicI32);

impl Wish {
    /// Takes the number of an outlet, or 0 for none. False for one that the device does not have.
    pub fn set(&self, vm: &Vm, id: i32, is_input: bool) -> bool {
        let is_known = id == 0 || find(vm, id).is_some_and(|outlet| outlet.is_input() == is_input);
        if is_known {
            self.0.store(id, Ordering::Relaxed);
        }
        is_known
    }

    /// The number of the outlet that is in use. A wish counts as long as it can be met.
    pub fn output(&self, vm: &Vm, stream: i32) -> i32 {
        self.or(vm, |session| output(session, stream), SPEAKER)
    }

    pub fn input(&self, vm: &Vm) -> i32 {
        self.or(vm, input, MICROPHONE)
    }

    fn or(&self, vm: &Vm, usual: impl FnOnce(&Session) -> Outlet, alone: Outlet) -> i32 {
        let wish = self.0.load(Ordering::Relaxed);
        if wish != 0 && find(vm, wish).is_some() {
            return wish;
        }
        session::of(vm).map_or(alone, |session| usual(&session)).id
    }
}

fn find(vm: &Vm, id: i32) -> Option<Outlet> {
    let all = session::of(vm).map_or_else(|| vec![SPEAKER, MICROPHONE], |session| outlets(&session.device));
    all.into_iter().find(|outlet| outlet.id == id)
}

/// Those in this runtime that hear of another list of outlets, and those whose own sound takes another way then.
#[derive(Default)]
struct Ears {
    lists: Mutex<Vec<Listener>>,
    ways: Mutex<Vec<(Weak<Listener>, i32)>>,
    /// Counts the lists.
    changes: AtomicI32,
}

/// `AudioPortEventHandler.AUDIOPORT_EVENT_PORT_LIST_UPDATED`.
const LIST_CHANGED: i32 = 1;

/// The number of the list that the app sees now.
pub(super) fn generation(vm: &Vm) -> i32 {
    vm.extension::<Ears>().changes.load(Ordering::Relaxed) + 1
}

/// Takes the weak reference of an `AudioPortEventHandler`.
pub(super) fn watch_list(env: &Env, handler: Ref) {
    let listener = Listener::new(env, "android/media/AudioPortEventHandler", handler);
    env.vm().extension::<Ears>().lists.lock().push(listener);
}

/// Tells a player or a recording with this event when its sound takes another way, as long as somebody else has the listener.
pub(super) fn watch_way(vm: &Vm, listener: &Arc<Listener>, event: i32) {
    let ears = vm.extension::<Ears>();
    let mut ways = ears.ways.lock();
    ways.retain(|(known, _)| {
        known.strong_count() > 0 && !std::ptr::eq(known.as_ptr(), Arc::as_ptr(listener))
    });
    ways.push((Arc::downgrade(listener), event));
}

pub(super) fn forget_way(vm: &Vm, listener: &Arc<Listener>) {
    if let Some(ears) = vm.known_extension::<Ears>() {
        ears.ways.lock().retain(|(known, _)| !std::ptr::eq(known.as_ptr(), Arc::as_ptr(listener)));
    }
}

/// If a change brings a headset or takes it away.
pub(crate) fn moves(change: &Change) -> bool {
    has_headset(&change.before) != has_headset(&change.phone)
}

/// Tells this runtime that the sound takes another way.
pub(crate) fn tell_change(env: &Env, change: &Change) -> Result<(), Thrown> {
    if !moves(change) {
        return Ok(());
    }
    let is_first = session::session(env).other().is_none();
    if is_first && !has_headset(&change.phone) && broadcasts::exist(env.vm()) {
        // A player can pause before the loudspeaker is heard.
        broadcasts(env).send_system(env, "android.media.AUDIO_BECOMING_NOISY", |_| Ok(()))?;
    }
    let ears = env.vm().extension::<Ears>();
    ears.changes.fetch_add(1, Ordering::Relaxed);
    // Whoever asks from now on gets the new list, also before its own listener has heard of it.
    env.call_static::<i32>("android/media/AudioManager", "resetAudioPortGeneration", "()I", ())?;
    ears.lists.lock().iter().for_each(|listener| listener.tell(LIST_CHANGED, 0, 0));
    let ways: Vec<(Arc<Listener>, i32)> =
        ears.ways.lock().iter().filter_map(|(known, event)| Some((known.upgrade()?, *event))).collect();
    ways.iter().for_each(|(listener, event)| listener.tell(*event, 0, 0));
    #[cfg(feature = "code")]
    crate::guest::sound_moved(env.vm());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_number_is_there_once() {
        let all =
            [SPEAKER, MICROPHONE, EARPIECE, CALL_OUT, BACK_MICROPHONE, CALL_IN, HEADSET, HEADSET_MICROPHONE];
        let mut ids: Vec<i32> = all.iter().map(|outlet| outlet.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, (2..=9).collect::<Vec<_>>());
        assert_eq!(all.iter().filter(|outlet| outlet.is_input()).count(), 4);
    }
}
