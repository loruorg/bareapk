//! Pictures as PNG files.

use bareapk_control::{Failure, FailureKind};

use crate::Result;

/// RGBA pixels that are not multiplied with their alpha, as a PNG file.
pub fn png(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let written = encoder.write_header().and_then(|mut writer| {
        writer.write_image_data(pixels)?;
        writer.finish()
    });
    let failed = |error| Failure::new(FailureKind::Internal, format!("cannot make the PNG: {error}"));
    written.map(|()| bytes).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_come_back() {
        let pixels = [1, 2, 3, 4, 250, 251, 252, 0];
        let file = png(2, 1, &pixels).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info().unwrap();
        let mut back = [0; 8];
        reader.next_frame(&mut back).unwrap();
        assert_eq!(back, pixels);
        assert_eq!(png(2, 2, &pixels).unwrap_err().kind, FailureKind::Internal);
    }
}
