//! An encoder for pictures: H.264, in the profile that every player reads.

use rusty_h264_common::YuvPlanes;
use rusty_h264_encoder::{Encoder, EncoderConfig};

use super::{BadMedia, Codec, Result, guard, start_codes};

/// What a film is like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Film {
    pub width: usize,
    pub height: usize,
    /// Bits in a second.
    pub bits: u32,
    /// Pictures in a second.
    pub rate: f32,
    /// Seconds from one picture that stands for itself to the next. Zero means that all do.
    pub key_every: f32,
}

/// The largest picture that is taken, in pixels.
const LARGEST: usize = 4096 * 2304;

pub struct PictureEncoder {
    encoder: Encoder,
    film: Film,
    headers: Vec<Vec<u8>>,
}

/// A picture as a packet. `key` says that it stands for itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drawn {
    pub data: Vec<u8>,
    pub key: bool,
}

/// The two headers of a stream, and the slice of a picture that stands for itself.
const SEQUENCE: u8 = 7;
const PICTURE: u8 = 8;
const KEY: u8 = 5;

fn kind(unit: &[u8]) -> u8 {
    unit.first().map_or(0, |b| b & 31)
}

fn with_code(unit: &[u8]) -> Vec<u8> {
    [&[0, 0, 0, 1], unit].concat()
}

/// The lowest level that has room for a film.
fn level(f: &Film) -> u8 {
    /// Level, most blocks of 16 pixels in a picture and in a second, and most bits in a second in thousands.
    const LEVELS: [(u8, f32, f32, f32); 13] = [
        (10, 99.0, 1485.0, 64.0),
        (11, 396.0, 3000.0, 192.0),
        (12, 396.0, 6000.0, 384.0),
        (13, 396.0, 11_880.0, 768.0),
        (20, 396.0, 11_880.0, 2000.0),
        (21, 792.0, 19_800.0, 4000.0),
        (22, 1620.0, 20_250.0, 4000.0),
        (30, 1620.0, 40_500.0, 10_000.0),
        (31, 3600.0, 108_000.0, 14_000.0),
        (32, 5120.0, 216_000.0, 20_000.0),
        (40, 8192.0, 245_760.0, 20_000.0),
        (50, 22_080.0, 589_824.0, 135_000.0),
        (51, 36_864.0, 983_040.0, 240_000.0),
    ];
    let blocks = (f.width.div_ceil(16) * f.height.div_ceil(16)) as f32;
    let fits =
        |l: &&(u8, f32, f32, f32)| blocks <= l.1 && blocks * f.rate <= l.2 && f.bits as f32 / 1000.0 <= l.3;
    LEVELS.iter().find(fits).map_or(52, |l| l.0)
}

impl PictureEncoder {
    pub fn new(codec: Codec, film: Film) -> Result<PictureEncoder> {
        if codec != Codec::H264 {
            return Err(BadMedia(format!("there is no encoder for {}", codec.mime())));
        }
        let Film { width, height, .. } = film;
        if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 || width * height > LARGEST {
            return Err(BadMedia(format!("a film with {width}x{height} pixels")));
        }
        let mut c = EncoderConfig::baseline(width, height);
        c.framerate = film.rate.clamp(1.0, 240.0);
        c.bitrate = film.bits.max(1000);
        c.level_idc = level(&film);
        c.gop_size = (film.key_every.clamp(0.0, 10_000.0) * c.framerate).round().max(1.0) as u32;
        c.min_keyint = c.gop_size;
        guard("H.264", || {
            let new = || Encoder::new(c.clone()).map_err(BadMedia::new);
            // The headers depend only on the settings, and an owner wants them before its first picture.
            let black = (vec![16; width * height], vec![128; width * height / 4]);
            let first =
                new()?.encode_planes(&planes(&film, &black.0, &black.1, &black.1)).map_err(BadMedia::new)?;
            let header = |k: u8| start_codes(&first).find(|u| kind(u) == k).map(with_code);
            let headers = header(SEQUENCE).into_iter().chain(header(PICTURE)).collect::<Vec<_>>();
            if headers.len() < 2 {
                return Err(BadMedia::new("the encoder gave no headers"));
            }
            Ok(PictureEncoder { encoder: new()?, film, headers })
        })
    }

    pub fn film(&self) -> &Film {
        &self.film
    }

    /// The two headers, each with a start code, as Android has them in `csd-0` and `csd-1`.
    pub fn config(&self) -> Vec<Vec<u8>> {
        self.headers.clone()
    }

    /// Bytes of a picture that goes in.
    pub fn size(&self) -> usize {
        self.film.width * self.film.height * 3 / 2
    }

    /// Takes brightness, blue and red of a picture, one after the other without gaps.
    pub fn encode(&mut self, picture: &[u8]) -> Result<Drawn> {
        let light = self.film.width * self.film.height;
        if picture.len() < self.size() {
            return Err(BadMedia(format!(
                "a picture with {} bytes in the place of {}",
                picture.len(),
                self.size()
            )));
        }
        let (y, color) = picture.split_at(light);
        let (u, v) = color.split_at(light / 4);
        guard("H.264", || {
            let picture = planes(&self.film, y, u, &v[..light / 4]);
            let all = self.encoder.encode_planes(&picture).map_err(BadMedia::new)?;
            let units = || start_codes(&all).filter(|u| !matches!(kind(u), SEQUENCE | PICTURE));
            Ok(Drawn { data: units().flat_map(with_code).collect(), key: units().any(|u| kind(u) == KEY) })
        })
    }

    /// The next picture stands for itself.
    pub fn ask_for_key(&mut self) {
        self.encoder.request_keyframe();
    }
}

fn planes<'a>(f: &Film, y: &'a [u8], u: &'a [u8], v: &'a [u8]) -> YuvPlanes<'a> {
    YuvPlanes { width: f.width, height: f.height, y, u, v, stride_y: f.width, stride_c: f.width / 2 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::picture_decoder;

    #[test]
    fn a_film_can_be_seen_again() {
        let film = Film { width: 96, height: 64, bits: 400_000, rate: 10.0, key_every: 1.0 };
        let mut e = PictureEncoder::new(Codec::H264, film).unwrap();
        let mut d = picture_decoder(Codec::H264).unwrap();
        let mut out = Vec::new();
        for part in e.config() {
            d.decode(&part, 0, &mut out).unwrap();
        }
        // A light bar that goes to the right.
        let picture = |n: usize| -> Vec<u8> {
            let light = (0..96 * 64).map(|i| if (i % 96) / 8 == n { 220 } else { 40 });
            light.chain((0..96 * 64 / 4).map(|_| 90)).chain((0..96 * 64 / 4).map(|_| 170)).collect()
        };
        let mut keys = vec![];
        for n in 0..12 {
            let drawn = e.encode(&picture(n)).unwrap();
            keys.push(drawn.key);
            d.decode(&drawn.data, n as i64, &mut out).unwrap();
        }
        d.finish(&mut out).unwrap();
        assert_eq!(keys.iter().filter(|k| **k).count(), 2);
        assert!(keys[0] && keys[10] && out.len() == 12);
        for (n, p) in out.iter().enumerate() {
            let near = p.to_planar().iter().zip(picture(n)).all(|(a, b)| a.abs_diff(b) < 25);
            assert!(near && p.time == n as i64, "picture {n}");
        }
    }

    #[test]
    fn strange_films_are_errors() {
        let film = |width, height| Film { width, height, bits: 1, rate: 0.0, key_every: -1.0 };
        for (width, height) in [(0, 0), (15, 16), (1 << 40, 2)] {
            assert!(PictureEncoder::new(Codec::H264, film(width, height)).is_err());
        }
        let mut e = PictureEncoder::new(Codec::H264, film(16, 16)).unwrap();
        assert!(e.encode(&[0; 10]).is_err());
        assert_eq!(
            level(&Film { width: 1920, height: 1080, bits: 8_000_000, rate: 30.0, key_every: 1.0 }),
            40
        );
    }
}
