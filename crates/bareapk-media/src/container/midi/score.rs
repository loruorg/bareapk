//! The events of a MIDI file, by their time.

/// What happens to a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Channel, key and how hard it was hit.
    On(u8, u8, u8),
    Off(u8, u8),
    /// Channel, number of the control and its value.
    Control(u8, u8, u8),
    /// Channel and instrument.
    Program(u8, u8),
    /// Channel and how far the tone is bent, from -8192 to 8191.
    Bend(u8, i16),
}

/// How the file counts time.
#[derive(Clone, Copy)]
enum Clock {
    /// Ticks in a quarter of a bar. The tempo can change.
    Quarter(u32),
    /// Ticks in a second.
    Second(u32),
}

/// Reads bytes one after the other.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(part)
    }

    /// A number with seven bits in each byte.
    fn number(&mut self) -> Option<u32> {
        let mut out = 0;
        for _ in 0..4 {
            let b = self.byte()?;
            out = out << 7 | u32::from(b & 127);
            if b < 128 {
                return Some(out);
            }
        }
        None
    }

    fn word(&mut self) -> Option<u32> {
        self.take(4)?.try_into().ok().map(u32::from_be_bytes)
    }
}

/// Something at a tick: an event, or a new length of a quarter in microseconds.
enum Entry {
    Event(Event),
    Tempo(u32),
}

/// Reads the events of one track. A damaged end is an end.
fn track(data: &[u8], out: &mut Vec<(u64, Entry)>) {
    let mut b = Bytes(data);
    let (mut tick, mut status) = (0u64, 0u8);
    let mut one = || -> Option<bool> {
        tick += u64::from(b.number()?);
        let first = *b.0.first()?;
        if first >= 128 {
            status = first;
            b.byte();
        }
        let channel = status & 15;
        let entry = match status {
            0xff => {
                let kind = b.byte()?;
                let count = b.number()?;
                let body = b.take(count as usize)?;
                match (kind, body) {
                    (0x2f, _) => return None,
                    (0x51, [a, b, c]) => Entry::Tempo(u32::from_be_bytes([0, *a, *b, *c])),
                    _ => return Some(true),
                }
            }
            0xf0..=0xfe => {
                let count = b.number()?;
                b.take(count as usize)?;
                return Some(true);
            }
            128.. => {
                let first = b.byte()? & 127;
                let mut second = || Some(b.byte()? & 127);
                Entry::Event(match status >> 4 {
                    8 => {
                        second()?;
                        Event::Off(channel, first)
                    }
                    9 => match second()? {
                        0 => Event::Off(channel, first),
                        hard => Event::On(channel, first, hard),
                    },
                    11 => Event::Control(channel, first, second()?),
                    12 => Event::Program(channel, first),
                    14 => Event::Bend(channel, (i16::from(second()?) << 7 | i16::from(first)) - 8192),
                    // How hard a key is held after it was hit.
                    10 => {
                        second()?;
                        return Some(true);
                    }
                    _ => return Some(true),
                })
            }
            // A value without anything that it belongs to.
            _ => return None,
        };
        out.push((tick, entry));
        Some(true)
    };
    while one().is_some() {}
}

/// All events with their times in microseconds. `None` when the file is damaged or has no notes.
pub fn read(data: &[u8]) -> Option<Vec<(i64, Event)>> {
    let mut b = Bytes(data);
    if b.take(4)? != b"MThd" {
        return None;
    }
    let count = b.word()? as usize;
    let head = b.take(count)?;
    let clock = match (head.get(4)?, head.get(5)?) {
        // Pictures in a second as a negative number, and ticks in a picture.
        (a, b) if *a >= 128 => Clock::Second(u32::from(a.wrapping_neg()) * u32::from(*b)),
        (a, b) => Clock::Quarter(u32::from(*a) << 8 | u32::from(*b)),
    };
    if matches!(clock, Clock::Second(0) | Clock::Quarter(0)) {
        return None;
    }
    let mut all = Vec::new();
    while let (Some(kind), Some(count)) = (b.take(4), b.word()) {
        let body = b.take((count as usize).min(b.0.len())).unwrap_or_default();
        if kind == b"MTrk" {
            track(body, &mut all);
        }
    }
    // The order inside of a track stays.
    all.sort_by_key(|e| e.0);
    let (mut quarter, mut from, mut start) = (500_000u32, 0u64, 0i128);
    let mut out = Vec::new();
    for (tick, entry) in all {
        let gone = i128::from(tick - from);
        let now = match clock {
            Clock::Quarter(ticks) => start + gone * i128::from(quarter) / i128::from(ticks),
            Clock::Second(ticks) => gone * 1_000_000 / i128::from(ticks),
        };
        match entry {
            Entry::Event(e) => out.push((i64::try_from(now).ok()?, e)),
            Entry::Tempo(new) => {
                if matches!(clock, Clock::Quarter(_)) {
                    (quarter, from, start) = (new.max(1), tick, now);
                }
            }
        }
    }
    out.iter().any(|e| matches!(e.1, Event::On(..))).then_some(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A file with one track.
    pub fn file(events: &[u8]) -> Vec<u8> {
        let mut out = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        out.extend((events.len() as u32).to_be_bytes());
        out.extend(events);
        out
    }

    #[test]
    fn events_have_times() {
        // An instrument, a note, its end with the status of before, a faster tempo, and another note.
        let events = [
            &[0, 0xc1, 40][..],
            &[0, 0x91, 60, 100],
            &[0x60, 60, 0],
            &[0, 0xff, 0x51, 3, 0x03, 0xd0, 0x90],
            &[0x81, 0x40, 0x91, 64, 1],
            &[0, 0xf0, 2, 1, 0xf7],
            &[0, 0xe1, 0, 0x50],
            &[0, 0xb1, 7, 99, 0, 0xff, 0x2f, 0],
        ];
        let all = read(&file(&events.concat())).unwrap();
        assert_eq!(
            all,
            [
                (0, Event::Program(1, 40)),
                (0, Event::On(1, 60, 100)),
                (500_000, Event::Off(1, 60)),
                (1_000_000, Event::On(1, 64, 1)),
                (1_000_000, Event::Bend(1, 2048)),
                (1_000_000, Event::Control(1, 7, 99)),
            ]
        );
    }

    #[test]
    fn damaged_files_are_read_as_far_as_possible() {
        let good = file(&[0, 0x90, 60, 100, 0x60, 0x80, 60, 0]);
        assert_eq!(read(&good).unwrap().len(), 2);
        for end in 0..good.len() {
            let _ = read(&good[..end]);
        }
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0xff;
            let _ = read(&bad);
        }
        assert_eq!(read(&file(&[0, 0xc0, 1])), None);
    }
}
