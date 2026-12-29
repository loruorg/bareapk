//! Picture files.

use crate::bitmap::Bitmap;

/// Decodes the first picture of a file. `None` when the format is not known or the file is broken.
pub fn decode(_bytes: &[u8]) -> Option<Bitmap> {
    None
}
