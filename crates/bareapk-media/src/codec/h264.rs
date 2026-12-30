//! H.264: the order in which pictures are shown, and what the headers say about size and color.

use rusty_h264_common::YuvFrame;

use super::nal::{BitReader, start_codes, unescape};
use super::picture::{Colors, Picture, PictureDecoder, Plane, Times};
use super::{BadMedia, Result, guard};

/// The parts of a sequence header that matter outside of the decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub profile: u8,
    pub level: u8,
    pub width: usize,
    pub height: usize,
    pub colors: Colors,
    /// Pictures that can come before one that is shown earlier.
    pub delay: usize,
}

impl Header {
    /// Reads a unit of the kind 7, without its start code.
    pub fn read(unit: &[u8]) -> Option<Header> {
        if unit.first()? & 31 != 7 {
            return None;
        }
        let data = unescape(&unit[1..]);
        let mut r = BitReader::new(&data);
        let (profile, limits, level) = (r.bits(8) as u8, r.bits(8), r.bits(8) as u8);
        r.golomb();
        let mut chroma = 1;
        if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
            chroma = r.golomb();
            if chroma == 3 {
                r.bit();
            }
            r.golomb();
            r.golomb();
            r.bit();
            if r.bit() {
                for n in 0..if chroma == 3 { 12 } else { 8 } {
                    if r.bit() {
                        skip_list(&mut r, if n < 6 { 16 } else { 64 });
                    }
                }
            }
        }
        r.golomb();
        match r.golomb() {
            0 => {
                r.golomb();
            }
            1 => {
                r.bit();
                r.signed_golomb();
                r.signed_golomb();
                for _ in 0..r.golomb().min(255) {
                    r.signed_golomb();
                }
            }
            _ => {}
        }
        let references = r.golomb() as usize;
        r.bit();
        let (across, down) = (r.golomb() as usize + 1, r.golomb() as usize + 1);
        let frames_only = r.bit();
        if !frames_only {
            r.bit();
        }
        r.bit();
        let down = down * if frames_only { 1 } else { 2 };
        let (mut width, mut height) = (across.checked_mul(16)?, down.checked_mul(16)?);
        if r.bit() {
            let [left, right, top, bottom] = [0; 4].map(|_: i32| r.golomb() as usize);
            let (x, y) = (if chroma == 1 || chroma == 2 { 2 } else { 1 }, if chroma == 1 { 2 } else { 1 });
            let y = y * if frames_only { 1 } else { 2 };
            width = width.checked_sub(left.checked_add(right)?.checked_mul(x)?)?;
            height = height.checked_sub(top.checked_add(bottom)?.checked_mul(y)?)?;
        }
        let mut header = Header { profile, level, width, height, colors: Colors::default(), delay: 0 };
        // Pictures that the largest buffer of this level holds.
        let room = (level_room(level, limits) / (across * down)).clamp(1, 16);
        header.delay = if profile == 66 { 0 } else { room.max(references) };
        if r.bit() {
            header.read_usage(&mut r);
        }
        (width > 0 && height > 0 && !r.is_over()).then_some(header)
    }

    /// The part about the use of the video, which can be absent.
    fn read_usage(&mut self, r: &mut BitReader<'_>) {
        if r.bit() && r.bits(8) == 255 {
            r.skip(32);
        }
        if r.bit() {
            r.bit();
        }
        if r.bit() {
            r.bits(3);
            self.colors.full = r.bit();
            if r.bit() {
                (self.colors.primaries, self.colors.transfer) = (r.bits(8) as u8, r.bits(8) as u8);
                self.colors.matrix = r.bits(8) as u8;
            }
        }
        if r.bit() {
            r.golomb();
            r.golomb();
        }
        if r.bit() {
            r.skip(65);
        }
        let mut buffers = false;
        for _ in 0..2 {
            if r.bit() {
                buffers = true;
                let count = r.golomb().min(31);
                r.skip(8);
                for _ in 0..=count {
                    r.golomb();
                    r.golomb();
                    r.bit();
                }
                r.skip(20);
            }
        }
        if buffers {
            r.bit();
        }
        r.bit();
        if r.bit() {
            r.bit();
            for _ in 0..4 {
                r.golomb();
            }
            let delay = r.golomb() as usize;
            if !r.is_over() {
                self.delay = delay.min(16);
            }
        }
    }
}

fn skip_list(r: &mut BitReader<'_>, size: usize) {
    let (mut last, mut next) = (8, 8);
    for _ in 0..size {
        if next != 0 {
            next = (last + r.signed_golomb()) & 255;
        }
        last = if next == 0 { last } else { next };
    }
}

/// Blocks of 16 by 16 that the buffer of a level holds.
fn level_room(level: u8, limits: u32) -> usize {
    match level {
        9 | 10 => 396,
        11 if limits & 0x10 != 0 => 396,
        11 => 900,
        12 | 13 | 20 => 2376,
        21 => 4752,
        22 | 30 => 8100,
        31 => 18_000,
        32 => 20_480,
        40 | 41 => 32_768,
        42 => 34_816,
        50 => 110_400,
        _ => 184_320,
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_tells_size_and_color() {
        // From an encoder: High profile, level 3.1, 1280 by 720, HD colors, two pictures of delay.
        let unit = [
            0x67, 0x64, 0x00, 0x1f, 0xac, 0xd9, 0x40, 0x50, 0x05, 0xbb, 0x01, 0x6a, 0x02, 0x02, 0x02, 0x80,
            0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x1e, 0x07, 0x8c, 0x18, 0xcb,
        ];
        let h = Header::read(&unit).unwrap();
        assert_eq!((h.profile, h.level, h.width, h.height), (100, 31, 1280, 720));
        assert_eq!((h.colors.matrix, h.colors.full), (1, false));
        assert_eq!(h.delay, 2);
        assert_eq!(Header::read(&[0x67, 0x64]), None);
    }
}
