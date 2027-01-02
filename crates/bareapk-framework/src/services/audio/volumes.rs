//! How loud the streams are, for an app and for the ear.

use std::sync::Arc;

use bareapk_control::phone;
use bareapk_vm::{Env, Vm};
use parking_lot::Mutex;

use crate::session::{self, session};

/// Highest volumes of the streams `AudioManager.STREAM_*`, in their order. They start there, because the computer has a volume
/// of its own.
pub(super) const HIGHEST: [i32; 12] = [5, 7, 7, 15, 7, 7, 15, 7, 15, 15, 15, 15];
/// The same on a phone with finer steps. A volume above those of Android says that it is one.
const FINE: [i32; 12] = [15, 15, 15, 25, 15, 15, 15, 15, 15, 15, 15, 15];
pub(super) const MUSIC: usize = 3;
/// The voice of a call cannot be turned off.
const LOWEST_CALL: i32 = 1;

/// The streams whose volume a phone can say, with the names of their fields.
pub(super) const OF_PHONE: [(usize, &str); 6] =
    [(0, "voice_call"), (1, "system"), (2, "ring"), (MUSIC, "music"), (4, "alarm"), (5, "notification")];

/// The volume of a stream as the phone says it.
pub(super) fn given(volumes: &phone::Volumes, stream: usize) -> Option<i32> {
    let own = match stream {
        0 => volumes.voice_call,
        1 => volumes.system,
        2 => volumes.ring,
        MUSIC => volumes.music,
        4 => volumes.alarm,
        5 => volumes.notification,
        _ => None,
    };
    own.map(i32::from)
}

/// The streams with finer steps than those of Android. One that has them keeps them, also at a lower volume.
#[derive(Default)]
struct Fine(Mutex<[bool; 12]>);

impl Fine {
    fn steps(&self, volumes: &phone::Volumes, stream: usize) -> i32 {
        let is_fine = &mut self.0.lock()[stream];
        *is_fine |= given(volumes, stream).is_some_and(|volume| volume > HIGHEST[stream]);
        if *is_fine { FINE[stream] } else { HIGHEST[stream] }
    }
}

/// How loud the streams are.
pub(super) struct Volumes {
    pub now: Mutex<[i32; 12]>,
    pub muted: Mutex<[bool; 12]>,
    /// The volumes of the start. There a stream sounds as the app made it: a phone that starts at a low volume is not silent here.
    full: [i32; 12],
}

impl Volumes {
    fn of(volumes: &phone::Volumes) -> Self {
        let start: [i32; 12] = std::array::from_fn(|stream| {
            given(volumes, stream).map_or(HIGHEST[stream], |volume| volume.max(lowest(stream as i32)))
        });
        Self { now: Mutex::new(start), muted: Mutex::default(), full: start }
    }

    pub fn of_first(vm: &Vm) -> Arc<Self> {
        vm.extension_or(|| match session::of(vm) {
            Some(session) => Self::of(&session.device.phone().audio.volumes),
            None => Self::of(&phone::Volumes::default()),
        })
    }

    pub fn now(&self, stream: usize) -> i32 {
        if self.muted.lock()[stream] { 0 } else { self.now.lock()[stream] }
    }

    /// How loud a stream with so many steps sounds.
    pub fn level(&self, stream: usize, steps: i32) -> f32 {
        let loud = |volume: i32| loudness(volume as f32 / steps as f32);
        let full = loud(self.full[stream]);
        // A stream that starts without a sound has the usual way up.
        if full > 0.0 { (loud(self.now(stream)) / full).min(1.0) } else { loud(self.now(stream)) }
    }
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
pub(crate) fn highest(env: &Env, stream: i32) -> i32 {
    let session = session(env);
    session.state::<Fine>().steps(&session.device.phone().audio.volumes, index(stream))
}

pub(super) fn index(stream: i32) -> usize {
    usize::try_from(stream).ok().filter(|s| *s < HIGHEST.len()).unwrap_or(3)
}

pub(super) fn lowest(stream: i32) -> i32 {
    if stream == 0 { LOWEST_CALL } else { 0 }
}

/// The volumes that the app sees now.
pub(crate) fn seen(vm: &Vm) -> phone::Volumes {
    let volumes = Volumes::of_first(vm);
    let now = |stream: usize| Some(volumes.now(stream) as u8);
    phone::Volumes {
        voice_call: now(0),
        system: now(1),
        ring: now(2),
        music: now(MUSIC),
        alarm: now(4),
        notification: now(5),
    }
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

    #[test]
    fn a_phone_is_as_loud_as_the_computer_at_its_start() {
        let volumes = |music| phone::Volumes { music: Some(music), ..phone::Volumes::default() };
        let (low, usual) = (volumes(4), phone::Volumes::default());
        let fine = Fine::default();
        assert_eq!(
            [fine.steps(&low, MUSIC), fine.steps(&usual, 0), fine.steps(&volumes(20), MUSIC)],
            [15, 5, 25]
        );
        assert_eq!(fine.steps(&low, MUSIC), 25);
        let own = Volumes::of(&low);
        assert_eq!((own.now(MUSIC), own.level(MUSIC, 15)), (4, 1.0));
        own.now.lock()[MUSIC] = 2;
        assert!(own.level(MUSIC, 15) < 1.0);
        own.now.lock()[MUSIC] = 15;
        assert_eq!(own.level(MUSIC, 15), 1.0);
        let silent = Volumes::of(&volumes(0));
        assert_eq!(silent.level(MUSIC, 15), 0.0);
        silent.now.lock()[MUSIC] = 15;
        assert_eq!(silent.level(MUSIC, 15), 1.0);
        // The voice of a call is never silent, whatever the phone says.
        let call = phone::Volumes { voice_call: Some(0), ..phone::Volumes::default() };
        assert_eq!(Volumes::of(&call).now(0), 1);
    }
}
