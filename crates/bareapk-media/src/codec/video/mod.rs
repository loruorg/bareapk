//! Decoders for moving pictures, and an encoder.

mod av1;
mod film;
mod h264;
mod h265;
mod vpx;

pub use film::PictureEncoder;

use super::{BadMedia, Codec, PictureDecoder, Plane, Result};

/// Makes the decoder for a stream of pictures.
pub fn picture_decoder(codec: Codec) -> Result<Box<dyn PictureDecoder>> {
    Ok(match codec {
        Codec::H264 => Box::new(h264::Decoder::default()),
        Codec::H265 => Box::new(h265::Decoder::default()),
        Codec::Vp8 => Box::new(vpx::Vp8::default()),
        Codec::Vp9 => Box::new(vpx::Vp9::default()),
        Codec::Av1 => Box::new(av1::Decoder::new()?),
        other => return Err(BadMedia(format!("{} is not for pictures", other.mime()))),
    })
}

/// Gives pictures the times of the packets in the right order: the picture that is shown next has the smallest time that is
/// left.
#[derive(Default)]
struct Times(Vec<i64>);

impl Times {
    pub fn push(&mut self, time: i64) {
        let at = self.0.partition_point(|t| *t <= time);
        self.0.insert(at, time);
    }

    pub fn next(&mut self) -> i64 {
        if self.0.is_empty() { 0 } else { self.0.remove(0) }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// A plane of samples with more than 8 bits, made shorter to 8.
fn shorten(
    rows: impl Iterator<Item = impl Iterator<Item = u16>>,
    bits: u32,
    width: usize,
) -> Plane {
    let mut data = Vec::new();
    for row in rows {
        data.extend(row.take(width).map(|v| (v >> (bits - 8)).min(255) as u8));
    }
    Plane::new(data, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_given_in_order() {
        let mut t = Times::default();
        for v in [0, 120, 40, 80] {
            t.push(v);
        }
        assert_eq!([t.next(), t.next(), t.next(), t.next(), t.next()], [0, 40, 80, 120, 0]);
    }
}
