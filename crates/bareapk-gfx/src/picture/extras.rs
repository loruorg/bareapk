//! What picture files say besides their pixels: nine-patch data, and which side is up.

use crate::canvas::NinePatch;
use crate::geom::Matrix;

/// Nine-patch data of a PNG file that the resource compiler wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NinePatchFile {
    pub patch: Option<NinePatch>,
    pub insets: Option<Insets>,
}

/// Left, top, right and bottom distances from the edges of the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    /// Where the visible part begins.
    pub optical: [i32; 4],
    /// The outline that throws the shadow.
    pub outline: [i32; 4],
    pub outline_radius: f32,
    pub outline_alpha: i32,
}

/// The type and the content of each chunk of a PNG file.
fn png_chunks(bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = bytes.get(8..).unwrap_or_default();
    std::iter::from_fn(move || {
        let len = u32::from_be_bytes(*rest.first_chunk()?) as usize;
        let kind = rest.get(4..8)?;
        let content = rest.get(8..8usize.checked_add(len)?)?;
        rest = rest.get(8 + len + 4..).unwrap_or_default();
        Some((kind, content))
    })
}

impl NinePatchFile {
    /// Reads the chunks before the pixels. Files of other kinds have none.
    pub fn read(bytes: &[u8]) -> NinePatchFile {
        let mut out = NinePatchFile::default();
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return out;
        }
        for (kind, content) in png_chunks(bytes) {
            let numbers: Vec<[u8; 4]> = content.as_chunks::<4>().0.to_vec();
            let four = |from: usize| std::array::from_fn(|i| i32::from_le_bytes(numbers[from + i]));
            match (kind, content.len()) {
                (b"npTc", _) => out.patch = NinePatch::from_file(content),
                (b"npLb", 16) => out.insets.get_or_insert_default().optical = four(0),
                (b"npOl", 24) => {
                    let insets = out.insets.get_or_insert_default();
                    insets.outline = four(0);
                    insets.outline_radius = f32::from_le_bytes(numbers[4]);
                    insets.outline_alpha = i32::from_le_bytes(numbers[5]) & 0xff;
                }
                (b"IDAT", _) => break,
                _ => {}
            }
        }
        out
    }
}

/// How a camera held the picture, as EXIF data says it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Orientation(u8);

impl Orientation {
    pub fn is_upright(self) -> bool {
        self.0 <= 1
    }

    /// Degrees to the right that turn a picture upright.
    pub fn degrees(self) -> u16 {
        u16::from(self.turns().0) * 90
    }

    /// Width and height change places.
    pub fn swaps(self) -> bool {
        self.0 >= 5
    }

    /// Turns a picture upright. The size is the one after that.
    pub fn matrix(self, width: f32, height: f32) -> Matrix {
        let (w, h) = (width, height);
        let [a, b, c, d, e, f] = match self.0 {
            2 => [-1.0, 0.0, w, 0.0, 1.0, 0.0],
            3 => [-1.0, 0.0, w, 0.0, -1.0, h],
            4 => [1.0, 0.0, 0.0, 0.0, -1.0, h],
            5 => [0.0, 1.0, 0.0, 1.0, 0.0, 0.0],
            6 => [0.0, -1.0, w, 1.0, 0.0, 0.0],
            7 => [0.0, -1.0, w, -1.0, 0.0, h],
            8 => [0.0, 1.0, 0.0, -1.0, 0.0, h],
            _ => return Matrix::IDENTITY,
        };
        Matrix([a, b, c, d, e, f, 0.0, 0.0, 1.0])
    }

    /// Quarter turns to the right that follow after a picture was mirrored, or not, from left to right.
    fn from_turns(turns: u8, mirrored: bool) -> Orientation {
        let numbers = if mirrored { [2, 7, 4, 5] } else { [1, 6, 3, 8] };
        Orientation(numbers[usize::from(turns & 3)])
    }

    fn turns(self) -> (u8, bool) {
        (0..8)
            .map(|i| (i & 3, i > 3))
            .find(|(k, m)| Orientation::from_turns(*k, *m).0 == self.0)
            .unwrap_or((0, false))
    }

    /// One more quarter turn to the left.
    pub(super) fn turned_left(self) -> Orientation {
        let (turns, mirrored) = self.turns();
        Orientation::from_turns(turns + 3, mirrored)
    }

    /// Mirrored after everything else, from left to right or from top to bottom.
    pub(super) fn mirrored(self, sideways: bool) -> Orientation {
        let (turns, mirrored) = self.turns();
        Orientation::from_turns(if sideways { 4 - turns } else { 6 - turns }, !mirrored)
    }

    /// Looks into JPEG, WebP, HEIF and AVIF files. Without a word about it a picture is upright.
    pub fn read(bytes: &[u8]) -> Orientation {
        if super::isobmff::detect(bytes).is_some() {
            return super::isobmff::Container::open(bytes).map(|c| c.orientation()).unwrap_or_default();
        }
        let found = if bytes.starts_with(&[0xff, 0xd8]) {
            jpeg_exif(bytes)
        } else if bytes.starts_with(b"RIFF") {
            webp_exif(bytes)
        } else {
            None
        };
        found.and_then(orientation_of).unwrap_or_default()
    }
}

fn jpeg_exif(bytes: &[u8]) -> Option<&[u8]> {
    let mut rest = &bytes[2..];
    loop {
        let [mark, kind, high, low] = *rest.first_chunk::<4>()?;
        if mark != 0xff || kind == 0xda {
            return None;
        }
        if kind == 0xff {
            rest = &rest[1..];
            continue;
        }
        let len = usize::from(u16::from_be_bytes([high, low]));
        let content = rest.get(4..len + 2)?;
        if kind == 0xe1
            && let Some(tiff) = content.strip_prefix(b"Exif\0\0")
        {
            return Some(tiff);
        }
        rest = &rest[len + 2..];
    }
}

fn webp_exif(bytes: &[u8]) -> Option<&[u8]> {
    let mut rest = bytes.get(12..)?;
    loop {
        let kind = rest.get(..4)?;
        let len = u32::from_le_bytes(rest.get(4..8)?.try_into().ok()?) as usize;
        let content = rest.get(8..8usize.checked_add(len)?)?;
        if kind == b"EXIF" {
            return Some(content.strip_prefix(b"Exif\0\0").unwrap_or(content));
        }
        rest = rest.get(8 + len + len % 2..)?;
    }
}

/// The tag for the orientation in the first directory.
fn orientation_of(tiff: &[u8]) -> Option<Orientation> {
    const TAG: u16 = 0x0112;
    let little = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let short = |at: usize| {
        let b = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let long = |at: usize| {
        let (a, b) = (u32::from(short(at)?), u32::from(short(at + 2)?));
        Some(if little { a | b << 16 } else { a << 16 | b })
    };
    let directory = long(4)? as usize;
    let count = usize::from(short(directory)?);
    let entry = (0..count).map(|i| directory + 2 + i * 12).find(|at| short(*at) == Some(TAG))?;
    let value = short(entry + 8)?;
    (1..=8).contains(&value).then_some(Orientation(value as u8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::pt;

    #[test]
    fn reads_the_orientation() {
        let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0".to_vec();
        assert_eq!(orientation_of(&tiff), Some(Orientation(6)));
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xe1, 0, (tiff.len() + 8) as u8];
        jpeg.extend(b"Exif\0\0");
        jpeg.extend(&tiff);
        assert_eq!(Orientation::read(&jpeg), Orientation(6));
        assert!(Orientation::read(&jpeg[..20]).is_upright());
        tiff[19] = 9;
        assert_eq!(orientation_of(&tiff), None);
    }

    #[test]
    fn turns_all_corners_into_the_picture() {
        for number in 1..=8 {
            let o = Orientation(number);
            // The file has 3 x 2 pixels.
            let (w, h) = if o.swaps() { (2.0, 3.0) } else { (3.0, 2.0) };
            let m = o.matrix(w, h);
            let all = m.map_rect(&crate::geom::Rect::new(0.0, 0.0, 3.0, 2.0));
            assert_eq!(all, crate::geom::Rect::new(0.0, 0.0, w, h), "{number}");
        }
        assert_eq!(Orientation(6).matrix(2.0, 3.0).map_point(pt(0.0, 0.0)), pt(2.0, 0.0));
    }

    #[test]
    fn reads_nine_patch_chunks() {
        let patch =
            NinePatch { columns: vec![1, 2], rows: vec![1, 2], colors: vec![1; 9], padding: [1, 1, 1, 1] };
        let mut content = patch.to_memory();
        content[4..].as_chunks_mut::<4>().0.iter_mut().for_each(|w| w.reverse());
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8], content: &[u8]| {
            file.extend((content.len() as u32).to_be_bytes());
            file.extend(kind);
            file.extend(content);
            file.extend([0; 4]);
        };
        chunk(b"npTc", &content);
        let outline: Vec<u8> =
            [1, 2, 3, 4, 2.5f32.to_bits(), 0x1ff].iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
        chunk(b"npOl", &outline);
        chunk(b"IDAT", &[]);
        let read = NinePatchFile::read(&file);
        assert_eq!(read.patch, Some(patch));
        let insets = read.insets.unwrap();
        assert_eq!((insets.outline, insets.outline_radius, insets.outline_alpha), ([1, 2, 3, 4], 2.5, 255));
        assert_eq!(NinePatchFile::read(b"GIF89a"), NinePatchFile::default());
    }

    #[test]
    fn turns_and_mirrors_follow_each_other() {
        let upright = Orientation::default();
        let left = upright.turned_left();
        assert_eq!((left, left.turned_left()), (Orientation(8), Orientation(3)));
        assert_eq!((upright.mirrored(true), upright.mirrored(false)), (Orientation(2), Orientation(4)));
        // The matrix of both steps is the one of the result.
        let size = (30.0, 20.0);
        for start in 1..=8 {
            let first = Orientation(start);
            let both = first.turned_left();
            let (w, h) = if first.swaps() { (size.1, size.0) } else { size };
            let p = pt(7.0, 3.0);
            let middle = first.matrix(w, h).map_point(p);
            let step = pt(middle.y, w - middle.x);
            let (w, h) = if both.swaps() { (size.1, size.0) } else { size };
            assert_eq!(both.matrix(w, h).map_point(p), step, "{start}");
        }
    }
}
