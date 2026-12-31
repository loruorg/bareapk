//! Pixels in the memory of the app: their form, and how their rows lie.

use crate::gl;

/// The form of pixels in the memory of the app.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Outside {
    pub format: u32,
    pub ty: u32,
}

impl Outside {
    /// How many numbers a pixel has.
    pub fn components(self) -> usize {
        match self.format {
            gl::RED
            | gl::RED_INTEGER
            | gl::LUMINANCE
            | gl::ALPHA
            | gl::DEPTH_COMPONENT
            | gl::STENCIL_INDEX => 1,
            gl::RG | gl::RG_INTEGER | gl::LUMINANCE_ALPHA | gl::DEPTH_STENCIL => 2,
            gl::RGB | gl::RGB_INTEGER | gl::SRGB_EXT => 3,
            _ => 4,
        }
    }

    /// Bytes of a pixel. 0 for a type that does not exist.
    pub fn bytes(self) -> usize {
        match self.ty {
            gl::UNSIGNED_BYTE | gl::BYTE => self.components(),
            gl::UNSIGNED_SHORT | gl::SHORT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES => 2 * self.components(),
            gl::UNSIGNED_INT | gl::INT | gl::FLOAT => 4 * self.components(),
            gl::UNSIGNED_SHORT_5_6_5 | gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1 => 2,
            gl::UNSIGNED_INT_2_10_10_10_REV | gl::UNSIGNED_INT_10F_11F_11F_REV => 4,
            gl::UNSIGNED_INT_5_9_9_9_REV | gl::UNSIGNED_INT_24_8 => 4,
            gl::FLOAT_32_UNSIGNED_INT_24_8_REV => 8,
            _ => 0,
        }
    }
}

/// How pixels lie in the memory of the app.
#[derive(Clone, Copy, Debug)]
pub struct Store {
    pub alignment: u32,
    /// Pixels in a row, if it is not the width of the picture.
    pub row_length: u32,
    pub image_height: u32,
    pub skip_pixels: u32,
    pub skip_rows: u32,
    pub skip_images: u32,
}

impl Default for Store {
    fn default() -> Self {
        Self { alignment: 4, row_length: 0, image_height: 0, skip_pixels: 0, skip_rows: 0, skip_images: 0 }
    }
}

/// Bytes from one row to the next, and from one picture to the next.
pub fn strides(store: &Store, o: Outside, width: u32, height: u32) -> (usize, usize) {
    let length = if store.row_length > 0 { store.row_length } else { width } as usize;
    let row = (length * o.bytes()).next_multiple_of(store.alignment as usize);
    let rows = if store.image_height > 0 { store.image_height } else { height } as usize;
    (row, row * rows)
}
