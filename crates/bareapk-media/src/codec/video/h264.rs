//! H.264 pictures in the order in which they are shown.

use rusty_h264_common::YuvFrame;

use super::Times;
use crate::codec::h264::Header;
use crate::codec::nal::start_codes;
use crate::codec::picture::{Picture, PictureDecoder, Plane};
use crate::codec::{BadMedia, Result, guard};

struct Waiting {
    /// Pictures after a new start come behind all from before.
    era: u64,
    order: i32,
    frame: YuvFrame,
}

#[derive(Default)]
pub struct Decoder {
    decoder: rusty_h264_decoder::Decoder,
    header: Option<Header>,
    waiting: Vec<Waiting>,
    era: u64,
    times: Times,
}

impl Decoder {
    /// Gives out the picture that is shown first.
    fn show(&mut self, out: &mut Vec<Picture>) {
        let Some(at) = (0..self.waiting.len()).min_by_key(|n| (self.waiting[*n].era, self.waiting[*n].order))
        else {
            return;
        };
        let f = self.waiting.swap_remove(at).frame;
        let half = f.width.div_ceil(2);
        out.push(Picture {
            width: f.width,
            height: f.height,
            planes: [Plane::new(f.y, f.width), Plane::new(f.u, half), Plane::new(f.v, half)],
            colors: self.header.map(|h| h.colors).unwrap_or_default(),
            time: self.times.next(),
        });
    }

    fn keep(&mut self, frame: YuvFrame) {
        self.waiting.push(Waiting { era: self.era, order: self.decoder.last_poc(), frame });
    }
}

impl PictureDecoder for Decoder {
    fn decode(&mut self, packet: &[u8], time: i64, out: &mut Vec<Picture>) -> Result<()> {
        let (mut has_picture, mut restarts) = (false, false);
        for unit in start_codes(packet) {
            match unit[0] & 31 {
                7 => self.header = Header::read(unit).or(self.header),
                5 => (has_picture, restarts) = (true, true),
                1 => has_picture = true,
                _ => {}
            }
        }
        if restarts {
            self.era += 1;
        }
        if has_picture {
            self.times.push(time);
        }
        let frame = guard("H.264", || self.decoder.decode(packet).map_err(BadMedia::new))?;
        if let Some(frame) = frame {
            self.keep(frame);
        }
        // Those from before a new start wait for nobody.
        while self.waiting.iter().any(|w| w.era < self.era)
            || self.waiting.len() > self.header.map_or(0, |h| h.delay)
        {
            self.show(out);
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<Picture>) -> Result<()> {
        while let Some(frame) = guard("H.264", || Ok(self.decoder.flush()))? {
            self.keep(frame);
        }
        while !self.waiting.is_empty() {
            self.show(out);
        }
        self.times.clear();
        Ok(())
    }

    fn reset(&mut self) {
        self.waiting.clear();
        self.times.clear();
        // The headers stay: many files have them only at the start. The next packet begins with a whole picture.
        self.era += 1;
    }
}
