//! Where a picture or a film says where it was taken. An app that did not make the file, and has no right to know the place,
//! reads zeros there.

use std::sync::Arc;

use bareapk_os::abi::{O_CLOEXEC, O_RDONLY};
use bareapk_os::{Errno, Fd, Os, Remote};

use super::xmp;

/// A position in a file, and a length.
type Range = (u64, u64);
/// Gives bytes of a file, or fewer at its end.
type Read<'a> = &'a dyn Fn(u64, usize) -> Vec<u8>;

/// `Exif.Image.GPSTag`: the position of the list that tells the place.
const GPS: u16 = 0x8825;
/// Bytes of one value for each type of TIFF.
const SIZES: [u64; 13] = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8];
/// Boxes of a film with a place, and those that can have such boxes in them.
const PLACES: [&[u8; 4]; 4] = [b"\xa9xyz", b"loci", b"gps ", b"gps0"];
const FOLDERS: [&[u8; 4]; 3] = [b"moov", b"trak", b"udta"];
/// More boxes than a film has at one level.
const MOST_BOXES: usize = 10_000;

/// The values about the place in EXIF data that begins with the header of TIFF.
fn tiff(data: &[u8]) -> Option<Vec<Range>> {
    let is_big = match data.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let short = |at: usize| -> Option<u16> {
        let bytes = data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if is_big { u16::from_be_bytes(bytes) } else { u16::from_le_bytes(bytes) })
    };
    let long = |at: usize| -> Option<u32> {
        let bytes = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if is_big { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) })
    };
    let entries = |list: usize| {
        let count = usize::from(short(list).unwrap_or(0));
        (0..count).map(move |n| list + 2 + n * 12)
    };
    let list = entries(long(4)? as usize).find(|at| short(*at) == Some(GPS)).and_then(|at| long(at + 8))?;
    let value = |at: usize| {
        let size = SIZES.get(usize::from(short(at + 2)?))?.checked_mul(long(at + 4)?.into())?;
        // A short value stands in the place of its position.
        Some(if size <= 4 { (at as u64 + 8, 4) } else { (long(at + 8)?.into(), size) })
    };
    Some(entries(list as usize).filter_map(value).collect())
}

fn exif(head: &[u8], out: &mut Vec<Range>) {
    // JPEG, WebP and HEIF have the first mark, PNG the second.
    for mark in [&b"Exif\0\0"[..], b"eXIf"] {
        let mut from = 0;
        while let Some(at) = xmp::find(&head[from..], mark) {
            from += at + mark.len();
            let found = tiff(&head[from..]).unwrap_or_default();
            out.extend(found.into_iter().map(|(at, len)| (from as u64 + at, len)));
        }
    }
}

/// The boxes about the place in a part of a film.
fn boxes(read: Read, mut at: u64, end: u64, depth: usize, out: &mut Vec<Range>) {
    for _ in 0..MOST_BOXES {
        let head = read(at, 16);
        let Some((size, rest)) = head.split_first_chunk::<4>() else { return };
        let Some((name, rest)) = rest.split_first_chunk::<4>() else { return };
        let (len, start) = match (u32::from_be_bytes(*size), rest.first_chunk::<8>()) {
            // The last box goes to the end.
            (0, _) => (end - at, 8),
            (1, Some(long)) => (u64::from_be_bytes(*long), 16),
            (size, _) => (u64::from(size), 8),
        };
        let Some(next) = at.checked_add(len).filter(|next| len >= start && *next <= end) else { return };
        if PLACES.contains(&name) {
            out.push((at + start, len - start));
        } else if FOLDERS.contains(&name) && depth > 0 {
            boxes(read, at + start, next, depth - 1, out);
        }
        at = next;
    }
}

/// All that tells the place. `head` is the beginning of the file.
fn places(head: &[u8], size: u64, is_film: bool, read: Read) -> Vec<Range> {
    let mut out = Vec::new();
    exif(head, &mut out);
    out.extend(xmp::places_in(head).into_iter().map(|part| (part.start as u64, part.len() as u64)));
    if is_film {
        boxes(read, 0, size, FOLDERS.len(), &mut out);
    }
    out
}

/// Puts zeros over the part of `buf` that lies in one of the ranges. `at` is its position in the file.
fn blank(buf: &mut [u8], at: u64, ranges: &[Range]) {
    let end = at + buf.len() as u64;
    for (start, len) in ranges {
        let (from, to) = ((*start).max(at), start.saturating_add(*len).min(end));
        if from < to {
            buf[(from - at) as usize..(to - at) as usize].fill(0);
        }
    }
}

struct Hidden {
    os: Arc<Os>,
    file: Fd,
    ranges: Vec<Range>,
}

impl Remote for Hidden {
    fn size(&self) -> Result<u64, Errno> {
        self.os.fstat(self.file).map(|stat| stat.size as u64)
    }

    fn read(&self, buf: &mut [u8], at: u64) -> Result<usize, Errno> {
        let mut done = 0;
        while done < buf.len() {
            let position = i64::try_from(at + done as u64).map_err(|_| Errno::EINVAL)?;
            match self.os.pread(self.file, &mut buf[done..], position)? {
                0 => break,
                count => done += count,
            }
        }
        blank(&mut buf[..done], at, &self.ranges);
        Ok(done)
    }

    fn write(&self, _: &[u8], _: u64) -> Result<usize, Errno> {
        Err(Errno::EBADF)
    }

    fn sync(&self) -> Result<(), Errno> {
        Ok(())
    }

    fn close(&self) {
        // Nobody else has this descriptor.
        let _ = self.os.close(self.file);
    }
}

/// Opens a file to read it without the place.
pub(super) fn open(os: &Arc<Os>, path: &str, is_film: bool) -> Result<Fd, Errno> {
    let file = os.open(path, O_RDONLY | O_CLOEXEC, 0)?;
    let read = |at: u64, len: usize| {
        let mut buf = vec![0; len];
        let count = i64::try_from(at).map_or(0, |at| os.pread(file, &mut buf, at).unwrap_or(0));
        buf.truncate(count);
        buf
    };
    let size = os.fstat(file)?.size as u64;
    let head = read(0, super::facts::HEAD.min(size as usize));
    let ranges = places(&head, size, is_film, &read);
    if ranges.is_empty() {
        return Ok(file);
    }
    let hidden = Hidden { os: os.clone(), file, ranges };
    os.open_remote(Box::new(hidden), O_RDONLY | O_CLOEXEC)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(data: &[u8]) -> String {
        String::from_utf8_lossy(data).replace('\0', ".")
    }

    #[test]
    fn photos_lose_their_place() {
        // One list with the position of the other, which has a letter for north and three fractions.
        let mut tiff = b"MM\0\x2a\0\0\0\x08\0\x02\x01\x12\0\x03\0\0\0\x01\0\x01\0\0".to_vec();
        tiff.extend(b"\x88\x25\0\x04\0\0\0\x01\0\0\0\x26\0\0\0\0");
        assert_eq!(tiff.len(), 0x26);
        tiff.extend(b"\0\x02\0\x01\0\x02\0\0\0\x02N\0\0\0\0\x02\0\x05\0\0\0\x01\0\0\0\x44\0\0\0\0");
        assert_eq!(tiff.len(), 0x44);
        tiff.extend(b"53535353rest");
        let mut photo = [b"\xff\xd8\xff\xe1..Exif\0\0", &tiff[..]].concat();
        let ranges = places(&photo, photo.len() as u64, false, &|_, _| Vec::new());
        assert_eq!(ranges, [(12 + 0x30, 4), (12 + 0x44, 8)]);
        blank(&mut photo, 0, &ranges);
        assert!(text(&photo).ends_with("........rest") && !text(&photo).contains('N'));
        // Damaged data hides nothing and breaks nothing.
        for len in 0..tiff.len() {
            exif(&[b"Exif\0\0", &tiff[..len]].concat(), &mut Vec::new());
        }
    }

    #[test]
    fn films_lose_their_place() {
        let one = |name: &[u8], body: &[u8]| {
            [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat()
        };
        let place = one(b"\xa9xyz", b"\0\x12\x15\xc7+58.0000+011.0000/");
        let moov = one(b"moov", &[one(b"mvhd", b"1234"), one(b"udta", &place)].concat());
        for zero in [false, true] {
            let mut film = [one(b"ftyp", b"isom"), one(b"mdat", b"data"), moov.clone()].concat();
            if zero {
                // The last box can leave its length open.
                film[24..28].fill(0);
            }
            let copy = film.clone();
            let read = |at: u64, len: usize| {
                copy.get(at as usize..).map_or(Vec::new(), |rest| rest[..len.min(rest.len())].to_vec())
            };
            let ranges = places(&film, film.len() as u64, true, &read);
            assert_eq!(ranges.len(), 1);
            // A part of the file is read as the whole.
            let mut part = film[50..].to_vec();
            blank(&mut part, 50, &ranges);
            blank(&mut film, 0, &ranges);
            assert_eq!(film[50..], part);
            assert!(!text(&film).contains("58.0") && text(&film).contains("mvhd1234"));
        }
        let endless = |_: u64, _: usize| vec![0, 0, 0, 8, b'f', b'r', b'e', b'e', 0, 0, 0, 0, 0, 0, 0, 0];
        boxes(&endless, 0, u64::MAX, 3, &mut Vec::new());
    }
}
