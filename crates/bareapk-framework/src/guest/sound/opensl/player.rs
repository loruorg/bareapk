//! The interfaces of players.

use bareapk_native::user;

use super::engine::{MANAGEMENT, OBJECT};
use super::sound::{Sound, Volume};
use super::transport::{self, EVENTS, PAUSED, RUNNING, STOPPED};
use super::{Call, Class, Interface, result};
use crate::guest::text;

/// Players of buffers that the app gives.
pub(super) static QUEUES: Class = Class {
    always: &[&OBJECT, &MANAGEMENT, &PLAY],
    asked: &[&QUEUE, &SIMPLE_QUEUE, &VOLUME, &RATE, &EFFECTS, &CHANNELS, &PREFETCH, &CONFIGURATION],
};
/// Players of files.
pub(super) static FILES: Class = Class {
    always: &[&OBJECT, &MANAGEMENT, &PLAY],
    asked: &[&SEEK, &VOLUME, &RATE, &EFFECTS, &CHANNELS, &PREFETCH, &CONFIGURATION],
};

pub(super) static QUEUE: Interface = Interface { id: "BUFFERQUEUE", methods: &transport::QUEUE };
pub(super) static SIMPLE_QUEUE: Interface =
    Interface { id: "ANDROIDSIMPLEBUFFERQUEUE", methods: &transport::QUEUE };

/// The time of something that nobody knows.
const UNKNOWN: u32 = u32::MAX;
/// `SL_RATEPROP_NOPITCHCORAUDIO`: a faster sound is higher.
const NO_PITCH_CORRECTION: u32 = 0x400;
const RATES: std::ops::RangeInclusive<u16> = 500..=2000;
/// `SL_PREFETCHSTATUS_SUFFICIENTDATA`. A file is on the disk, so there is always enough of it.
const SUFFICIENT: u32 = 2;
const FULL: u16 = 1000;

/// Does something with the player.
fn with(c: &Call, f: impl FnOnce(&Call, &Sound) -> u32) -> u32 {
    c.sound().map_or(result::PARAMETER_INVALID, |s| f(c, s))
}

pub(super) fn set_mode(c: &mut Call) -> u32 {
    let mode = c.argument(0) as u32;
    if !(STOPPED..=RUNNING).contains(&mode) {
        return result::PARAMETER_INVALID;
    }
    with(c, |c, s| s.set_mode(c, mode))
}

pub(super) fn mode(c: &mut Call) -> u32 {
    with(c, |c, s| c.give(0, s.transport.state().mode))
}

pub(super) fn position(c: &mut Call) -> u32 {
    with(c, |c, s| c.give(0, s.position()))
}

static PLAY: Interface = Interface {
    id: "PLAY",
    methods: &[
        ("SetPlayState", Some(set_mode)),
        ("GetPlayState", Some(mode)),
        ("GetDuration", Some(|c| with(c, |c, s| c.give(0, s.duration().unwrap_or(UNKNOWN))))),
        ("GetPosition", Some(position)),
        EVENTS[0],
        EVENTS[1],
        EVENTS[2],
        EVENTS[3],
        EVENTS[4],
        EVENTS[5],
        EVENTS[6],
        EVENTS[7],
    ],
};

/// Changes the volume.
fn set(c: &Call, f: impl FnOnce(&mut Volume)) -> u32 {
    with(c, |_, s| {
        s.change_volume(f);
        result::SUCCESS
    })
}

fn get<T: user::Plain>(c: &Call, i: usize, f: impl FnOnce(&Volume) -> T) -> u32 {
    with(c, |c, s| c.give(i, f(&s.volume.lock())))
}

static VOLUME: Interface = Interface {
    id: "VOLUME",
    methods: &[
        (
            "SetVolumeLevel",
            Some(|c| match c.argument(0) as i16 {
                level if level > 0 => result::PARAMETER_INVALID,
                level => set(c, |v| v.level = level),
            }),
        ),
        ("GetVolumeLevel", Some(|c| get(c, 0, |v| v.level as u16))),
        // The loudest sound is that of the file.
        ("GetMaxVolumeLevel", Some(|c| c.give(0, 0u16))),
        (
            "SetMute",
            Some(|c| {
                let on = c.argument(0) as u32 != 0;
                set(c, |v| v.mute = on)
            }),
        ),
        ("GetMute", Some(|c| get(c, 0, |v| u32::from(v.mute)))),
        (
            "EnableStereoPosition",
            Some(|c| {
                let on = c.argument(0) as u32 != 0;
                set(c, |v| v.is_placed = on)
            }),
        ),
        ("IsEnabledStereoPosition", Some(|c| get(c, 0, |v| u32::from(v.is_placed)))),
        (
            "SetStereoPosition",
            Some(|c| match c.argument(0) as i16 {
                place @ -1000..=1000 => set(c, |v| v.place = place),
                _ => result::PARAMETER_INVALID,
            }),
        ),
        ("GetStereoPosition", Some(|c| get(c, 0, |v| v.place as u16))),
    ],
};

/// The way to effects of the mix. There is none, so only the sound without effects has a volume.
static EFFECTS: Interface = Interface {
    id: "EFFECTSEND",
    methods: &[
        ("EnableEffectSend", Some(|_| result::PARAMETER_INVALID)),
        ("IsEnabled", Some(|_| result::PARAMETER_INVALID)),
        (
            "SetDirectLevel",
            Some(|c| match c.argument(0) as i16 {
                level if level > 0 => result::PARAMETER_INVALID,
                level => set(c, |v| v.direct = level),
            }),
        ),
        ("GetDirectLevel", Some(|c| get(c, 0, |v| v.direct as u16))),
        ("SetSendLevel", Some(|_| result::PARAMETER_INVALID)),
        ("GetSendLevel", Some(|_| result::PARAMETER_INVALID)),
    ],
};

static RATE: Interface = Interface {
    id: "PLAYBACKRATE",
    methods: &[
        (
            "SetRate",
            Some(|c| match c.argument(0) as u16 {
                rate if !RATES.contains(&rate) => result::PARAMETER_INVALID,
                rate => with(c, |_, s| {
                    s.set_rate(rate);
                    result::SUCCESS
                }),
            }),
        ),
        ("GetRate", Some(|c| with(c, |c, s| c.give(0, s.rate())))),
        (
            "SetPropertyConstraints",
            Some(|c| match c.argument(0) as u32 & NO_PITCH_CORRECTION {
                0 => result::FEATURE_UNSUPPORTED,
                _ => result::SUCCESS,
            }),
        ),
        ("GetProperties", Some(|c| c.give(0, NO_PITCH_CORRECTION))),
        (
            "GetCapabilitiesOfRate",
            Some(|c| {
                let known = RATES.contains(&(c.argument(0) as u16));
                c.give(1, if known { NO_PITCH_CORRECTION } else { 0 })
            }),
        ),
        (
            "GetRateRange",
            Some(|c| match c.argument(0) as u8 {
                0 => {
                    let ends = c.give(1, *RATES.start()).max(c.give(2, *RATES.end()));
                    ends.max(c.give(3, 0u16)).max(c.give(4, NO_PITCH_CORRECTION))
                }
                _ => result::PARAMETER_INVALID,
            }),
        ),
    ],
};

static CHANNELS: Interface = Interface {
    id: "MUTESOLO",
    methods: &[
        ("SetChannelMute", None),
        ("GetChannelMute", None),
        ("SetChannelSolo", None),
        ("GetChannelSolo", None),
        ("GetNumChannels", Some(|c| with(c, |c, s| c.give(0, s.channels() as u8)))),
    ],
};

static SEEK: Interface = Interface {
    id: "SEEK",
    methods: &[
        ("SetPosition", Some(|c| with(c, |c, s| s.seek(c.argument(0) as u32, c.argument(1) as u32 == 2)))),
        (
            "SetLoop",
            Some(|c| {
                // Only a whole file repeats.
                if c.argument(1) as u32 != 0 || c.argument(2) as u32 != UNKNOWN {
                    return result::FEATURE_UNSUPPORTED;
                }
                with(c, |c, s| s.set_looping(c.argument(0) as u32 != 0))
            }),
        ),
        (
            "GetLoop",
            Some(|c| {
                with(c, |c, s| {
                    c.give(0, u32::from(s.is_looping())).max(c.give(1, 0u32)).max(c.give(2, UNKNOWN))
                })
            }),
        ),
    ],
};

static PREFETCH: Interface = Interface {
    id: "PREFETCHSTATUS",
    methods: &[
        ("GetPrefetchStatus", Some(|c| c.give(0, SUFFICIENT))),
        ("GetFillLevel", Some(|c| c.give(0, FULL))),
        (
            "RegisterCallback",
            Some(|c| {
                with(c, |c, s| {
                    s.prefetch.lock().callback =
                        Some((c.interface(), c.argument(0), c.argument(1))).filter(|f| f.1 != 0);
                    result::SUCCESS
                })
            }),
        ),
        (
            "SetCallbackEventsMask",
            Some(|c| {
                with(c, |c, s| {
                    s.prefetch.lock().mask = c.argument(0) as u32;
                    result::SUCCESS
                })
            }),
        ),
        ("GetCallbackEventsMask", Some(|c| with(c, |c, s| c.give(0, s.prefetch.lock().mask)))),
        ("SetFillUpdatePeriod", Some(|_| result::SUCCESS)),
        ("GetFillUpdatePeriod", Some(|c| c.give(0, FULL))),
    ],
};

pub(super) static CONFIGURATION: Interface = Interface {
    id: "ANDROIDCONFIGURATION",
    methods: &[
        (
            "SetConfiguration",
            Some(|c| {
                let (Some(key), Ok(value)) = (text(c.argument(0)), user::read::<u32>(c.argument(1))) else {
                    return result::PARAMETER_INVALID;
                };
                if (c.argument(2) as u32) < 4 {
                    return result::PARAMETER_INVALID;
                }
                with(c, |c, s| s.configure(&key, value, c.object.life.lock().realized))
            }),
        ),
        (
            "GetConfiguration",
            Some(|c| {
                let Some(key) = text(c.argument(0)) else { return result::PARAMETER_INVALID };
                with(c, |c, s| {
                    let Some(value) = s.configuration(&key) else { return result::PARAMETER_INVALID };
                    let room = user::read::<u32>(c.argument(1)).unwrap_or(0);
                    let size = c.give(1, 4u32);
                    match (c.argument(2), room) {
                        (0, _) => size,
                        (_, 0..4) => result::BUFFER_INSUFFICIENT,
                        _ => size.max(c.give(2, value)),
                    }
                })
            }),
        ),
        ("AcquireJavaProxy", None),
        ("ReleaseJavaProxy", None),
    ],
};

/// A file that is ready to play at a place of time.
pub(super) fn is_prepared(mode: u32) -> bool {
    matches!(mode, PAUSED | RUNNING)
}
