//! Pictures of the screen for a controller.

use bareapk_control::{Failure, FailureKind, Payload, Reply};

use super::Runtime;
use crate::screen::{self, Picture, Shot};

fn png(picture: &Picture) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, picture.width, picture.height);
    // The screen has no transparent parts, so its fourth byte says nothing.
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_compression(png::Compression::Fast);
    let pixels: Vec<u8> = picture.pixels.as_chunks().0.iter().flat_map(|[r, g, b, _]| [*r, *g, *b]).collect();
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(out)
}

impl Runtime {
    pub(super) fn screenshot(&self, raw: bool, hide_secure: bool) -> Result<(Reply, Payload), Failure> {
        let screen = screen::of(&self.vm);
        // Right after the start there is no picture yet. An app without a window never has one.
        screen.wait_for_first(super::PATIENCE);
        self.wait_for_pages();
        let shot = screen.picture(&self.session, hide_secure);
        let Shot { picture, is_secure } =
            shot.ok_or_else(|| Failure::new(FailureKind::Unsupported, "the app has drawn nothing"))?;
        let (width, height) = (picture.width, picture.height);
        let bytes = if raw {
            picture.pixels
        } else {
            png(&picture)
                .map_err(|e| Failure::new(FailureKind::Internal, format!("cannot write a PNG: {e}")))?
        };
        Ok((Reply::Screenshot { width, height, is_secure }, bytes))
    }
}
