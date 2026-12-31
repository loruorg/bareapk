//! The thread that decodes the sound of a player.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use parking_lot::Mutex;

use super::{Shared, State};
use crate::codec::{Codec, Pcm, SoundDecoder, sound_decoder};
use crate::container::{BadMedia, Result, Seek, Sound, Track as Stream};
use crate::mixer::{Format, Options, Track};
use crate::pcm::{Sample, places_for};

/// Sound that waits for the mixer.
const BUFFER_MS: u32 = 200;

/// Makes the track when the first sound tells its form.
fn track_for(shared: &Shared, pcm: &Pcm) -> Arc<Track> {
    let mut slot = shared.track.lock();
    if let Some(t) =
        slot.as_ref().filter(|t| (t.format().rate, t.format().channels()) == (pcm.rate, pcm.channels))
    {
        return t.clone();
    }
    let format = Format { rate: pcm.rate, places: places_for(pcm.channels), sample: Sample::F32 };
    let frames = (pcm.rate * BUFFER_MS / 1000) as usize;
    let options = Options { format, frames, group: shared.group, listener: None };
    let track = (*shared.mixer).as_ref().stream(options);
    track.set_session(shared.session.load(Ordering::Relaxed));
    let (to, level) = shared.send.lock().clone();
    track.set_send(to);
    track.set_send_level(level);
    *slot = Some(track.clone());
    track
}

/// The stream that is heard, and its decoder.
struct Heard {
    number: usize,
    stream: Stream,
    facts: Sound,
    /// Frames at the start that nobody should hear.
    delay: u32,
    decoder: Box<dyn SoundDecoder>,
}

fn make(stream: &Stream) -> Result<Box<dyn SoundDecoder>> {
    let (facts, codec) = (stream.sound.unwrap_or_default(), stream.codec.unwrap_or(Codec::Pcm(Sample::I16)));
    sound_decoder(codec, &stream.config, facts.rate, facts.channels)
}

impl Heard {
    fn new(chosen: &Mutex<(usize, Stream)>) -> Result<Heard> {
        let (number, stream) = chosen.lock().clone();
        let facts = stream.sound.unwrap_or_default();
        // The decoder of Opus takes these frames away itself.
        let delay = if stream.codec == Some(Codec::Opus) { 0 } else { facts.delay };
        Ok(Heard { number, facts, delay, decoder: make(&stream)?, stream })
    }
}

pub fn run(shared: &Shared) -> Result<()> {
    let Some(chosen) = &shared.sound else { return Ok(()) };
    (*shared.mixer).as_ref().prepare_thread();
    let mut heard = Heard::new(chosen)?;
    let mut known = 0;
    let mut frames = 0u64;
    let mut errors = 0;
    // Bytes that the mixer had no room for, and how many frames must still be left out.
    let (mut left, mut skip) = (Vec::<u8>::new(), 0usize);
    let mut fresh = true;
    loop {
        let (target, how) = {
            let s = shared
                .wait(shared.state.lock(), known, |s: &State| s.done == 0 || !fresh || !left.is_empty());
            if s.ended {
                return Ok(());
            }
            if s.jump != known {
                known = s.jump;
                (Some(s.target.0), s.target.1)
            } else {
                (None, Seek::Before)
            }
        };
        if let Some(time) = target {
            if chosen.lock().0 != heard.number {
                heard = Heard::new(chosen)?;
            }
            left.clear();
            (frames, fresh) = (0, true);
            // With pictures the start is where they can begin.
            let time = match &shared.pictures {
                Some((p, _)) if how == Seek::Before && time > 0 => {
                    shared.file.lock().seek(*p, time, how)?.unwrap_or(time)
                }
                _ => time,
            };
            let found = shared.file.lock().seek(heard.number, time, Seek::Before)?;
            heard.decoder.reset();
            // What lies between the start of the packet and the wanted time.
            let early = found.map_or(0, |f| time.saturating_sub(f).max(0));
            skip = (early as i128 * i128::from(heard.facts.rate) / 1_000_000) as usize;
            if time == 0 {
                skip += heard.delay as usize;
            }
            let mut s = shared.state.lock();
            if s.jump == known {
                s.clock.set(time);
                s.clock.mark(0, time);
            }
            drop(s);
        }
        if left.is_empty() {
            let packet = shared.file.lock().read(heard.number)?;
            let Some(packet) = packet else {
                let again = shared.pictures.is_none() && shared.state.lock().looping && frames > 0;
                if again {
                    // The start follows without a gap.
                    shared.file.lock().seek(heard.number, 0, Seek::Before)?;
                    heard.decoder.reset();
                    skip = heard.delay as usize;
                    shared.state.lock().clock.mark(frames, 0);
                    continue;
                }
                end(shared, known, frames);
                // Another jump begins it again.
                let s = shared.wait(shared.state.lock(), known, |_| false);
                if s.ended {
                    return Ok(());
                }
                continue;
            };
            let mut pcm = Pcm::default();
            match heard.decoder.decode(&packet.data, &mut pcm) {
                Ok(()) => errors = 0,
                // One damaged packet is a short noise. Many are another kind of file.
                Err(e) => {
                    errors += 1;
                    if errors > 20 {
                        return Err(e);
                    }
                    heard.decoder = make(&heard.stream)?;
                }
            }
            if pcm.channels == 0 || pcm.samples.is_empty() {
                continue;
            }
            let cut = (skip * pcm.channels).min(pcm.samples.len());
            skip -= cut / pcm.channels;
            left = bytemuck_bytes(&pcm.samples[cut..]);
            if left.is_empty() {
                continue;
            }
            let track = track_for(shared, &pcm);
            if std::mem::take(&mut fresh) {
                let s = shared.state.lock();
                track.set_volume(s.volume.0, s.volume.1);
                track.set_speed(s.speed.0, s.speed.1);
                drop(s);
                left = write(&track, left, &mut frames);
                shared.arrived(known, None);
            }
        }
        let track = shared.track.lock().clone().ok_or_else(|| BadMedia::new("sound without a track"))?;
        left = write(&track, left, &mut frames);
        if !left.is_empty() {
            // The track takes nothing while it stands still.
            let mut s = shared.state.lock();
            if !s.ended && s.jump == known && !track.is_playing() {
                shared.changed.wait_for(&mut s, Duration::from_millis(500));
            }
        }
    }
}

fn bytemuck_bytes(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

/// Writes what has room and returns the rest. While the track plays, this waits for room.
fn write(track: &Track, data: Vec<u8>, frames: &mut u64) -> Vec<u8> {
    let done = track.write(&data, None);
    *frames += (done / track.format().frame_size()) as u64;
    if done == data.len() { Vec::new() } else { data[done..].to_vec() }
}

/// Lets the rest play, and then says that the sound is over.
fn end(shared: &Shared, known: u64, frames: u64) {
    shared.arrived(known, None);
    let track = shared.track.lock().clone();
    if let Some(track) = track {
        // Short sounds never fill the buffer.
        track.set_threshold(1);
        let mut s = shared.state.lock();
        while !s.ended && s.jump == known && track.played() < frames {
            shared.changed.wait_for(&mut s, Duration::from_millis(10));
        }
        if s.ended || s.jump != known {
            return;
        }
        let time = shared.now(&s);
        s.clock.go_on_alone(time);
        track.pause();
        track.flush();
    }
    shared.finished(known);
}
