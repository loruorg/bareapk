//! `android.media.audiofx.AudioEffect`: the equalizer, the bass boost, the loudness enhancer, the virtualizer, the reverbs and
//! the changes of the spectrum. The mixer does the work.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use bareapk_media::mixer::{BANDS, Effects, Room, Settings};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::dynamics::Parameters;
use super::{mixer, new_number};
use crate::raw::nothing;

const CLASS: &str = "android/media/audiofx/AudioEffect";
const EFFECT: &str = "mNativeAudioEffect";

const SUCCESS: i32 = 0;
const BAD_VALUE: i32 = -4;
const INVALID_OPERATION: i32 = -5;

/// Levels are hundredths of a decibel.
const LOWEST: i16 = -1500;
const HIGHEST: i16 = 1500;
/// The most that the bass boost does, in decibels.
const MOST_BASS: f32 = 12.0;
/// The last frequency of each band, in thousandths of Hz. The first one is that behind the band before.
const ENDS: [i32; 5] = [120_000, 460_000, 1_800_000, 7_000_000, 20_000_000];
/// Where the first band begins.
const START: i32 = 30_000;
/// A mix of levels that has no name.
const CUSTOM: i16 = -1;

/// Names and levels in decibels, as the equalizer of the platform has them.
const PRESETS: [(&str, [i16; 5]); 10] = [
    ("Normal", [3, 0, 0, 0, 3]),
    ("Classical", [5, 3, -2, 4, 4]),
    ("Dance", [6, 0, 2, 4, 1]),
    ("Flat", [0, 0, 0, 0, 0]),
    ("Folk", [3, 0, 0, 2, -1]),
    ("Heavy Metal", [4, 1, 9, 3, 0]),
    ("Hip Hop", [5, 3, 0, 1, 3]),
    ("Jazz", [4, 2, -2, 2, 5]),
    ("Pop", [-1, 2, 5, 1, -2]),
    ("Rock", [5, 3, -1, 3, 5]),
];

/// Numbers of the parameters of an `Equalizer`.
mod equalizer {
    pub const BANDS: i32 = 0;
    pub const RANGE: i32 = 1;
    pub const LEVEL: i32 = 2;
    pub const CENTER: i32 = 3;
    pub const ENDS: i32 = 4;
    pub const BAND_OF: i32 = 5;
    pub const PRESET: i32 = 6;
    pub const PRESETS: i32 = 7;
    pub const NAME: i32 = 8;
    pub const ALL: i32 = 9;
}

/// Numbers of the parameters of a `Virtualizer`.
mod virtualizer {
    pub const HAS_STRENGTH: i32 = 0;
    pub const STRENGTH: i32 = 1;
    pub const FORCED: i32 = 3;
    pub const MODE: i32 = 4;
}

/// The parameters of an `EnvironmentalReverb`, by their numbers: the smallest and the largest value, and the bytes of one.
/// Levels are hundredths of a decibel, times are milliseconds, and the others thousandths.
const PLACES: [(i32, i32, usize); 10] = [
    (-9000, 0, 2),
    (-9000, 0, 2),
    (100, 20_000, 4),
    (100, 2000, 2),
    (-9000, 1000, 2),
    (0, 300, 4),
    (-9000, 2000, 2),
    (0, 100, 4),
    (0, 1000, 2),
    (0, 1000, 2),
];
/// Its number for all parameters at once.
const ALL_PLACES: i32 = 10;

/// The rooms of a `PresetReverb`, in the parameters of the other one. The first one has no echoes.
const ROOMS: [[i32; 10]; 7] = [
    [-9000, 0, 1000, 500, -9000, 0, -9000, 0, 1000, 1000],
    [-400, -600, 1100, 830, -400, 5, 500, 10, 1000, 1000],
    [-400, -600, 1300, 830, -1000, 20, -200, 20, 1000, 1000],
    [-400, -600, 1500, 830, -1600, 5, -1000, 40, 1000, 1000],
    [-400, -600, 1800, 700, -1300, 15, -800, 30, 1000, 1000],
    [-400, -600, 1800, 700, -2000, 30, -1400, 60, 1000, 1000],
    [-400, -200, 1300, 900, 0, 2, 0, 10, 1000, 750],
];

/// What the mixer makes of the parameters. `None` when nobody would hear it.
fn room(p: &[i32; 10]) -> Option<Room> {
    let level = |v: i32| 10f32.powf(v as f32 / 2000.0);
    let part = |v: i32| v as f32 / 1000.0;
    let room = Room {
        time: part(p[2]),
        // High tones that enter with less are gone earlier.
        high: part(p[3]) * level(p[1] / 2),
        near: level(p[0] + p[4]),
        near_after: part(p[5]),
        far: level(p[0] + p[6]),
        far_after: part(p[7]),
        size: part(p[9]),
    };
    (room.near > 1e-4 || room.far > 1e-4).then_some(room)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Equalizer {
        levels: [i16; 5],
        preset: i16,
    },
    Bass {
        strength: i16,
    },
    Loudness {
        gain: i32,
    },
    Virtualizer {
        strength: i16,
    },
    Preset {
        room: i16,
    },
    Environment {
        places: [i32; 10],
    },
    /// Its parameters are in [`Part`], because there are many.
    Dynamics,
}

/// The type, a number for this program's effect, and the name.
const KINDS: [(&str, &str, &str, Kind); 7] = [
    (
        "0bed4300-ddd6-11db-8f34-0002a5d5c51b",
        "5b2f6c1e-7f0b-4a0e-9d53-1c6f0b8a4e01",
        "Equalizer",
        Kind::Equalizer { levels: [300, 0, 0, 0, 300], preset: 0 },
    ),
    (
        "0634f220-ddd4-11db-a0fc-0002a5d5c51b",
        "5b2f6c1e-7f0b-4a0e-9d53-1c6f0b8a4e02",
        "Bass Boost",
        Kind::Bass { strength: 0 },
    ),
    (
        "fe3199be-aed0-413f-87bb-11260eb63cf1",
        "5b2f6c1e-7f0b-4a0e-9d53-1c6f0b8a4e03",
        "Loudness Enhancer",
        Kind::Loudness { gain: 0 },
    ),
    (
        "37cc2c00-dddd-11db-8577-0002a5d5c51b",
        "5b2f6c1e-7f0b-4a0e-9d53-1c6f0b8a4e04",
        "Virtualizer",
        Kind::Virtualizer { strength: 0 },
    ),
    (
        "47382d60-ddd8-11db-bf3a-0002a5d5c51b",
        "5b2f6c1e-7f0b-4a0e-9d53-1c6f0b8a4e05",
        "Preset Reverb",
        Kind::Preset { room: 0 },
    ),
    (
        "c2e5d5f0-94bd-4763-9cac-4e234d06839e",
        "5b2f6c1e-7f0b-4a0e-9d53-1c6f0b8a4e06",
        "Environmental Reverb",
        Kind::Environment { places: ROOMS[0] },
    ),
    (
        "7261676f-6d75-7369-6364-28e2fd3ac39e",
        "5b2f6c1e-7f0b-4a0e-9d53-1c6f0b8a4e07",
        "Dynamics Processing",
        Kind::Dynamics,
    ),
];

struct Part {
    kind: Kind,
    enabled: bool,
    /// A reverb without a session has this for the tracks that send it a part of their sound.
    own: Option<Arc<Effects>>,
    dynamics: Parameters,
}

impl Part {
    fn get(&self, name: &[i32]) -> Option<Vec<u8>> {
        if self.kind == Kind::Dynamics { self.dynamics.get(name) } else { self.kind.get(name) }
    }

    fn set(&mut self, name: &[i32], value: &[u8]) -> bool {
        if self.kind == Kind::Dynamics { self.dynamics.set(name, value) } else { self.kind.set(name, value) }
    }
}

/// All effects of an audio session.
struct Rack {
    effects: Arc<Effects>,
    parts: Mutex<HashMap<i32, Part>>,
}

/// Effects that tracks can send a part of their sound to, by their numbers.
#[derive(Default)]
struct Sends(Mutex<HashMap<i32, Weak<Effects>>>);

/// The effect with a number, for a track that sends a part of its sound there.
pub(super) fn send(vm: &Vm, number: i32) -> Option<Arc<Effects>> {
    vm.extension::<Sends>().0.lock().get(&number)?.upgrade()
}

#[derive(Default)]
struct Racks(Mutex<HashMap<i32, Weak<Rack>>>);

/// The Rust side of an `AudioEffect`.
struct Effect {
    rack: Arc<Rack>,
    number: i32,
}

impl Rack {
    fn of(vm: &Vm, session: i32) -> Arc<Rack> {
        let racks = vm.extension::<Racks>();
        let mut all = racks.0.lock();
        all.retain(|_, r| r.strong_count() > 0);
        if let Some(known) = all.get(&session).and_then(Weak::upgrade) {
            return known;
        }
        let rack = Arc::new(Rack { effects: mixer(vm).effects(session), parts: Mutex::default() });
        all.insert(session, Arc::downgrade(&rack));
        rack
    }

    /// Tells the mixer what all effects do together.
    fn mix(&self) {
        let (mut all, mut sides) = (Settings::default(), None);
        for Part { kind, enabled, own, dynamics } in self.parts.lock().values() {
            if let Some(own) = own {
                let room = kind.room().filter(|_| *enabled);
                own.set(Settings { room, only_echoes: true, ..Settings::default() });
                continue;
            }
            match kind {
                _ if !enabled => (),
                Kind::Equalizer { levels, .. } => {
                    all.bands.iter_mut().zip(levels).for_each(|(b, l)| *b += f32::from(*l) / 100.0);
                }
                Kind::Bass { strength } => all.bass += f32::from(*strength) / 1000.0 * MOST_BASS,
                Kind::Loudness { gain } => all.gain += *gain as f32 / 100.0,
                Kind::Virtualizer { strength } => all.wide = f32::from(*strength) / 1000.0,
                Kind::Preset { .. } | Kind::Environment { .. } => all.room = kind.room().or(all.room),
                Kind::Dynamics => sides = Some(dynamics.sides()),
            }
        }
        self.effects.set(all);
        self.effects.set_dynamics(sides);
    }
}

impl Drop for Effect {
    fn drop(&mut self) {
        self.rack.parts.lock().remove(&self.number);
        self.rack.mix();
    }
}

/// A list of numbers of 16 or 32 bits as Java code has it in an array.
fn shorts(all: &[i16]) -> Vec<u8> {
    all.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

fn ints(all: &[i32]) -> Vec<u8> {
    all.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

/// The band of the equalizer that a number names.
fn band(number: Option<&i32>) -> Option<usize> {
    number.and_then(|n| usize::try_from(*n).ok()).filter(|n| *n < BANDS.len())
}

impl Kind {
    fn is_reverb(&self) -> bool {
        matches!(self, Kind::Preset { .. } | Kind::Environment { .. })
    }

    /// The room of a reverb.
    fn room(&self) -> Option<Room> {
        match self {
            Kind::Preset { room: n } => ROOMS.get(usize::try_from(*n).ok()?).and_then(room),
            Kind::Environment { places } => room(places),
            _ => None,
        }
    }

    /// The value of a parameter. `None` when there is no such one.
    fn get(&self, name: &[i32]) -> Option<Vec<u8>> {
        let (first, rest) = name.split_first()?;
        Some(match self {
            Kind::Equalizer { levels, preset } => match *first {
                equalizer::BANDS => shorts(&[BANDS.len() as i16]),
                equalizer::RANGE => shorts(&[LOWEST, HIGHEST]),
                equalizer::LEVEL => shorts(&[levels[band(rest.first())?]]),
                equalizer::CENTER => ints(&[(BANDS[band(rest.first())?] * 1000.0) as i32]),
                equalizer::ENDS => {
                    let n = band(rest.first())?;
                    ints(&[if n == 0 { START } else { ENDS[n - 1] + 1 }, ENDS[n]])
                }
                equalizer::BAND_OF => {
                    let found = ENDS.iter().position(|e| rest.first().is_some_and(|f| f <= e));
                    shorts(&[found.unwrap_or(ENDS.len() - 1) as i16])
                }
                equalizer::PRESET => shorts(&[*preset]),
                equalizer::PRESETS => shorts(&[PRESETS.len() as i16]),
                equalizer::NAME => {
                    let n = rest.first().and_then(|n| usize::try_from(*n).ok())?;
                    [PRESETS.get(n)?.0.as_bytes(), &[0]].concat()
                }
                equalizer::ALL => shorts(&[&[*preset, BANDS.len() as i16], &levels[..]].concat()),
                _ => return None,
            },
            // Whether the strength can be set, and the strength.
            Kind::Bass { strength } => match *first {
                0 => ints(&[1]),
                1 => shorts(&[*strength]),
                _ => return None,
            },
            Kind::Loudness { gain } => match *first {
                0 => ints(&[*gain]),
                _ => return None,
            },
            Kind::Virtualizer { strength } => match *first {
                virtualizer::HAS_STRENGTH => ints(&[1]),
                virtualizer::STRENGTH => shorts(&[*strength]),
                // It imitates no loudspeakers around the listener.
                virtualizer::MODE => ints(&[0]),
                _ => return None,
            },
            Kind::Preset { room } => match *first {
                0 => shorts(&[*room]),
                _ => return None,
            },
            Kind::Dynamics => return None,
            Kind::Environment { places } => {
                let value = |(v, place): (&i32, &(i32, i32, usize))| v.to_ne_bytes()[..place.2].to_vec();
                match *first {
                    ALL_PLACES => places.iter().zip(&PLACES).flat_map(value).collect(),
                    n => {
                        let n = usize::try_from(n).ok().filter(|n| *n < PLACES.len())?;
                        value((&places[n], &PLACES[n]))
                    }
                }
            }
        })
    }

    /// Sets a parameter. False when the name or the value is wrong.
    fn set(&mut self, name: &[i32], value: &[u8]) -> bool {
        let numbers: Vec<i16> = value.as_chunks().0.iter().map(|b| i16::from_ne_bytes(*b)).collect();
        let whole = value.first_chunk().map(|b| i32::from_ne_bytes(*b));
        let is_level = |l: &i16| (LOWEST..=HIGHEST).contains(l);
        match (self, name.first(), &numbers[..]) {
            (Kind::Equalizer { levels, preset }, Some(&equalizer::LEVEL), [level, ..]) if is_level(level) => {
                let Some(n) = band(name.get(1)) else { return false };
                (levels[n], *preset) = (*level, CUSTOM);
                true
            }
            (Kind::Equalizer { levels, preset }, Some(&equalizer::PRESET), [n, ..]) => {
                let Some((_, new)) = usize::try_from(*n).ok().and_then(|n| PRESETS.get(n)) else {
                    return false;
                };
                (*levels, *preset) = (new.map(|l| l * 100), *n);
                true
            }
            (Kind::Equalizer { levels, preset }, Some(&equalizer::ALL), [n, count, rest @ ..]) => {
                if let Some((_, new)) = usize::try_from(*n).ok().and_then(|n| PRESETS.get(n)) {
                    (*levels, *preset) = (new.map(|l| l * 100), *n);
                    return true;
                }
                let Some(new) = rest.first_chunk::<5>() else { return false };
                if *count as usize != BANDS.len() || !new.iter().all(is_level) {
                    return false;
                }
                (*levels, *preset) = (*new, CUSTOM);
                true
            }
            (Kind::Bass { strength }, Some(1), [new, ..]) if (0..=1000).contains(new) => {
                *strength = *new;
                true
            }
            (Kind::Loudness { gain }, Some(0), _) if whole.is_some() => {
                *gain = whole.unwrap_or_default().max(0);
                true
            }
            (Kind::Virtualizer { strength }, Some(&virtualizer::STRENGTH), [new, ..])
                if (0..=1000).contains(new) =>
            {
                *strength = *new;
                true
            }
            // Zero lets the effect choose the device, and others cannot be forced.
            (Kind::Virtualizer { .. }, Some(&virtualizer::FORCED), _) => whole == Some(0),
            (Kind::Preset { room }, Some(0), [new, ..]) if (0..ROOMS.len() as i16).contains(new) => {
                *room = *new;
                true
            }
            (Kind::Environment { places }, Some(&n), _) => {
                let wanted = match usize::try_from(n) {
                    Ok(10) => 0..PLACES.len(),
                    Ok(n) if n < PLACES.len() => n..n + 1,
                    _ => return false,
                };
                let (mut new, mut rest) = (*places, value);
                for n in wanted {
                    let (least, most, size) = PLACES[n];
                    let Some((bytes, more)) = rest.split_at_checked(size) else { return false };
                    rest = more;
                    new[n] = match *bytes {
                        [a, b] => i16::from_ne_bytes([a, b]).into(),
                        [a, b, c, d] => i32::from_ne_bytes([a, b, c, d]),
                        _ => return false,
                    };
                    if !(least..=most).contains(&new[n]) {
                        return false;
                    }
                }
                *places = new;
                true
            }
            _ => false,
        }
    }
}

fn effect(env: &Env, this: Ref) -> Result<Peer<Effect>, Thrown> {
    let raw = env.field::<i64>(this, EFFECT)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the AudioEffect was released"))
}

fn descriptor(env: &Env, n: usize, is_send: bool) -> Result<Ref, Thrown> {
    let (kind, own, name, _) = KINDS[n];
    let is_named = crate::session::session(env).device.phone().is_named();
    let maker = if is_named { "The Android Open Source Project" } else { "BareAPK" };
    let texts = [kind, own, if is_send { "Auxiliary" } else { "Insert" }, name, maker];
    let object = env.new_object("android/media/audiofx/AudioEffect$Descriptor", "()V", ())?;
    for (field, text) in ["type", "uuid"].iter().zip(texts) {
        let id = env.call_static::<Ref>(
            "java/util/UUID",
            "fromString",
            "(Ljava/lang/String;)Ljava/util/UUID;",
            (env.new_string(text)?,),
        )?;
        env.set_field(object, field, id)?;
    }
    for (field, text) in ["connectMode", "name", "implementor"].iter().zip(&texts[2..]) {
        env.set_field(object, field, env.new_string(text)?)?;
    }
    Ok(object)
}

#[allow(clippy::too_many_arguments)] // Java code gives them all.
fn set_up(
    env: &Env,
    this: Ref,
    _weak: Ref,
    kind: String,
    own: String,
    _priority: i32,
    session: i32,
    _device: i32,
    _address: Ref,
    ids: Ref,
    descriptors: Ref,
    _source: Ref,
    probe: bool,
) -> Result<i32, Thrown> {
    let found = KINDS.iter().position(|k| k.0 == kind || k.1 == own);
    let Some(n) = found else {
        env.vm().note_missing(&format!("the audio effect {kind}"));
        return Ok(BAD_VALUE);
    };
    // Without a session, a reverb is for the tracks that ask for it. The other effects change all sound then.
    let is_send = session == 0 && KINDS[n].3.is_reverb();
    let number = new_number(env.vm());
    if !ids.is_null() {
        env.elements::<i32>(ids)?.set(0, number);
    }
    if !descriptors.is_null() {
        env.elements::<Ref>(descriptors)?.set(0, descriptor(env, n, is_send)?);
    }
    if !probe {
        let rack = Rack::of(env.vm(), session);
        let own = is_send.then(Arc::<Effects>::default);
        if let Some(own) = &own {
            let sends = env.vm().extension::<Sends>();
            let mut all = sends.0.lock();
            all.retain(|_, e| e.strong_count() > 0);
            all.insert(number, Arc::downgrade(own));
        }
        rack.parts
            .lock()
            .insert(number, Part { kind: KINDS[n].3, enabled: false, own, dynamics: Parameters::default() });
        rack.mix();
        env.set_field(this, EFFECT, Peer::new(env, Effect { rack, number }).raw())?;
    }
    Ok(SUCCESS)
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, EFFECT)?;
    if let Some(e) = Peer::<Effect>::from_raw(env, raw) {
        env.set_field(this, EFFECT, 0i64)?;
        e.free();
    }
    Ok(())
}

/// The numbers that name a parameter.
fn name(env: &Env, size: i32, array: Ref) -> Result<Vec<i32>, Thrown> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let bytes: Vec<i8> = env.read_array(array)?;
    let bytes: &[u8] = bytemuck::cast_slice(&bytes);
    let bytes = &bytes[..bytes.len().min(size.max(0) as usize)];
    Ok(bytes.as_chunks().0.iter().map(|b| i32::from_ne_bytes(*b)).collect())
}

fn set(env: &Env, this: Ref, size: i32, key: Ref, count: i32, value: Ref) -> Result<i32, Thrown> {
    let (e, key) = (effect(env, this)?, name(env, size, key)?);
    if value.is_null() {
        return Ok(BAD_VALUE);
    }
    let value: Vec<i8> = env.read_array(value)?;
    let value = &value[..value.len().min(count.max(0) as usize)];
    let done =
        e.rack.parts.lock().get_mut(&e.number).is_some_and(|p| p.set(&key, bytemuck::cast_slice(value)));
    e.rack.mix();
    Ok(if done { SUCCESS } else { BAD_VALUE })
}

fn get(env: &Env, this: Ref, size: i32, key: Ref, count: i32, value: Ref) -> Result<i32, Thrown> {
    let (e, key) = (effect(env, this)?, name(env, size, key)?);
    let found = e.rack.parts.lock().get(&e.number).and_then(|p| p.get(&key));
    let Some(found) = found.filter(|_| !value.is_null()) else { return Ok(BAD_VALUE) };
    let out = env.elements::<i8>(value)?;
    let count = found.len().min(count.max(0) as usize).min(out.len());
    out.write(0, bytemuck::cast_slice(&found[..count]));
    Ok(count as i32)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method(
            "native_setup",
            "(Ljava/lang/Object;Ljava/lang/String;Ljava/lang/String;IIILjava/lang/String;[I[Ljava/lang/Object;\
             Landroid/os/Parcel;Z)I",
            set_up,
        )
        .method("native_finalize", "()V", release)
        .method("native_release", "()V", release)
        .method("native_setEnabled", "(Z)I", |env: &Env, this: Ref, on: bool| {
            let e = effect(env, this)?;
            if let Some(part) = e.rack.parts.lock().get_mut(&e.number) {
                part.enabled = on;
            }
            e.rack.mix();
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_getEnabled", "()Z", |env: &Env, this: Ref| {
            let e = effect(env, this)?;
            Ok::<_, Thrown>(e.rack.parts.lock().get(&e.number).is_some_and(|p| p.enabled))
        })
        // Apps cannot take an effect away from each other here.
        .method("native_hasControl", "()Z", |_: &Env, _: Ref| true)
        .method("native_setParameter", "(I[BI[B)I", set)
        .method("native_getParameter", "(I[BI[B)I", get)
        .method("native_command", "(II[BI[B)I", |env: &Env, _: Ref, code: i32, _: i32, _: Ref, _: i32, _: Ref| {
            env.vm().note_missing(&format!("the command {code} of AudioEffect"));
            INVALID_OPERATION
        })
        .method("native_query_effects", "()[Ljava/lang/Object;", |env: &Env| {
            let refs = env.ref_vec();
            for (n, kind) in KINDS.iter().enumerate() {
                refs.push(descriptor(env, n, kind.3.is_reverb())?);
            }
            refs.to_array(env.find_class("android/media/audiofx/AudioEffect$Descriptor")?)
        })
        // The microphone has no effects.
        .method("native_query_pre_processing", "(I)[Ljava/lang/Object;", |env: &Env, _session: i32| {
            env.ref_vec().to_array(env.find_class("android/media/audiofx/AudioEffect$Descriptor")?)
        });
    nothing(reg, CLASS, &[("native_init", "()V")]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_equalizer_has_levels_and_presets() {
        let mut e = KINDS[0].3;
        assert_eq!(e.get(&[equalizer::BANDS]), Some(shorts(&[5])));
        assert_eq!(e.get(&[equalizer::CENTER, 2]), Some(ints(&[910_000])));
        assert_eq!(e.get(&[equalizer::ENDS, 1]), Some(ints(&[120_001, 460_000])));
        assert_eq!(e.get(&[equalizer::BAND_OF, 500_000]), Some(shorts(&[2])));
        assert_eq!(e.get(&[equalizer::NAME, 9]).as_deref(), Some(&b"Rock\0"[..]));
        assert!(e.set(&[equalizer::LEVEL, 1], &shorts(&[-700])));
        assert_eq!(e.get(&[equalizer::ALL]), Some(shorts(&[-1, 5, 300, -700, 0, 0, 300])));
        assert!(
            !e.set(&[equalizer::LEVEL, 1], &shorts(&[1600])) && !e.set(&[equalizer::LEVEL, 5], &shorts(&[0]))
        );
        assert!(e.set(&[equalizer::PRESET], &shorts(&[5])));
        assert_eq!(e.get(&[equalizer::LEVEL, 2]), Some(shorts(&[900])));
        assert!(!e.set(&[equalizer::PRESET], &shorts(&[10])));
        assert!(e.set(&[equalizer::ALL], &shorts(&[-1, 5, 1, 2, 3, 4, 5])));
        assert_eq!(e, Kind::Equalizer { levels: [1, 2, 3, 4, 5], preset: CUSTOM });
    }

    #[test]
    fn strength_and_gain_have_limits() {
        let mut bass = KINDS[1].3;
        assert!(bass.set(&[1], &shorts(&[1000])) && !bass.set(&[1], &shorts(&[1001])));
        let mut loud = KINDS[2].3;
        assert!(loud.set(&[0], &ints(&[500])) && !loud.set(&[0], &[1]));
        assert_eq!(loud.get(&[0]), Some(ints(&[500])));
        let mut wide = KINDS[3].3;
        assert!(wide.set(&[virtualizer::STRENGTH], &shorts(&[700])));
        assert!(
            wide.set(&[virtualizer::FORCED], &ints(&[0])) && !wide.set(&[virtualizer::FORCED], &ints(&[2]))
        );
        assert_eq!(wide.get(&[2, 3, 2]), None);
    }

    #[test]
    fn a_reverb_has_a_room() {
        let mut preset = KINDS[4].3;
        assert_eq!(preset.room(), None);
        assert!(preset.set(&[0], &shorts(&[5])) && !preset.set(&[0], &shorts(&[7])));
        assert!(preset.room().is_some_and(|r| r.time == 1.8 && r.near < r.far));
        let mut own = KINDS[5].3;
        assert_eq!(own.room(), None);
        assert_eq!(own.get(&[ALL_PLACES]).map(|b| b.len()), Some(26));
        let large =
            own.set(&[2], &ints(&[5000])) && own.set(&[0], &shorts(&[-100])) && own.set(&[6], &shorts(&[0]));
        assert!(
            large && !own.set(&[2], &ints(&[50])) && !own.set(&[2], &[1]) && !own.set(&[11], &ints(&[0]))
        );
        assert_eq!((own.get(&[2]), own.get(&[0])), (Some(ints(&[5000])), Some(shorts(&[-100]))));
        let all = own.get(&[ALL_PLACES]).unwrap();
        let mut other = KINDS[5].3;
        assert!(other.set(&[ALL_PLACES], &all));
        assert_eq!(other, own);
    }
}
