//! VP8 and VP9. Their packets have the pictures in the order in which they are shown.

use vp8_decoder::DecodeError;
use vp9dec::PlaneData;

use super::shorten;
use crate::codec::picture::{Colors, Picture, PictureDecoder, Plane};
use crate::codec::{BadMedia, Result, guard};

#[derive(Default)]
pub struct Vp8(vp8_decoder::Decoder);

impl PictureDecoder for Vp8 {
    fn decode(&mut self, packet: &[u8], time: i64, out: &mut Vec<Picture>) -> Result<()> {
        if packet.is_empty() {
            return Ok(());
        }
        guard("VP8", || {
            let picture = match self.0.decode(packet) {
                Ok(Some(p)) => p,
                // A hidden picture, or one that needs another which was not seen.
                Ok(None) | Err(DecodeError::NeedKeyframe) => return Ok(()),
                Err(e) => return Err(BadMedia::new(e)),
            };
            let (width, height) = (picture.width as usize, picture.height as usize);
            let plane = |data: &[u8], stride: usize, w: usize, h: usize| {
                Plane::new(data.chunks(stride).take(h).flat_map(|row| &row[..w]).copied().collect(), w)
            };
            let (w, h) = (width.div_ceil(2), height.div_ceil(2));
            let color = picture.uv_stride;
            out.push(Picture {
                width,
                height,
                planes: [
                    plane(picture.y, picture.y_stride, width, height),
                    plane(picture.u, color, w, h),
                    plane(picture.v, color, w, h),
                ],
                // The format has only one kind of colors.
                colors: Colors { matrix: 6, ..Colors::default() },
                time,
            });
            Ok(())
        })
    }

    fn finish(&mut self, _: &mut Vec<Picture>) -> Result<()> {
        Ok(())
    }

    fn reset(&mut self) {}
}

#[derive(Default)]
pub struct Vp9(vp9dec::Decoder);

fn plane(data: PlaneData, bits: u8, width: usize, height: usize, step: (usize, usize)) -> Plane {
    let source = width * step.0;
    match data {
        PlaneData::U8(v) if step == (1, 1) => Plane::new(v, width),
        PlaneData::U8(v) => {
            let rows = v.chunks(source).step_by(step.1).take(height);
            shorten(rows.map(|r| r.iter().step_by(step.0).map(|b| u16::from(*b))), 8, width)
        }
        PlaneData::U16(v) => {
            let rows = v.chunks(source).step_by(step.1).take(height);
            shorten(rows.map(|r| r.iter().step_by(step.0).copied()), bits.into(), width)
        }
    }
}

impl PictureDecoder for Vp9 {
    fn decode(&mut self, packet: &[u8], time: i64, out: &mut Vec<Picture>) -> Result<()> {
        if packet.is_empty() {
            return Ok(());
        }
        guard("VP9", || {
            for frame in self.0.decode_frame(packet).map_err(BadMedia::new)? {
                let Some(f) = frame.frame else { continue };
                let (width, height) = (f.width as usize, f.height as usize);
                // Color can have more samples than the picture here has room for.
                let step = (2 - f.subsampling_x as usize, 2 - f.subsampling_y as usize);
                let (w, h) = (width.div_ceil(2), height.div_ceil(2));
                out.push(Picture {
                    width,
                    height,
                    planes: [
                        plane(f.y, f.bit_depth, width, height, (1, 1)),
                        plane(f.u, f.bit_depth, w, h, step),
                        plane(f.v, f.bit_depth, w, h, step),
                    ],
                    colors: Colors::default(),
                    time,
                });
            }
            Ok(())
        })
    }

    fn finish(&mut self, _: &mut Vec<Picture>) -> Result<()> {
        Ok(())
    }

    fn reset(&mut self) {}
}
