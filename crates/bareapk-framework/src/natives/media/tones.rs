//! `android.media.ToneGenerator`: the tones of telephones, made from sine waves.

use std::sync::Arc;

use bareapk_media::mixer::{Format, Options, Track};
use bareapk_media::pcm::{Sample, places_for};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::mixer;

const CONTEXT: &str = "mNativeContext";
/// Samples in a second. The highest tone has 1800 Hz.
const RATE: u32 = 16_000;
/// Milliseconds in which a tone gets loud and quiet, so that it does not crack.
const EDGE: u32 = 5;
/// A tone without an end repeats this many milliseconds, in which each whole frequency fits.
const SECOND: u32 = 1000;
/// The longest sound that is made at once, in milliseconds.
const MOST: u32 = 60_000;

/// A part of a tone: milliseconds, and the frequencies in it. Silence has none.
type Part = (u32, &'static [u16]);

/// A tone: its parts, and how often they come. 0 stands for no end.
type Tone = (&'static [Part], u32);

/// The tones by their numbers in `ToneGenerator`, with the values of its European tables.
fn tone(number: i32) -> Option<Tone> {
    /// Rows and columns of the keys of a telephone.
    const KEYS: [&[Part]; 16] = [
        &[(SECOND, &[1336, 941])],
        &[(SECOND, &[1209, 697])],
        &[(SECOND, &[1336, 697])],
        &[(SECOND, &[1477, 697])],
        &[(SECOND, &[1209, 770])],
        &[(SECOND, &[1336, 770])],
        &[(SECOND, &[1477, 770])],
        &[(SECOND, &[1209, 852])],
        &[(SECOND, &[1336, 852])],
        &[(SECOND, &[1477, 852])],
        &[(SECOND, &[1209, 941])],
        &[(SECOND, &[1477, 941])],
        &[(SECOND, &[1633, 697])],
        &[(SECOND, &[1633, 770])],
        &[(SECOND, &[1633, 852])],
        &[(SECOND, &[1633, 941])],
    ];
    if let Some(key) = usize::try_from(number).ok().and_then(|n| KEYS.get(n)) {
        return Some((key, 0));
    }
    Some(match number {
        // Dial, busy, congestion, acknowledged, not available, error, call waiting, ringing.
        16 => (&[(SECOND, &[425])], 0),
        17 => (&[(500, &[425]), (500, &[])], 0),
        18 => (&[(200, &[425]), (200, &[])], 0),
        19 => (&[(200, &[425])], 1),
        20 => (&[(200, &[425]), (200, &[])], 3),
        21 => (&[(330, &[950]), (330, &[1400]), (330, &[1800]), (1000, &[])], 0),
        22 => (&[(200, &[425]), (600, &[]), (200, &[425]), (3000, &[])], 0),
        23 => (&[(1000, &[425]), (4000, &[])], 0),
        // The beeps for apps: beep, yes, no, prompt, double beep.
        24 => (&[(35, &[400, 1200])], 1),
        25 => (&[(100, &[1200]), (100, &[])], 2),
        26 => (&[(400, &[300, 400, 500])], 1),
        27 => (&[(200, &[400, 1200])], 1),
        28 => (&[(35, &[400, 1200]), (200, &[]), (35, &[400, 1200])], 1),
        // Of the American tables: intercept, confirm, pip, guard, two short alerts.
        30 => (&[(250, &[440]), (250, &[620])], 0),
        41 => (&[(100, &[350, 440]), (100, &[])], 3),
        44 => (&[(100, &[480]), (100, &[])], 4),
        93 => (&[(125, &[1319]), (125, &[])], 3),
        96 => (&[(200, &[1150])], 1),
        97 => (&[(100, &[1150]), (100, &[])], 2),
        _ => return None,
    })
}

fn frames(millis: u32) -> usize {
    (u64::from(millis) * u64::from(RATE) / 1000) as usize
}

/// The samples of a tone for a time, or for as long as it wants. The second value says that it repeats without an end.
fn samples((parts, turns): Tone, millis: Option<u32>) -> (Vec<i16>, bool) {
    let once: u32 = parts.iter().map(|(ms, _)| ms).sum();
    let own = (turns > 0).then(|| once * turns);
    let length = match (own, millis) {
        (Some(own), Some(ms)) => own.min(ms),
        (Some(own), None) => own,
        (None, Some(ms)) => ms.min(MOST),
        (None, None) => once,
    };
    let endless = own.is_none() && millis.is_none();
    // A single part goes on through all turns, so it has only two edges.
    let whole = parts.len() == 1 && turns == 0;
    let (total, edge) = (frames(length), frames(EDGE));
    let mut out = Vec::with_capacity(total);
    while out.len() < total {
        for (ms, pitches) in parts {
            let start = out.len();
            let count = if whole { total } else { frames(*ms) }.min(total - start);
            for n in 0..count {
                let time = n as f32 / RATE as f32;
                let wave: f32 =
                    pitches.iter().map(|p| (f32::from(*p) * std::f32::consts::TAU * time).sin()).sum();
                let near = if whole && endless { edge } else { n.min(count - n) };
                let loud = (near as f32 / edge as f32).min(1.0) * 0.9 / pitches.len().max(1) as f32;
                out.push((wave * loud * f32::from(i16::MAX)) as i16);
            }
            if out.len() >= total {
                break;
            }
        }
    }
    (out, endless)
}

struct Generator {
    group: usize,
    volume: f32,
    track: Mutex<Option<Arc<Track>>>,
}

fn generator(env: &Env, this: Ref) -> Result<Option<Peer<Generator>>, Thrown> {
    Ok(Peer::from_raw(env, env.field::<i64>(this, CONTEXT)?))
}

fn set_up(env: &Env, this: Ref, stream: i32, volume: i32, _package: Ref) -> Result<(), Thrown> {
    let group = stream.max(0) as usize;
    let volume = volume.clamp(0, 100) as f32 / 100.0;
    let peer = Peer::new(env, Generator { group, volume, track: Mutex::default() });
    env.set_field(this, CONTEXT, peer.raw())
}

fn start(env: &Env, this: Ref, number: i32, millis: i32) -> Result<bool, Thrown> {
    let Some(own) = generator(env, this)? else { return Ok(false) };
    let Some(tone) = tone(number) else {
        env.vm().note_missing(&format!("android.media.ToneGenerator, tone {number}"));
        return Ok(false);
    };
    let (sound, endless) = samples(tone, u32::try_from(millis).ok());
    let data: Vec<u8> = sound.iter().flat_map(|s| s.to_ne_bytes()).collect();
    let format = Format { rate: RATE, places: places_for(1), sample: Sample::I16 };
    let options = Options { format, frames: 0, group: own.group, listener: None };
    let track = mixer(env.vm()).clip(options, data.into());
    if endless {
        track.set_loop(0, sound.len() as u64, -1);
    }
    track.set_volume(own.volume, own.volume);
    track.start();
    if let Some(before) = own.track.lock().replace(track) {
        before.stop();
    }
    Ok(true)
}

fn stop(env: &Env, this: Ref) -> Result<(), Thrown> {
    let track = generator(env, this)?.and_then(|own| own.track.lock().take());
    if let Some(track) = track {
        track.pause();
        track.stop();
    }
    Ok(())
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    stop(env, this)?;
    if let Some(own) = generator(env, this)? {
        env.set_field(this, CONTEXT, 0i64)?;
        own.free();
    }
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/media/ToneGenerator")
        .method("native_setup", "(IILjava/lang/String;)V", set_up)
        .method("startTone", "(II)Z", start)
        .method("stopTone", "()V", stop)
        .method("release", "()V", release)
        .method("native_finalize", "()V", release)
        .method("getAudioSessionId", "()I", |_: &Env, _: Ref| 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How often a wave goes up through zero.
    fn crossings(sound: &[i16]) -> usize {
        sound.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count()
    }

    #[test]
    fn tones_have_their_length_and_pitch() {
        let (sound, endless) = samples(tone(16).unwrap(), Some(1000));
        assert_eq!((sound.len(), endless), (16_000, false));
        assert!(crossings(&sound).abs_diff(425) <= 1);
        // It repeats without a gap: the last sample leads to the first.
        let (sound, endless) = samples(tone(16).unwrap(), None);
        assert!(endless && sound[0].abs() < 100 && sound[sound.len() - 1].abs() < 6000);
        let (sound, endless) = samples(tone(25).unwrap(), None);
        assert_eq!((sound.len(), endless), (6400, false));
        assert!(sound[1600..3200].iter().all(|s| *s == 0) && sound[4003] != 0);
        assert!(samples(tone(24).unwrap(), Some(5000)).0.len() == frames(35) && tone(1000).is_none());
    }
}
