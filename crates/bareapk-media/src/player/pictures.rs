//! The thread that decodes the pictures of a player and shows them in time.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{Event, Shared};
use crate::codec::{Codec, Picture, picture_decoder};
use crate::container::{Result, Seek};

/// Pictures that are decoded before they are due.
const AHEAD: usize = 3;
/// A picture that is later than this is left out when another one is ready.
const LATE: i64 = 40_000;

pub fn run(shared: &Shared) -> Result<()> {
    let Some((n, stream)) = &shared.pictures else { return Ok(()) };
    let codec = stream.codec.unwrap_or(Codec::H264);
    let mut decoder = picture_decoder(codec)?;
    let facts = stream.picture.unwrap_or_default();
    let mut ready: VecDeque<Picture> = VecDeque::new();
    let mut out = Vec::new();
    let mut known = 0;
    let (mut over, mut told) = (false, false);
    let mut errors = 0;
    // Pictures before this time are only decoded.
    let mut from = 0;
    loop {
        let mut s = shared.state.lock();
        if s.ended {
            return Ok(());
        }
        if s.jump != known {
            known = s.jump;
            let (time, how) = s.target;
            drop(s);
            let found = shared.file.lock().seek(*n, time, how)?;
            decoder = picture_decoder(codec)?;
            if codec != Codec::Av1 {
                for part in &stream.config {
                    decoder.decode(part, 0, &mut out)?;
                }
            }
            (over, told) = (false, false);
            ready.clear();
            out.clear();
            from = if how == Seek::Closest { time } else { found.unwrap_or(time) };
            // Without sound the pictures say where the time goes on.
            shared.arrived(known, shared.sound.is_none().then_some(from));
            continue;
        }
        // Shows what is due.
        if let Some(p) = ready.front() {
            let now = shared.now(&s);
            let at = p.time;
            let runs = s.playing && s.jumping == 0;
            if s.wants_picture || (runs && at <= now) {
                let Some(mut p) = ready.pop_front() else { continue };
                let late = now - at > LATE && !ready.is_empty() && !s.wants_picture;
                s.wants_picture = false;
                let show = s.show.clone();
                drop(s);
                if let Some(show) = show.filter(|_| !late) {
                    if let Some(c) = facts.colors {
                        p.colors = c;
                    }
                    show(p, None);
                    if !shared.shown.swap(true, Ordering::Relaxed) {
                        (shared.tell)(Event::Shown);
                    }
                }
                continue;
            }
            if ready.len() >= AHEAD || over {
                if runs {
                    let wait = (at - now).clamp(500, 100_000) as f32 / s.speed.0.max(0.01);
                    shared.changed.wait_for(&mut s, Duration::from_micros(wait as u64));
                } else {
                    shared.changed.wait(&mut s);
                }
                continue;
            }
        } else if over {
            drop(s);
            if !std::mem::replace(&mut told, true) {
                shared.finished(known);
            }
            let s = shared.state.lock();
            drop(shared.wait(s, known, |_| false));
            continue;
        }
        drop(s);
        let packet = shared.file.lock().read(*n)?;
        let done = match packet {
            Some(p) => decoder.decode(&p.data, p.time, &mut out),
            None => {
                over = true;
                decoder.finish(&mut out)
            }
        };
        match done {
            Ok(()) => errors = 0,
            Err(e) => {
                errors += 1;
                if errors > 20 {
                    return Err(e);
                }
                // The next picture with a start is right again.
                decoder = picture_decoder(codec)?;
                if codec != Codec::Av1 {
                    for part in &stream.config {
                        decoder.decode(part, 0, &mut out)?;
                    }
                }
            }
        }
        ready.extend(out.drain(..).filter(|p| p.time >= from));
    }
}
