//! What a screen shows.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

/// Rows from the top, each pixel with red, green and blue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 3]>,
}

impl Picture {
    /// `pixel` makes the color from the bytes of one pixel. None when there are too few bytes.
    pub(crate) fn new<const N: usize>(
        (width, height): (u32, u32),
        bytes: &[u8],
        pixel: impl Fn(&[u8; N]) -> [u8; 3],
    ) -> Option<Self> {
        let count = width as usize * height as usize;
        let pixels: Vec<_> = bytes.as_chunks().0.iter().take(count).map(pixel).collect();
        (pixels.len() == count).then_some(Self { width, height, pixels })
    }

    /// Reads the kind of PPM file that has binary numbers.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn from_ppm(file: &[u8]) -> Option<Self> {
        // The kind, the width, the height and the largest value, each with white space after it.
        let mut words = file.splitn(5, u8::is_ascii_whitespace);
        let number = |word: Option<&[u8]>| str::from_utf8(word?).ok()?.parse::<u32>().ok();
        let is_known = words.next()? == b"P6";
        let size = (number(words.next())?, number(words.next())?);
        let is_known = is_known && number(words.next())? == 255;
        is_known.then(|| Self::new(size, words.next()?, |pixel: &[u8; 3]| *pixel))?
    }

    /// Reads a PNG file.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn open(path: &Path) -> Option<Self> {
        let mut decoder = png::Decoder::new(std::io::BufReader::new(File::open(path).ok()?));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().ok()?;
        let mut bytes = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut bytes).ok()?;
        let size = (info.width, info.height);
        match info.color_type {
            png::ColorType::Rgb => Self::new(size, &bytes, |pixel: &[u8; 3]| *pixel),
            png::ColorType::Rgba => Self::new(size, &bytes, |[r, g, b, _]| [*r, *g, *b]),
            _ => None,
        }
    }

    pub fn color(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        (x < self.width).then(|| self.pixels.get(y as usize * self.width as usize + x as usize).copied())?
    }

    /// A part of the picture, as far as it is there.
    pub fn part(&self, (x, y): (u32, u32), (width, height): (u32, u32)) -> Self {
        let (right, bottom) = ((x + width).min(self.width), (y + height).min(self.height));
        let (x, y) = (x.min(right), y.min(bottom));
        let rows =
            self.pixels.chunks_exact(self.width.max(1) as usize).take(bottom as usize).skip(y as usize);
        let pixels = rows.flat_map(|row| &row[x as usize..right as usize]).copied().collect();
        Self { width: right - x, height: bottom - y, pixels }
    }

    /// How many of 1000 pixels are different. All are when the sizes are.
    pub fn difference(&self, other: &Self) -> usize {
        if (self.width, self.height) != (other.width, other.height) {
            return 1000;
        }
        let count = self.pixels.iter().zip(&other.pixels).filter(|(a, b)| a != b).count();
        count * 1000 / self.pixels.len().max(1)
    }

    /// Writes a PNG file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let failed = |error: &dyn std::fmt::Display| format!("cannot write {}: {error}", path.display());
        let file = File::create(path).map_err(|e| failed(&e))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), self.width, self.height);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().map_err(|e| failed(&e))?;
        writer.write_image_data(self.pixels.as_flattened()).map_err(|e| failed(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_and_differences() {
        let all = Picture::new((4, 3), &(0..36).collect::<Vec<u8>>(), |p: &[u8; 3]| *p).unwrap();
        assert_eq!((all.color(1, 2), all.color(4, 0), all.color(0, 3)), (Some([27, 28, 29]), None, None));
        let part = all.part((2, 1), (9, 1));
        assert_eq!((part.width, part.height, part.color(0, 0)), (2, 1, Some([18, 19, 20])));
        assert_eq!(all.part((9, 9), (1, 1)).pixels.len(), 0);
        let mut other = all.clone();
        other.pixels[0] = [9; 3];
        assert_eq!((all.difference(&all), all.difference(&other), all.difference(&part)), (0, 83, 1000));
        assert!(Picture::new((4, 4), &[0; 36], |p: &[u8; 3]| *p).is_none());
    }

    #[test]
    fn files() {
        let picture = Picture { width: 2, height: 1, pixels: vec![[1, 2, 3], [32, 10, 255]] };
        assert_eq!(Picture::from_ppm(b"P6\n2 1\n255\n\x01\x02\x03 \n\xff").as_ref(), Some(&picture));
        assert_eq!(Picture::from_ppm(b"P6\n2 1\n255\n\x01"), None);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("picture.png");
        picture.save(&file).unwrap();
        assert_eq!(Picture::open(&file), Some(picture));
        assert_eq!(Picture::open(&folder.path().join("none.png")), None);
    }
}
