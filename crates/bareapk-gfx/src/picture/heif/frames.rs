//! The decoders for the frames.

use super::{Coding, Frame, VIDEO};
use crate::picture::sequence;

pub fn hevc(record: &[u8], data: &[u8]) -> Result<Frame, String> {
    use rust_h265::{DecodeLimits, Decoder, PixelData, parse_hvcc, parse_nal};
    const LIMITS: DecodeLimits =
        DecodeLimits { max_picture_pixels: 1 << 27, max_picture_memory_bytes: 1 << 31 };
    let text = |e: rust_h265::DecodeError| e.to_string();
    let mut decoder = Decoder::with_limits(LIMITS).with_threads(1);
    let short = || "the record of the decoder is too short".to_string();
    let length = record.get(21).ok_or_else(short)? & 3;
    let mut at = 23;
    let mut coding = None;
    let number = |at: usize| {
        let pair = record.get(at..at + 2).ok_or_else(short)?;
        Ok::<usize, String>(usize::from(u16::from_be_bytes([pair[0], pair[1]])))
    };
    for _ in 0..*record.get(22).ok_or_else(short)? {
        let count = number(at + 1)?;
        at += 3;
        for _ in 0..count {
            let size = number(at)?;
            let unit = record.get(at + 2..at + 2 + size).ok_or_else(short)?;
            coding = coding.or_else(|| sequence::coding(unit));
            decoder.decode_nal(&parse_nal(unit).ok_or_else(short)?).map_err(text)?;
            at += 2 + size;
        }
    }
    let mut frame = None;
    for unit in parse_hvcc(data, length + 1) {
        frame = frame.or(decoder.decode_nal(&unit).map_err(text)?);
    }
    let frame = match frame {
        Some(frame) => frame,
        None => decoder.flush().ok_or("there is no frame")?,
    };
    let plane = |p: PixelData| match p {
        PixelData::U8(v) => v.into_iter().map(u16::from).collect(),
        PixelData::U16(v) => v,
    };
    Ok(Frame {
        planes: [plane(frame.y), plane(frame.u), plane(frame.v)],
        width: frame.width as usize,
        height: frame.height as usize,
        small: match frame.chroma_format_idc {
            0 => None,
            1 => Some((1, 1)),
            2 => Some((1, 0)),
            _ => Some((0, 0)),
        },
        depth: frame.bit_depth,
        coding: Some(coding.unwrap_or(VIDEO)),
    })
}

pub fn av1(record: &[u8], data: &[u8]) -> Result<Frame, String> {
    use gamut_av1::Av1Decoder;
    let decoder = Av1Decoder::new();
    // The head of the sequence is in the data of the frame, or only in the record.
    let whole;
    let data = match decoder.inspect(data) {
        Ok(_) => data,
        Err(_) => {
            whole = [record.get(4..).unwrap_or_default(), data].concat();
            &whole
        }
    };
    let color = decoder.inspect(data).map_err(|e| e.to_string())?.sequence.color;
    let frame = decoder.decode16(data).map_err(|e| e.to_string())?;
    let sizes = frame.plane_extents();
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    let shift = |whole: usize, part: u32| u32::from((part as usize) < whole);
    let small = (sizes[1].0 > 0).then(|| (shift(width, sizes[1].0), shift(height, sizes[1].1)));
    Ok(Frame {
        planes: frame.planes().map(<[u16]>::to_vec),
        width,
        height,
        small,
        depth: frame.bit_depth() as u8,
        coding: Some(Coding { matrix: color.cicp.matrix_coefficients, full: color.cicp.full_range }),
    })
}
