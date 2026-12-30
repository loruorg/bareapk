//! Files that a script asks for by a description: sounds, pictures and films.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use bareapk_media::codec::encode::sound_encoder;
use bareapk_media::codec::film::{Film, PictureEncoder};
use bareapk_media::codec::{BadMedia, Codec};
use bareapk_media::container::write::{Mp4, Output, Sink};
use bareapk_media::container::{Pictures, Sound, Track};

/// Samples per second.
const RATE: u32 = 44_100;

/// A WAVE file with one channel of a sine wave.
pub fn tone(hertz: u32, millis: u32) -> Vec<u8> {
    let count = u64::from(RATE) * u64::from(millis) / 1000;
    let step = std::f64::consts::TAU * f64::from(hertz) / f64::from(RATE);
    let samples = (0..count).flat_map(|n| (((n as f64 * step).sin() * 8000.0).round() as i16).to_le_bytes());
    let samples: Vec<u8> = samples.collect();
    let len = samples.len() as u32;
    let mut out = Vec::with_capacity(44 + samples.len());
    out.extend(b"RIFF");
    out.extend((36 + len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    // Plain numbers, one channel.
    out.extend([1, 0, 1, 0]);
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    // Bytes and bits of one sample.
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(len.to_le_bytes());
    out.extend(samples);
    out
}

/// A PNG file with colours that change over its width and height.
pub fn image(width: u32, height: u32) -> Result<Vec<u8>, String> {
    let part = |at: u32, of: u32| (at * 255 / of.max(1)) as u8;
    let pixels: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| [part(x, width), part(y, height), 128]))
        .collect();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&pixels))
        .map_err(|e| format!("the picture: {e}"))?;
    Ok(out)
}

/// Remainders by which a FLAC decoder checks a frame, with `bits` of them for `poly`.
fn remainder(data: &[u8], bits: u32, poly: u32) -> u32 {
    let (top, mask) = (1 << (bits - 1), (1 << bits) - 1);
    data.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte) << (bits - 8), |sum, _| {
            (if sum & top == 0 { sum << 1 } else { sum << 1 ^ poly }) & mask
        })
    })
}

/// A FLAC file with one channel of a sine wave, a title, an artist, an album and a cover. The samples are not packed.
pub fn song(hertz: u32, millis: u32, texts: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    const BLOCK: usize = 4096;
    const COVER: u32 = 64;
    let count = (u64::from(RATE) * u64::from(millis) / 1000) as u32;
    let mut out = b"fLaC".to_vec();
    let mut part = |kind: u8, is_last: bool, body: &[u8]| {
        out.extend((u32::from(kind | u8::from(is_last) << 7) << 24 | body.len() as u32).to_be_bytes());
        out.extend(body);
    };
    // The sizes of the blocks, unknown sizes of the frames, then rate, one channel, 16 bits and the length in 64 bits. The check
    // sum of the samples is not given.
    let facts = u64::from(RATE) << 44 | 15 << 36 | u64::from(count);
    let info =
        [&(BLOCK as u16).to_be_bytes().repeat(2)[..], &[0; 6], &facts.to_be_bytes(), &[0; 16]].concat();
    part(0, false, &info);
    let text = |t: &str| [&(t.len() as u32).to_le_bytes()[..], t.as_bytes()].concat();
    let lines: Vec<u8> = texts.iter().flat_map(|(name, value)| text(&format!("{name}={value}"))).collect();
    part(4, false, &[text("BareAPK"), (texts.len() as u32).to_le_bytes().to_vec(), lines].concat());
    let cover = image(COVER, COVER)?;
    let words = |all: &[u32]| all.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>();
    // Kind 3 is the front, and a pixel has 24 bits.
    let head = [words(&[3, 9]), b"image/png".to_vec(), words(&[0, COVER, COVER, 24, 0, cover.len() as u32])];
    part(6, true, &[head.concat(), cover].concat());

    let step = std::f64::consts::TAU * f64::from(hertz) / f64::from(RATE);
    let samples: Vec<i16> =
        (0..count).map(|n| ((f64::from(n) * step).sin() * 8000.0).round() as i16).collect();
    for (n, block) in samples.chunks(BLOCK).enumerate() {
        // A block with its size at the end of the head, 44100 Hz, one channel, 16 bits.
        let mut frame = vec![0xff, 0xf8, 0x79, 0x08];
        // The number is written as text is in UTF-8.
        let number = char::from_u32(n as u32).ok_or("the song is too long")?;
        frame.extend(number.encode_utf8(&mut [0; 4]).as_bytes());
        frame.extend((block.len() as u16 - 1).to_be_bytes());
        frame.push(remainder(&frame, 8, 0x07) as u8);
        // The samples follow as they are.
        frame.push(2);
        frame.extend(block.iter().flat_map(|s| s.to_be_bytes()));
        frame.extend((remainder(&frame, 16, 0x8005) as u16).to_be_bytes());
        out.extend(frame);
    }
    Ok(out)
}

/// The bytes of a file, which the writer gives back only through this.
#[derive(Clone, Default)]
struct Bytes(Arc<Mutex<Vec<u8>>>);

impl Sink for Bytes {
    fn write_at(&mut self, at: u64, data: &[u8]) -> io::Result<()> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let end = at as usize + data.len();
        if all.len() < end {
            all.resize(end, 0);
        }
        all[at as usize..end].copy_from_slice(data);
        Ok(())
    }
}

/// Pictures in a second of a film.
const FILM_RATE: u32 = 25;

/// An MP4 file with a tone. A bright bar goes from the left to the right in each second.
pub fn film(width: u32, height: u32, millis: u32) -> Result<Vec<u8>, String> {
    film_file(width as usize, height as usize, millis).map_err(|e| format!("the film: {e}"))
}

fn film_file(width: usize, height: usize, millis: u32) -> Result<Vec<u8>, BadMedia> {
    let film = Film { width, height, bits: 1_000_000, rate: FILM_RATE as f32, key_every: 1.0 };
    let mut pictures = PictureEncoder::new(Codec::H264, film)?;
    let mut sound = sound_encoder(Codec::Aac, RATE, 1, 96_000)?;
    let bytes = Bytes::default();
    let mut file = Mp4::new(bytes.clone())?;
    let track = |codec: Codec, config| Track {
        codec: Some(codec),
        mime: codec.mime().into(),
        config,
        ..Track::default()
    };
    file.add(Track {
        picture: Some(Pictures { width, height, ..Pictures::default() }),
        ..track(Codec::H264, pictures.config())
    })?;
    file.add(Track {
        sound: Some(Sound { rate: RATE, channels: 1, ..Sound::default() }),
        ..track(Codec::Aac, sound.config())
    })?;
    let step = std::f64::consts::TAU * 440.0 / f64::from(RATE);
    let count = u64::from(RATE) * u64::from(millis) / 1000;
    let samples: Vec<f32> = (0..count).map(|n| (n as f64 * step).sin() as f32 / 4.0).collect();
    let (mut coded, mut heard) = (VecDeque::new(), 0u64);
    sound.encode(&samples, &mut coded)?;
    sound.finish(&mut coded)?;
    for n in 0..FILM_RATE * millis / 1000 {
        let time = i64::from(n) * 1_000_000 / i64::from(FILM_RATE);
        let place = (n % FILM_RATE) as usize * width / FILM_RATE as usize;
        let bar = place..place + width / FILM_RATE as usize + 1;
        let row: Vec<u8> = (0..width).map(|x| if bar.contains(&x) { 235 } else { 90 }).collect();
        // The colour changes with each second.
        let colour = [90, 160, 200][(n / FILM_RATE) as usize % 3];
        let picture = [row.repeat(height), vec![colour; width * height / 4], vec![100; width * height / 4]];
        let drawn = pictures.encode(&picture.concat())?;
        file.write(0, &drawn.data, time, drawn.key)?;
        // The sound of a time stands near its pictures.
        while let Some(packet) = coded.front() {
            let at = (heard * 1_000_000 / u64::from(RATE)) as i64;
            if at > time {
                break;
            }
            file.write(1, &packet.data, at, true)?;
            heard += packet.frames as u64;
            coded.pop_front();
        }
    }
    Box::new(file).finish()?;
    Ok(std::mem::take(&mut *bytes.0.lock().unwrap_or_else(PoisonError::into_inner)))
}

#[cfg(test)]
mod tests {
    use bareapk_media::codec::{Pcm, sound_decoder};

    use super::*;

    #[test]
    fn makes_files() {
        let sound = tone(441, 100);
        assert_eq!((sound.len(), &sound[..4], &sound[8..12]), (44 + 8820, &b"RIFF"[..], &b"WAVE"[..]));
        // A quarter of a wave has 25 samples.
        assert_eq!(i16::from_le_bytes([sound[44 + 50], sound[44 + 51]]), 8000);
        assert_eq!(&image(4, 3).unwrap()[1..4], b"PNG");
        assert_eq!(remainder(b"123456789", 16, 0x8005), 0xfee8);
        assert_eq!(remainder(b"123456789", 8, 0x07), 0xf4);
        let song = song(441, 1000, &[("TITLE", "One"), ("ALBUM", "Tones")]).unwrap();
        let mut song = bareapk_media::container::open(Arc::new(song)).unwrap();
        let tags = song.tags();
        assert_eq!((tags.title.as_deref(), tags.album.as_deref()), (Some("One"), Some("Tones")));
        assert!(tags.cover.is_some_and(|c| c[1..4] == *b"PNG"));
        let track = song.tracks()[0].clone();
        assert_eq!((song.mime(), track.duration), ("audio/flac", Some(1_000_000)));
        let mut decoder = sound_decoder(Codec::Flac, &track.config, RATE, 1).unwrap();
        let mut heard = Pcm::default();
        while let Some(packet) = song.read(0).unwrap() {
            decoder.decode(&packet.data, &mut heard).unwrap();
        }
        assert_eq!(heard.samples.len(), 44_100);
        assert!((heard.samples[25] - 8000.0 / 32768.0).abs() < 0.001 && heard.samples[50].abs() < 0.001);
        let film = bareapk_media::container::open(Arc::new(film(160, 96, 2000).unwrap())).unwrap();
        assert_eq!((film.mime(), film.tracks().len()), ("video/mp4", 2));
        assert!(film.tracks()[0].duration.is_some_and(|d| d.abs_diff(2_000_000) < 50_000));
    }
}
