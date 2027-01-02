//! EXIF data: which side of a photo is up, and when it was taken.

use super::extras::Orientation;
use super::isobmff::{self, Container};

/// Tags of the first directory: the orientation, and the place of the directory about the photo.
const ORIENTATION: u16 = 0x0112;
const PHOTO: u16 = 0x8769;
/// Tags of that one: when the photo was taken, the time zone, and the part of a second.
const TAKEN: u16 = 0x9003;
const ZONE: u16 = 0x9011;
const PART: u16 = 0x9291;

/// When a photo was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken {
    /// Milliseconds from 1970 by the clock of the camera, as if it showed the time of Greenwich.
    pub clock: i64,
    /// Milliseconds that this clock is ahead of Greenwich, if the camera knew it.
    pub zone: Option<i64>,
}

impl Taken {
    /// Looks into JPEG, WebP, HEIF and AVIF files.
    pub fn read(bytes: &[u8]) -> Option<Taken> {
        let item;
        let data = if isobmff::detect(bytes).is_some() {
            item = Container::open(bytes)?.exif()?;
            // The place of the data stands before it.
            let start = u32::from_be_bytes(*item.first_chunk()?) as usize;
            item.get(start.checked_add(4)?..)?
        } else {
            find(bytes)?
        };
        Exif::open(data)?.taken()
    }
}

/// The EXIF data of a JPEG or WebP file.
fn find(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg(bytes)
    } else if bytes.starts_with(b"RIFF") {
        webp(bytes)
    } else {
        None
    }
}

pub(super) fn orientation(bytes: &[u8]) -> Option<Orientation> {
    Exif::open(find(bytes)?)?.orientation()
}

fn jpeg(bytes: &[u8]) -> Option<&[u8]> {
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

fn webp(bytes: &[u8]) -> Option<&[u8]> {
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

struct Exif<'a> {
    data: &'a [u8],
    /// The last byte of a number is the largest one.
    little: bool,
}

impl<'a> Exif<'a> {
    fn open(data: &'a [u8]) -> Option<Self> {
        match data.get(..2)? {
            b"II" => Some(Exif { data, little: true }),
            b"MM" => Some(Exif { data, little: false }),
            _ => None,
        }
    }

    fn short(&self, at: usize) -> Option<u16> {
        let b = *self.data.get(at..)?.first_chunk()?;
        Some(if self.little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }

    fn long(&self, at: usize) -> Option<usize> {
        let b = *self.data.get(at..)?.first_chunk()?;
        Some(if self.little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) } as usize)
    }

    /// Where the entry with a tag is in a directory.
    fn entry(&self, directory: usize, tag: u16) -> Option<usize> {
        let count = usize::from(self.short(directory)?);
        let first = directory.checked_add(2)?;
        (0..count).map(|i| first + i * 12).find(|at| self.short(*at) == Some(tag))
    }

    fn orientation(&self) -> Option<Orientation> {
        let value = self.short(self.entry(self.long(4)?, ORIENTATION)? + 8)?;
        Orientation::from_number(value)
    }

    /// Text of an entry. Short ones stand in the entry itself.
    fn text(&self, directory: usize, tag: u16) -> Option<&'a str> {
        let entry = self.entry(directory, tag)?;
        let len = self.long(entry + 4)?;
        let at = if len <= 4 { entry + 8 } else { self.long(entry + 8)? };
        let text = std::str::from_utf8(self.data.get(at..at.checked_add(len)?)?).ok()?;
        Some(text.trim_end_matches('\0').trim())
    }

    fn taken(&self) -> Option<Taken> {
        let photo = self.long(self.entry(self.long(4)?, PHOTO)? + 8)?;
        let clock = clock(self.text(photo, TAKEN)?)? + self.text(photo, PART).map_or(0, millis);
        Some(Taken { clock, zone: self.text(photo, ZONE).and_then(zone) })
    }
}

/// `2024:02:29 10:15:00`. Some programs write other signs between the numbers.
fn clock(text: &str) -> Option<i64> {
    let mut numbers = text.split(|c: char| !c.is_ascii_digit()).map(|n| n.parse::<i64>().ok());
    let mut next = || numbers.next().flatten();
    let (year, month, day) = (next()?, next()?, next()?);
    let (hour, minute, second) = (next()?, next()?, next()?);
    let is_date = (1..=9999).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day);
    if !is_date || hour > 24 || minute > 59 || second > 60 {
        return None;
    }
    // Years that begin in March have the day that is sometimes missing at their end.
    let year = if month <= 2 { year - 1 } else { year };
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + of_year - 719_468;
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1000)
}

/// The digits behind the second. Android takes three of them or less as milliseconds.
fn millis(text: &str) -> i64 {
    /// More digits than any camera writes.
    const MOST: usize = 9;
    let first = text.get(..text.len().min(MOST)).unwrap_or_default();
    let mut part = first.parse::<u32>().unwrap_or(0);
    while part > 1000 {
        part /= 10;
    }
    part.into()
}

/// `+02:00`
fn zone(text: &str) -> Option<i64> {
    let (sign, rest) = match text.split_at_checked(1)? {
        ("+", rest) => (1, rest),
        ("-", rest) => (-1, rest),
        _ => return None,
    };
    let (hours, minutes) = rest.split_once(':')?;
    Some(sign * (hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().ok()?) * 60_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo that was held on its side, with the time and perhaps the zone.
    fn data(zone: Option<&str>) -> Vec<u8> {
        let texts = [Some((TAKEN, "2024:02:29 10:15:01\0")), zone.map(|z| (ZONE, z))];
        let texts: Vec<_> = texts.into_iter().flatten().collect();
        let mut out = b"II*\0\x08\0\0\0\x02\0".to_vec();
        let entry = |out: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: u32| {
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(count.to_le_bytes());
            out.extend(value.to_le_bytes());
        };
        entry(&mut out, ORIENTATION, 3, 1, 6);
        entry(&mut out, PHOTO, 4, 1, 38);
        out.extend([0; 4]);
        out.extend((texts.len() as u16).to_le_bytes());
        let mut at = 38 + 2 + 12 * texts.len() + 4;
        for (tag, text) in &texts {
            entry(&mut out, *tag, 2, text.len() as u32, at as u32);
            at += text.len();
        }
        out.extend([0; 4]);
        texts.iter().for_each(|(_, text)| out.extend(text.as_bytes()));
        out
    }

    fn jpeg_with(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xe1];
        out.extend((data.len() as u16 + 8).to_be_bytes());
        out.extend(b"Exif\0\0");
        out.extend(data);
        out
    }

    #[test]
    fn a_photo_knows_when_it_was_taken() {
        // 29 February 2024, 10:15:01.
        const CLOCK: i64 = 1_709_201_701_000;
        let file = jpeg_with(&data(Some("-03:30\0")));
        assert_eq!(Taken::read(&file), Some(Taken { clock: CLOCK, zone: Some(-12_600_000) }));
        assert_eq!(orientation(&file), Orientation::from_number(6));
        assert_eq!(Taken::read(&jpeg_with(&data(None))), Some(Taken { clock: CLOCK, zone: None }));
        for end in 0..file.len() {
            // A file that ends early gives less, and no panic.
            let _ = (Taken::read(&file[..end]), orientation(&file[..end]));
        }
        assert_eq!(Taken::read(b"\x89PNG\r\n\x1a\n"), None);
    }

    #[test]
    fn dates_are_counted() {
        assert_eq!(clock("1970:01:01 00:00:00"), Some(0));
        assert_eq!(clock("2000:03:01 00:00:01"), Some(951_868_801_000));
        assert_eq!(clock("1969-12-31T23:59:59"), Some(-1000));
        for wrong in ["", "0000:00:00 00:00:00", "    :  :     :  :  ", "2024:13:01 00:00:00", "2024:01:01"] {
            assert_eq!(clock(wrong), None, "{wrong}");
        }
        assert_eq!((zone("Z"), zone("+01"), zone("+05:45")), (None, None, Some(20_700_000)));
        assert_eq!(["025", "617", "123456789", "", "1é"].map(millis), [25, 617, 123, 0, 0]);
    }
}
