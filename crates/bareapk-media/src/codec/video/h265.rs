//! H.265.

use rusty_h265::Error;

use super::{Times, shorten};
use crate::codec::nal::start_codes;
use crate::codec::picture::{Colors, Picture, PictureDecoder};
use crate::codec::{BadMedia, Result, guard};

#[derive(Default)]
pub struct Decoder {
    decoder: rusty_h265::Decoder,
    times: Times,
}

impl Decoder {
    fn take(&mut self, out: &mut Vec<Picture>) -> Result<()> {
        loop {
            let frame = match self.decoder.next_frame() {
                Ok(f) => f,
                Err(Error::Again) => return Ok(()),
                Err(e) => return Err(BadMedia::new(e)),
            };
            let p = &frame.picture;
            let (left, top, half) = (p.crop.0, p.crop.1, |n: usize| n.div_ceil(2));
            // Color can have every sample, or only each second one in a row.
            let (step_x, step_y) = match p.chroma_format_idc {
                3 => (2, 2),
                2 => (1, 2),
                _ => (1, 1),
            };
            let plane = |n: usize, x: usize, y: usize, w: usize, h: usize, step: (usize, usize), bits: u8| {
                let rows =
                    (0..h).map(|row| p.planes[n].row(y + row * step.1)[x..].iter().step_by(step.0).copied());
                shorten(rows, bits.into(), w)
            };
            let light = plane(0, left, top, frame.width, frame.height, (1, 1), p.bit_depth_luma);
            let (w, h) = (half(frame.width), half(frame.height));
            let (x, y) = (left * step_x / 2, top * step_y / 2);
            let color = |n| {
                if p.chroma_format_idc == 0 {
                    super::Plane::new(vec![128; w * h], w)
                } else {
                    plane(n, x, y, w, h, (step_x, step_y), p.bit_depth_chroma)
                }
            };
            out.push(Picture {
                width: frame.width,
                height: frame.height,
                planes: [light, color(1), color(2)],
                colors: Colors::default(),
                time: self.times.next(),
            });
        }
    }
}

impl PictureDecoder for Decoder {
    fn decode(&mut self, packet: &[u8], time: i64, out: &mut Vec<Picture>) -> Result<()> {
        // Units below 32 have a part of a picture.
        if start_codes(packet).any(|u| u[0] >> 1 & 63 < 32) {
            self.times.push(time);
        }
        guard("H.265", || {
            self.decoder.push_annexb(packet, Some(time)).map_err(BadMedia::new)?;
            self.take(out)
        })
    }

    fn finish(&mut self, out: &mut Vec<Picture>) -> Result<()> {
        guard("H.265", || {
            self.decoder.flush();
            self.take(out)
        })?;
        self.times.clear();
        Ok(())
    }

    fn reset(&mut self) {
        // What comes out now belongs to the old place.
        let _ = self.finish(&mut Vec::new());
    }
}
