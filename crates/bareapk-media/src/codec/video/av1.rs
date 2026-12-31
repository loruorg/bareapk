//! AV1.

use av1oxide::{Config, Frame, Packet, PlaneType};

use super::shorten;
use crate::codec::picture::{Colors, Picture, PictureDecoder, Plane};
use crate::codec::{BadMedia, Result, guard};

pub struct Decoder(av1oxide::Decoder);

fn make() -> Result<av1oxide::Decoder> {
    // One thread and no waiting: a phone gives out each picture as soon as it can.
    let config = Config { n_threads: 1, max_frame_delay: 1, ..Config::default() };
    av1oxide::Decoder::new(config).map_err(BadMedia::new)
}

impl Decoder {
    pub fn new() -> Result<Decoder> {
        make().map(Decoder)
    }

    fn take(&mut self, out: &mut Vec<Picture>) -> Result<()> {
        while let Some(f) = self.0.receive_frame().map_err(BadMedia::new)? {
            out.push(picture(&f)?);
        }
        Ok(())
    }
}

fn picture(f: &Frame) -> Result<Picture> {
    let missing = || BadMedia("an AV1 picture without brightness".into());
    let light = f.plane(PlaneType::Y).ok_or_else(missing)?;
    let (width, height, bits) = (light.width(), light.height(), f.bit_depth().bits());
    let plane = |kind: PlaneType, w: usize, h: usize| {
        let Some(p) = f.plane(kind) else { return Plane::new(vec![128; w * h], w) };
        let (x, y) = ((p.width() / w.max(1)).max(1), (p.height() / h.max(1)).max(1));
        let row = |n: usize| p.row(n * y).unwrap_or_default();
        if bits == 8 {
            shorten((0..h).map(|n| row(n).iter().step_by(x).map(|b| u16::from(*b))), 8, w)
        } else {
            let wide = |b: &[u8]| b.first_chunk::<2>().map_or(0, |b| u16::from_ne_bytes(*b));
            shorten((0..h).map(|n| row(n).chunks(2).step_by(x).map(wide)), bits, w)
        }
    };
    let (w, h) = (width.div_ceil(2), height.div_ceil(2));
    Ok(Picture {
        width,
        height,
        planes: [plane(PlaneType::Y, width, height), plane(PlaneType::U, w, h), plane(PlaneType::V, w, h)],
        colors: Colors::default(),
        time: f.metadata().timestamp.unwrap_or(0),
    })
}

impl PictureDecoder for Decoder {
    fn decode(&mut self, packet: &[u8], time: i64, out: &mut Vec<Picture>) -> Result<()> {
        guard("AV1", || {
            self.0.send_packet(&Packet::with_timestamp(packet, time)).map_err(BadMedia::new)?;
            self.take(out)
        })
    }

    fn finish(&mut self, out: &mut Vec<Picture>) -> Result<()> {
        guard("AV1", || {
            self.0.flush();
            self.take(out)
        })
    }

    fn reset(&mut self) {
        // What comes out now belongs to the old place.
        let _ = self.finish(&mut Vec::new());
    }
}
