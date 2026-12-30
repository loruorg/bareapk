//! Files that a script asks for by a description: sounds and pictures.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_files() {
        let sound = tone(441, 100);
        assert_eq!((sound.len(), &sound[..4], &sound[8..12]), (44 + 8820, &b"RIFF"[..], &b"WAVE"[..]));
        // A quarter of a wave has 25 samples.
        assert_eq!(i16::from_le_bytes([sound[44 + 50], sound[44 + 51]]), 8000);
        assert_eq!(&image(4, 3).unwrap()[1..4], b"PNG");
    }
}
