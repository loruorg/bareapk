//! `android.media.audiofx.AudioEffect`: the equalizer, the bass boost and the loudness enhancer. The mixer does the work.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use bareapk_media::mixer::{BANDS, Effects, Settings};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Equalizer { levels: [i16; 5], preset: i16 },
    Bass { strength: i16 },
    Loudness { gain: i32 },
}

/// The type, a number for this program's effect, and the name.
const KINDS: [(&str, &str, &str, Kind); 3] = [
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
];

/// All effects of an audio session.
struct Rack {
    effects: Arc<Effects>,
    parts: Mutex<HashMap<i32, (Kind, bool)>>,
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
        let mut all = Settings::default();
        for (kind, enabled) in self.parts.lock().values() {
            match kind {
                _ if !enabled => (),
                Kind::Equalizer { levels, .. } => {
                    all.bands.iter_mut().zip(levels).for_each(|(b, l)| *b += f32::from(*l) / 100.0);
                }
                Kind::Bass { strength } => all.bass += f32::from(*strength) / 1000.0 * MOST_BASS,
                Kind::Loudness { gain } => all.gain += *gain as f32 / 100.0,
            }
        }
        self.effects.set(all);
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
            _ => false,
        }
    }
}

fn effect(env: &Env, this: Ref) -> Result<Peer<Effect>, Thrown> {
    let raw = env.field::<i64>(this, EFFECT)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the AudioEffect was released"))
}

fn descriptor(env: &Env, n: usize) -> Result<Ref, Thrown> {
    let (kind, own, name, _) = KINDS[n];
    let texts = [kind, own, "Insert", name, "BareAPK"];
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
    let number = new_number(env.vm());
    if !ids.is_null() {
        env.elements::<i32>(ids)?.set(0, number);
    }
    if !descriptors.is_null() {
        env.elements::<Ref>(descriptors)?.set(0, descriptor(env, n)?);
    }
    if !probe {
        let rack = Rack::of(env.vm(), session);
        rack.parts.lock().insert(number, (KINDS[n].3, false));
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
        e.rack.parts.lock().get_mut(&e.number).is_some_and(|p| p.0.set(&key, bytemuck::cast_slice(value)));
    e.rack.mix();
    Ok(if done { SUCCESS } else { BAD_VALUE })
}

fn get(env: &Env, this: Ref, size: i32, key: Ref, count: i32, value: Ref) -> Result<i32, Thrown> {
    let (e, key) = (effect(env, this)?, name(env, size, key)?);
    let found = e.rack.parts.lock().get(&e.number).and_then(|p| p.0.get(&key));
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
                part.1 = on;
            }
            e.rack.mix();
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_getEnabled", "()Z", |env: &Env, this: Ref| {
            let e = effect(env, this)?;
            Ok::<_, Thrown>(e.rack.parts.lock().get(&e.number).is_some_and(|p| p.1))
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
            for n in 0..KINDS.len() {
                refs.push(descriptor(env, n)?);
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
    }
}
