//! What a phone writes into the file of a photo beside the picture: its maker, when and where it was taken, and how.

use bareapk_control::phone::Facing;

use super::data::Data;
use super::of_phone::Lens;
use crate::dates::date_of;
use crate::session::Session;

/// What belongs to a file that is made of the next picture of a surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Note {
    /// From 1 to 100.
    pub quality: u8,
    exif: Vec<u8>,
}

/// Types of values, by their numbers in such a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Byte = 1,
    Text = 2,
    Short = 3,
    Long = 4,
    /// Two numbers, one above the other.
    Ratio = 5,
    Bytes = 7,
}

/// A value with its number, its type, how many there are, and their bytes.
struct Entry(u16, Kind, u32, Vec<u8>);

/// Values that stand together. Their numbers count up.
#[derive(Default)]
struct Folder(Vec<Entry>);

impl Folder {
    fn text(&mut self, tag: u16, text: &str) -> &mut Self {
        let bytes = [text.as_bytes(), &[0]].concat();
        self.put(tag, Kind::Text, bytes.len(), bytes)
    }

    fn short(&mut self, tag: u16, value: u16) -> &mut Self {
        self.put(tag, Kind::Short, 1, value.to_le_bytes().into())
    }

    fn long(&mut self, tag: u16, value: u32) -> &mut Self {
        self.put(tag, Kind::Long, 1, value.to_le_bytes().into())
    }

    fn ratios(&mut self, tag: u16, values: &[(u32, u32)]) -> &mut Self {
        let bytes =
            values.iter().flat_map(|(above, below)| [above.to_le_bytes(), below.to_le_bytes()]).flatten();
        self.put(tag, Kind::Ratio, values.len(), bytes.collect())
    }

    fn ratio(&mut self, tag: u16, value: f64, below: u32) -> &mut Self {
        self.ratios(tag, &[ratio(value, below)])
    }

    fn bytes(&mut self, tag: u16, bytes: &[u8]) -> &mut Self {
        self.put(tag, Kind::Bytes, bytes.len(), bytes.into())
    }

    fn put(&mut self, tag: u16, kind: Kind, count: usize, bytes: Vec<u8>) -> &mut Self {
        self.0.push(Entry(tag, kind, count as u32, bytes));
        self
    }

    /// Its bytes for the place `at` in the file, and the place of the folder behind it. Long values stand behind the list.
    fn write(&self, at: u32, next: u32) -> Vec<u8> {
        let mut behind = Vec::new();
        let list = 2 + 12 * self.0.len() as u32 + 4;
        let mut out = (self.0.len() as u16).to_le_bytes().to_vec();
        for Entry(tag, kind, count, bytes) in &self.0 {
            out.extend(tag.to_le_bytes());
            out.extend((*kind as u16).to_le_bytes());
            out.extend(count.to_le_bytes());
            if bytes.len() <= 4 {
                out.extend(bytes);
                out.resize(out.len() + 4 - bytes.len(), 0);
            } else {
                out.extend((at + list + behind.len() as u32).to_le_bytes());
                behind.extend(bytes);
                behind.resize(behind.len().next_multiple_of(2), 0);
            }
        }
        out.extend(next.to_le_bytes());
        out.extend(behind);
        out
    }

    fn length(&self) -> u32 {
        self.write(0, 0).len() as u32
    }
}

fn ratio(value: f64, below: u32) -> (u32, u32) {
    ((value * f64::from(below)).round().clamp(0.0, f64::from(u32::MAX)) as u32, below)
}

/// A moment on a clock: `2024:02:29 10:15:00`.
fn clock(seconds: i64) -> (String, String) {
    let ((year, month, day), of_day) = (date_of(seconds.div_euclid(86_400)), seconds.rem_euclid(86_400));
    (
        format!("{year:04}:{month:02}:{day:02}"),
        format!("{:02}:{:02}:{:02}", of_day / 3600, of_day / 60 % 60, of_day % 60),
    )
}

/// Where the app says that the photo was taken: degrees north and east, and meters.
fn place(data: &Data) -> Option<Folder> {
    let [north, east, high] = data.all::<f64>("jpeg.gpsCoordinates").try_into().ok()?;
    let parts = |degrees: f64| {
        let degrees = degrees.abs();
        let minutes = degrees.fract() * 60.0;
        [(degrees as u32, 1), (minutes as u32, 1), ratio(minutes.fract() * 60.0, 10_000)]
    };
    let mut all = Folder::default();
    all.put(0, Kind::Byte, 4, vec![2, 3, 0, 0])
        .text(1, if north < 0.0 { "S" } else { "N" })
        .ratios(2, &parts(north))
        .text(3, if east < 0.0 { "W" } else { "E" })
        .ratios(4, &parts(east))
        .put(5, Kind::Byte, 1, vec![u8::from(high < 0.0)])
        .ratio(6, high.abs(), 1000);
    let time = data.get::<i64>("jpeg.gpsTimestamp");
    if let Some(time) = time {
        let of_day = time.rem_euclid(86_400) as u32;
        all.ratios(7, &[(of_day / 3600, 1), (of_day / 60 % 60, 1), (of_day % 60, 1)]);
    }
    let way = data.all::<u8>("jpeg.gpsProcessingMethod");
    if !way.is_empty() {
        let way: Vec<u8> = way.into_iter().take_while(|byte| *byte != 0).collect();
        all.bytes(0x1b, &[&b"ASCII\0\0\0"[..], &way].concat());
    }
    if let Some(time) = time {
        all.text(0x1d, &clock(time).0);
    }
    Some(all)
}

/// A photo that is made now.
pub(super) struct Photo<'a> {
    pub data: &'a Data,
    pub size: (u32, u32),
    pub zoom: f32,
    /// A small picture of it as a JPEG file. It can be empty.
    pub small: Vec<u8>,
}

impl Note {
    pub(super) fn new(session: &Session, lens: &Lens, photo: Photo<'_>) -> Self {
        let now = session.os.wall();
        let zone = bareapk_shell::ahead_of_greenwich(&session.os, now.sec);
        let text = |name: &str| session.os.property(name).unwrap_or_default();
        let maker = [text("ro.product.manufacturer"), text("ro.product.model")];
        let quality = photo.data.get::<u8>("jpeg.quality").unwrap_or(95).clamp(1, 100);
        Self { quality, exif: block(lens, &photo, maker, (now.sec, now.nsec / 1_000_000), zone) }
    }

    /// Puts it into a JPEG file, in the place of the block by which programs on computers know one.
    pub fn put(&self, file: &[u8]) -> Vec<u8> {
        /// A block says its length with two bytes.
        const MOST: usize = 0xffff - 2;
        let Some((start, rest)) = file.split_first_chunk::<2>() else { return Vec::new() };
        let exif = [&b"Exif\0\0"[..], &self.exif].concat();
        if exif.len() > MOST {
            return file.to_vec();
        }
        let rest = match rest {
            [0xff, 0xe0, high, low, ..] => rest.get(2 + usize::from(u16::from_be_bytes([*high, *low]))..),
            _ => None,
        }
        .unwrap_or(rest);
        let length = (exif.len() as u16 + 2).to_be_bytes();
        [&start[..], &[0xff, 0xe1], &length, &exif, rest].concat()
    }
}

/// The values as a file of the type TIFF, which is what EXIF is.
fn block(
    lens: &Lens,
    photo: &Photo<'_>,
    [maker, model]: [String; 2],
    (seconds, millis): (i64, i64),
    zone: i64,
) -> Vec<u8> {
    let Photo { data, size: (width, height), zoom, small } = photo;
    let (date, time) = clock(seconds + zone);
    let (date, millis) = (format!("{date} {time}"), format!("{millis:03}"));
    let sign = if zone < 0 { '-' } else { '+' };
    let zone = format!("{sign}{:02}:{:02}", zone.abs() / 3600, zone.abs() / 60 % 60);
    let usual = lens.usual_lens();
    let focal = data.get::<f32>("lens.focalLength").unwrap_or(usual.0);
    let aperture = data.get::<f32>("lens.aperture").unwrap_or(usual.1);
    let exposure = data.get::<i64>("sensor.exposureTime").unwrap_or(10_000_000) as f64 / 1e9;
    let speed = data.get::<i32>("sensor.sensitivity").unwrap_or(100).clamp(1, 0xffff) as u16;
    // Fired because the app wants it, not fired because it does not, and no flash at all.
    let has_fired = data.get::<u8>("flash.mode") == Some(1) || data.get::<u8>("control.aeMode") == Some(3);
    let flash = match (lens.has_flash, has_fired) {
        (true, true) => 0x09,
        (true, false) => 0x10,
        (false, _) => 0x20,
    };
    let stops = |value: f64| 2.0 * value.log2();
    let mut how = Folder::default();
    how.ratios(0x829a, &[((exposure * 1e6).round() as u32, 1_000_000)])
        .ratio(0x829d, aperture.into(), 100)
        .short(0x8822, 2)
        .short(0x8827, speed)
        .bytes(0x9000, b"0232")
        .text(0x9003, &date)
        .text(0x9004, &date)
        .text(0x9010, &zone)
        .text(0x9011, &zone)
        .text(0x9012, &zone)
        .bytes(0x9101, &[1, 2, 3, 0])
        .ratio(0x9202, stops(aperture.into()), 100)
        .ratio(0x9205, stops(aperture.into()), 100)
        .short(0x9207, 2)
        .short(0x9209, flash)
        .ratio(0x920a, focal.into(), 1000)
        .text(0x9290, &millis)
        .text(0x9291, &millis)
        .text(0x9292, &millis)
        .bytes(0xa000, b"0100")
        .short(0xa001, 1)
        .long(0xa002, *width)
        .long(0xa003, *height)
        .short(0xa217, 2)
        .bytes(0xa301, &[1])
        .short(0xa402, 0)
        .short(0xa403, 0)
        .ratio(0xa404, f64::from(*zoom), 100)
        .short(0xa405, lens.as_on_film(focal).round() as u16)
        .short(0xa406, 0);
    if lens.facing == Facing::Front {
        how.text(0xa434, &format!("{model} front camera"));
    } else {
        how.text(0xa434, &format!("{model} back camera"));
    }
    let place = place(data);
    // The places of the other folders come later. Their length does not change that of this one.
    let first = |how: u32, place: Option<u32>| {
        let mut all = Folder::default();
        all.long(0x100, *width)
            .long(0x101, *height)
            .text(0x10f, &maker)
            .text(0x110, &model)
            // The picture lies as it is to be seen.
            .short(0x112, 1)
            .ratios(0x11a, &[(72, 1)])
            .ratios(0x11b, &[(72, 1)])
            .short(0x128, 2)
            .text(0x132, &date)
            .short(0x213, 1)
            .long(0x8769, how);
        if let Some(place) = place {
            all.long(0x8825, place);
        }
        all
    };
    const HEAD: u32 = 8;
    let how_at = HEAD + first(0, place.as_ref().map(|_| 0)).length();
    let place_at = how_at + how.length();
    let small_at = place_at + place.as_ref().map_or(0, Folder::length);
    let thumbnail = |at: u32| {
        let mut all = Folder::default();
        all.short(0x103, 6)
            .ratios(0x11a, &[(72, 1)])
            .ratios(0x11b, &[(72, 1)])
            .short(0x128, 2)
            .long(0x201, at)
            .long(0x202, small.len() as u32);
        all
    };
    let has_small = !small.is_empty();
    let mut out = [&b"II\x2a\0"[..], &HEAD.to_le_bytes()].concat();
    out.extend(
        first(how_at, place.as_ref().map(|_| place_at)).write(HEAD, if has_small { small_at } else { 0 }),
    );
    out.extend(how.write(how_at, 0));
    out.extend(place.iter().flat_map(|place| place.write(place_at, 0)));
    if has_small {
        out.extend(thumbnail(small_at + thumbnail(0).length()).write(small_at, 0));
        out.extend(small);
    }
    out
}

#[cfg(test)]
mod tests {
    use bareapk_control::Phone;
    use bareapk_gfx::picture::Taken;
    use serde_json::json;

    use super::super::request::default_request;
    use super::*;

    fn lens() -> Lens {
        let camera = json!({ "facing": "back", "width": 4000, "height": 3000, "focal_lengths": [6.9], "apertures": [1.68],
            "sensor_width": 9.8, "sensor_height": 7.35 });
        Lens::new(0, &Phone::read(&json!({ "cameras": [camera] })).unwrap().cameras.unwrap()[0])
    }

    fn photo(data: &Data, small: Vec<u8>) -> Vec<u8> {
        let photo = Photo { data, size: (3000, 4000), zoom: 1.0, small };
        block(&lens(), &photo, ["Example".into(), "Example 1".into()], (1_709_201_700, 25), 3600)
    }

    #[test]
    fn a_file_says_when_it_was_made() {
        let exif = photo(&default_request(&lens(), 2), vec![7; 99]);
        let note = Note { quality: 95, exif };
        // The start of a file, the block of a computer with 16 bytes, and the rest.
        let file = [&[0xff, 0xd8, 0xff, 0xe0, 0, 16][..], &[0; 14], &[0xff, 0xda, 1, 2, 3]].concat();
        let file = note.put(&file);
        assert!(file.starts_with(&[0xff, 0xd8, 0xff, 0xe1]) && file.ends_with(&[0xff, 0xda, 1, 2, 3]));
        let taken = Taken::read(&file).unwrap();
        assert_eq!((taken.clock, taken.zone), (1_709_205_300_025, Some(3_600_000)));
        let has = |text: &[u8]| file.windows(text.len()).any(|part| part == text);
        assert!(has(b"Example\0") && has(b"Example 1\0") && has(b"2024:02:29 11:15:00\0") && has(&[7; 99]));
    }

    #[test]
    fn folders_have_their_values_in_order() {
        let mut data = default_request(&lens(), 2);
        data.set("jpeg.gpsCoordinates", &[-33.8568f64, 151.2153, 4.5])
            .set("jpeg.gpsTimestamp", &[1_709_201_700i64]);
        let exif = photo(&data, Vec::new());
        let number = |at: usize| u32::from_le_bytes(exif[at..at + 4].try_into().unwrap()) as usize;
        let short = |at: usize| u16::from_le_bytes(exif[at..at + 2].try_into().unwrap());
        // The number of a value and what stands in its place.
        let folder = |at: usize| -> Vec<(u16, usize)> {
            (0..short(at) as usize).map(|n| at + 2 + 12 * n).map(|at| (short(at), number(at + 8))).collect()
        };
        let first = folder(number(4));
        let find = |all: &[(u16, usize)], tag: u16| all.iter().find(|(own, _)| *own == tag).unwrap().1;
        let (how, place) = (folder(find(&first, 0x8769)), folder(find(&first, 0x8825)));
        for all in [&first, &how, &place] {
            assert!(all.windows(2).all(|pair| pair[0].0 < pair[1].0));
        }
        assert_eq!((find(&first, 0x112) as u16, find(&how, 0x8827) as u16), (1, 100));
        // 33 degrees, 51 minutes and 24.48 seconds to the south.
        let south = find(&place, 2);
        assert_eq!((number(south), number(south + 8), number(south + 16)), (33, 51, 244_800));
        assert_eq!(find(&place, 1).to_le_bytes()[0], b'S');
    }
}
