//! `android.media.audiofx.Visualizer`: the last sound of an audio session as a wave and as frequencies.

use std::f32::consts::PI;
use std::sync::Arc;
use std::time::Duration;

use bareapk_media::mixer::{Effects, RATE};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::{Condvar, Mutex};

use super::events::Listener;
use super::{mixer, new_number};
use crate::raw::nothing;

const CLASS: &str = "android/media/audiofx/Visualizer";
const PEER: &str = "mNativeVisualizer";

const SUCCESS: i32 = 0;
const BAD_VALUE: i32 = -4;
/// Sizes of a wave, which are powers of two.
const SIZES: [i32; 2] = [128, 1024];
/// Captures in a second at most, in thousandths.
const MOST: i32 = 20_000;
/// The wave gets as loud as it can be.
const NORMALIZED: i32 = 0;
/// Events with a wave and with frequencies.
const WAVE: i32 = 0;
const FREQUENCIES: i32 = 1;
/// The level of silence, in hundredths of a decibel.
const SILENCE: i32 = -9600;

struct State {
    enabled: bool,
    size: usize,
    scaling: i32,
    measures: i32,
    /// Captures in a second in thousandths, and whether the app wants waves and frequencies.
    wishes: (i32, bool, bool),
    /// A thread brings captures to the app.
    runs: bool,
    released: bool,
}

struct Visualizer {
    effects: Arc<Effects>,
    listener: Listener,
    state: Mutex<State>,
    changed: Condvar,
}

type V = Owner;

/// The part of the Java object. Its thread ends with it, also when the runtime goes without `release`.
struct Owner(Arc<Visualizer>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.change(|s| (s.enabled, s.released) = (false, true));
    }
}

/// A wave as bytes around 128.
fn wave(sound: &[f32], scaling: i32) -> Vec<u8> {
    let loudest = sound.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    // Very quiet sound stays quiet, so that noise does not fill the screen.
    let gain = if scaling == NORMALIZED && loudest > 0.0 { (1.0 / loudest).min(16.0) } else { 1.0 };
    sound.iter().map(|v| ((v * gain * 127.0).round().clamp(-128.0, 127.0) as i32 + 128) as u8).collect()
}

/// The frequencies of a wave: the steady part, the highest frequency, and then a pair of numbers for each one between them.
fn frequencies(wave: &[u8]) -> Vec<u8> {
    let count = wave.len();
    let mut all: Vec<[f32; 2]> = vec![[0.0; 2]; count];
    let bits = count.trailing_zeros();
    for (n, v) in wave.iter().enumerate() {
        all[n.reverse_bits() >> (usize::BITS - bits)] = [f32::from(*v) - 128.0, 0.0];
    }
    let mut half = 1;
    while half < count {
        for start in (0..count).step_by(2 * half) {
            for k in 0..half {
                let (sin, cos) = (-PI * k as f32 / half as f32).sin_cos();
                let ([a, b], [c, d]) = (all[start + k], all[start + k + half]);
                let (re, im) = (c * cos - d * sin, c * sin + d * cos);
                all[start + k] = [a + re, b + im];
                all[start + k + half] = [a - re, b - im];
            }
        }
        half *= 2;
    }
    // The platform raises quiet parts, and halves what is too large for a byte until it fits.
    let byte = |v: f32| {
        let mut v = (v * 8.0 / count as f32) as i32;
        while !(-128..=127).contains(&v) {
            v >>= 1;
        }
        v as i8 as u8
    };
    let mut out = vec![byte(all[0][0]), byte(all[count / 2][0])];
    out.extend(all[1..count / 2].iter().flat_map(|[re, im]| [byte(*re), byte(*im)]));
    out
}

/// The loudest sample and the power, in hundredths of a decibel.
fn levels(sound: &[f32]) -> (i32, i32) {
    let level = |v: f32| if v > 0.0 { ((2000.0 * v.log10()) as i32).max(SILENCE) } else { SILENCE };
    let power = sound.iter().map(|v| v * v).sum::<f32>() / sound.len().max(1) as f32;
    (level(sound.iter().fold(0.0f32, |a, v| a.max(v.abs()))), level(power.sqrt()))
}

impl Visualizer {
    fn capture(&self) -> Vec<u8> {
        let (size, scaling) = {
            let s = self.state.lock();
            (s.size, s.scaling)
        };
        wave(&self.effects.last(size), scaling)
    }

    /// Brings captures to the app as long as it wants them.
    fn run(&self) {
        let mut s = self.state.lock();
        loop {
            let (rate, waves, spectra) = s.wishes;
            if s.released || !s.enabled || rate <= 0 {
                s.runs = false;
                return;
            }
            let pause = Duration::from_micros(1_000_000_000 / rate as u64);
            if self.changed.wait_for(&mut s, pause).timed_out() {
                drop(s);
                let wave = self.capture();
                if spectra {
                    self.listener.tell_bytes(FREQUENCIES, RATE as i32 * 1000, frequencies(&wave));
                }
                if waves {
                    self.listener.tell_bytes(WAVE, RATE as i32 * 1000, wave);
                }
                s = self.state.lock();
            }
        }
    }

    fn change(self: &Arc<Self>, f: impl FnOnce(&mut State)) {
        let mut s = self.state.lock();
        let before = s.enabled;
        f(&mut s);
        if s.enabled != before {
            self.effects.watch(s.enabled);
        }
        let own = self.clone();
        if s.enabled && s.wishes.0 > 0 && !s.runs {
            // Without the thread the app gets no captures, but it can still ask for them.
            s.runs = std::thread::Builder::new().name("visualizer".into()).spawn(move || own.run()).is_ok();
        }
        drop(s);
        self.changed.notify_all();
    }
}

fn visualizer(env: &Env, this: Ref) -> Result<Arc<Visualizer>, Thrown> {
    let raw = env.field::<i64>(this, PEER)?;
    let peer = Peer::<V>::from_raw(env, raw);
    peer.map(|p| p.0.clone()).ok_or_else(|| env.throw_state("the Visualizer was released"))
}

fn set_up(env: &Env, this: Ref, weak: Ref, session: i32, ids: Ref, _source: Ref) -> Result<i32, Thrown> {
    let state = State {
        enabled: false,
        size: SIZES[1] as usize,
        scaling: NORMALIZED,
        measures: 0,
        wishes: (0, false, false),
        runs: false,
        released: false,
    };
    let v = Visualizer {
        effects: mixer(env.vm()).effects(session),
        listener: Listener::new(env, CLASS, weak),
        state: Mutex::new(state),
        changed: Condvar::new(),
    };
    if !ids.is_null() {
        env.elements::<i32>(ids)?.set(0, new_number(env.vm()));
    }
    env.set_field(this, PEER, Peer::new(env, Owner(Arc::new(v))).raw())?;
    Ok(SUCCESS)
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, PEER)?;
    if let Some(v) = Peer::<V>::from_raw(env, raw) {
        env.set_field(this, PEER, 0i64)?;
        v.free();
    }
    Ok(())
}

/// Writes a capture into the array of the app.
fn give(env: &Env, array: Ref, bytes: &[u8]) -> Result<i32, Thrown> {
    if array.is_null() {
        return Ok(BAD_VALUE);
    }
    let all = env.elements::<i8>(array)?;
    if all.len() < bytes.len() {
        return Ok(BAD_VALUE);
    }
    all.write(0, bytemuck::cast_slice(bytes));
    Ok(SUCCESS)
}

fn measure(env: &Env, this: Ref, out: Ref) -> Result<i32, Thrown> {
    if out.is_null() {
        return Ok(BAD_VALUE);
    }
    let v = visualizer(env, this)?;
    let (peak, power) = levels(&v.effects.last(1024));
    env.set_field(out, "mPeak", peak)?;
    env.set_field(out, "mRms", power)?;
    Ok(SUCCESS)
}

/// A method that changes a number.
fn set(env: &Env, this: Ref, f: impl FnOnce(&mut State)) -> Result<i32, Thrown> {
    visualizer(env, this)?.change(f);
    Ok(SUCCESS)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("native_setup", "(Ljava/lang/Object;I[ILandroid/os/Parcel;)I", set_up)
        .method("native_finalize", "()V", release)
        .method("native_release", "()V", release)
        .method("native_setEnabled", "(Z)I", |env: &Env, this: Ref, on: bool| {
            set(env, this, |s| s.enabled = on)
        })
        .method("native_getEnabled", "()Z", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(visualizer(env, this)?.state.lock().enabled)
        })
        .method("getCaptureSizeRange", "()[I", |env: &Env| env.new_array_from(&SIZES))
        .method("getMaxCaptureRate", "()I", |_: &Env| MOST)
        .method("native_setCaptureSize", "(I)I", |env: &Env, this: Ref, size: i32| {
            if !(SIZES[0]..=SIZES[1]).contains(&size) || size.count_ones() != 1 {
                return Ok(BAD_VALUE);
            }
            set(env, this, |s| s.size = size as usize)
        })
        .method("native_getCaptureSize", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(visualizer(env, this)?.state.lock().size as i32)
        })
        .method("native_setScalingMode", "(I)I", |env: &Env, this: Ref, mode: i32| {
            set(env, this, |s| s.scaling = mode)
        })
        .method("native_getScalingMode", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(visualizer(env, this)?.state.lock().scaling)
        })
        .method("native_setMeasurementMode", "(I)I", |env: &Env, this: Ref, mode: i32| {
            set(env, this, |s| s.measures = mode)
        })
        .method("native_getMeasurementMode", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(visualizer(env, this)?.state.lock().measures)
        })
        .method("native_getSamplingRate", "()I", |_: &Env, _: Ref| RATE as i32 * 1000)
        .method("native_getWaveForm", "([B)I", |env: &Env, this: Ref, out: Ref| {
            give(env, out, &visualizer(env, this)?.capture())
        })
        .method("native_getFft", "([B)I", |env: &Env, this: Ref, out: Ref| {
            give(env, out, &frequencies(&visualizer(env, this)?.capture()))
        })
        .method("native_getPeakRms", "(Landroid/media/audiofx/Visualizer$MeasurementPeakRms;)I", measure)
        .method(
            "native_setPeriodicCapture",
            "(IZZ)I",
            |env: &Env, this: Ref, rate: i32, waves: bool, spectra: bool| {
                if !(0..=MOST).contains(&rate) {
                    return Ok(BAD_VALUE);
                }
                let rate = if waves || spectra { rate } else { 0 };
                set(env, this, |s| s.wishes = (rate, waves, spectra))
            },
        );
    nothing(reg, CLASS, &[("native_init", "()V")]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_has_one_frequency() {
        // 16 waves in 256 samples, with half of the loudness.
        let sound: Vec<f32> = (0..256).map(|n| 0.5 * (2.0 * PI * n as f32 / 16.0).cos()).collect();
        let as_played = wave(&sound, 1);
        assert_eq!((as_played[0], as_played[8], as_played[4]), (192, 64, 128));
        assert_eq!(wave(&sound, NORMALIZED)[0], 255);
        let all = frequencies(&wave(&sound, NORMALIZED));
        assert_eq!(all.len(), 256);
        let size = |k: usize| i32::from(all[2 * k] as i8).abs() + i32::from(all[2 * k + 1] as i8).abs();
        assert!(size(16) > 60, "{}", size(16));
        assert!((1..128).filter(|k| *k != 16).all(|k| size(k) < 3));
        assert_eq!(levels(&sound).0, -602);
        assert_eq!(levels(&[0.0; 8]), (SILENCE, SILENCE));
    }
}
