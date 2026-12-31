//! What sounds, films and pictures say about themselves, as columns of the table of files, and pictures for the first two.

use std::sync::Arc;

use bareapk_gfx::picture::{Orientation, Taken, inspect};
use bareapk_media::container::{Container, open};
use bareapk_os::Os;
use bareapk_sql::Value;

use super::super::documents::STORAGE;
use super::schema::{AUDIO, IMAGE, VIDEO};
use super::xmp;
use crate::files;
use crate::natives::media::retriever;
use crate::natives::media::source::File;

/// A path, the kind of the file and the time of its last change in seconds.
pub(super) type Asked<'a> = (&'a str, i64, i64);

/// Columns with their values.
pub(super) type Facts = Vec<(&'static str, Value)>;

/// How many files are read at the same time.
const SIDE_BY_SIDE: usize = 4;

/// Folders that say what a sound is for, and the columns for it.
const PURPOSES: [(&str, &str); 7] = [
    ("/ringtones/", "is_ringtone"),
    ("/notifications/", "is_notification"),
    ("/alarms/", "is_alarm"),
    ("/podcasts/", "is_podcast"),
    ("/audiobooks/", "is_audiobook"),
    ("/recordings/", "is_recording"),
    ("/music/", MUSIC),
];
const MUSIC: &str = "is_music";
/// As much of a picture as has its size and its EXIF data in most files.
pub(super) const HEAD: usize = 256 << 10;

/// Reads files. The answers have the order of the files. Other kinds than sounds, films and pictures have none.
pub(super) fn read_all(os: &Arc<Os>, all: &[Asked]) -> Vec<Facts> {
    let read = |part: &[Asked]| part.iter().map(|asked| read(os, *asked)).collect::<Vec<_>>();
    if all.len() < 2 * SIDE_BY_SIDE {
        return read(all);
    }
    let parts: Vec<_> = all.chunks(all.len().div_ceil(SIDE_BY_SIDE)).collect();
    std::thread::scope(|s| {
        let read = &read;
        let work: Vec<_> = parts.iter().map(|part| s.spawn(move || read(part))).collect();
        let done = work.into_iter().zip(&parts);
        // A file that breaks its reader costs only the facts of its part.
        done.flat_map(|(w, part)| w.join().unwrap_or_else(|_| vec![Facts::new(); part.len()])).collect()
    })
}

fn container(os: &Arc<Os>, path: &str) -> Option<Box<dyn Container>> {
    open(Arc::new(File::open(os, path).ok()?)).ok()
}

fn read(os: &Arc<Os>, (path, kind, changed): Asked) -> Facts {
    match kind {
        IMAGE => {
            let head = files::read_some(os, path, HEAD).unwrap_or_default();
            let mut out = picture(&head, changed);
            xmp::tell(&head, kind, &mut out);
            return out;
        }
        AUDIO | VIDEO => {}
        _ => return Facts::new(),
    }
    let mut out = without_texts(path, kind);
    if let Some(file) = container(os, path) {
        tell(&*file, &mut out);
    }
    if kind == VIDEO {
        xmp::tell(&files::read_some(os, path, HEAD).unwrap_or_default(), kind, &mut out);
    }
    out
}

fn picture(head: &[u8], changed: i64) -> Facts {
    let mut out = Facts::new();
    let size = inspect(head).ok().map(|info| (i64::from(info.width), i64::from(info.height)));
    set(&mut out, "width", size.map_or(Value::Null, |s| s.0.into()));
    set(&mut out, "height", size.map_or(Value::Null, |s| s.1.into()));
    if let Some((width, height)) = size {
        set(&mut out, "resolution", format!("{width}\u{d7}{height}"));
    }
    set(&mut out, "orientation", i64::from(Orientation::read(head).degrees()));
    let taken = Taken::read(head).and_then(|t| moment(t, changed));
    set(&mut out, "datetaken", taken.unwrap_or(changed * 1000));
    out
}

/// When a photo was taken, in milliseconds. A camera that knew no time zone has written the file soon after, so the
/// difference to that time is the zone.
fn moment(taken: Taken, changed: i64) -> Option<i64> {
    const DAY: i64 = 24 * 3_600_000;
    /// Zones differ by a multiple of this.
    const QUARTER: i64 = 15 * 60_000;
    let zone = taken.zone.or_else(|| {
        let ahead = taken.clock - changed * 1000;
        (ahead.abs() < DAY).then(|| (ahead + QUARTER / 2).div_euclid(QUARTER) * QUARTER)
    })?;
    Some(taken.clock - zone)
}

pub(super) fn set(out: &mut Facts, name: &'static str, value: impl Into<Value>) {
    out.retain(|(known, _)| *known != name);
    out.push((name, value.into()));
}

/// What the place of a file says.
fn without_texts(path: &str, kind: i64) -> Facts {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let mut out = Facts::new();
    set(&mut out, "artist", "<unknown>");
    set(&mut out, "album", folder.rsplit('/').next().unwrap_or_default());
    set(&mut out, "track", Value::Null);
    if kind == AUDIO {
        let low = path.to_lowercase();
        PURPOSES.iter().for_each(|(folder, column)| set(&mut out, column, low.contains(folder)));
        if !PURPOSES.iter().any(|(folder, _)| low.contains(folder)) {
            set(&mut out, MUSIC, true);
        }
    }
    out
}

/// The number before the slash in a text such as `3/12`.
fn number(text: Option<&String>) -> Option<i64> {
    text?.split('/').next()?.trim().parse().ok().filter(|n| *n >= 0)
}

/// The first four digits that stand alone.
fn year(date: &str) -> Option<i64> {
    date.split(|c: char| !c.is_ascii_digit()).find(|part| part.len() == 4)?.parse().ok()
}

/// What the file itself says. It counts more than its place.
fn tell(file: &dyn Container, out: &mut Facts) {
    let (tags, tracks) = (file.tags(), file.tracks());
    for (name, text) in [
        ("title", &tags.title),
        ("artist", &tags.artist),
        ("album", &tags.album),
        ("album_artist", &tags.album_artist),
        ("composer", &tags.composer),
        ("genre", &tags.genre),
        ("cd_track_number", &tags.track_number),
        ("disc_number", &tags.disc_number),
    ] {
        if let Some(text) = text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            set(out, name, text);
        }
    }
    if let Some(track) = number(tags.track_number.as_ref()) {
        set(out, "track", track + 1000 * number(tags.disc_number.as_ref()).unwrap_or(0));
    }
    if let Some(year) = tags.date.as_deref().and_then(year) {
        set(out, "year", year);
    }
    if let Some(made) = tags.made {
        set(out, "datetaken", made * 1000);
    }
    set(out, "num_tracks", tracks.len() as i64);
    if let Some(longest) = tracks.iter().filter_map(|t| t.duration).max() {
        set(out, "duration", longest / 1000);
    }
    let bits: i64 = tracks.iter().filter_map(|t| t.bit_rate).map(i64::from).sum();
    if bits > 0 {
        set(out, "bitrate", bits);
    }
    if let Some(p) = tracks.iter().find_map(|t| t.picture) {
        set(out, "width", p.width as i64);
        set(out, "height", p.height as i64);
        set(out, "resolution", format!("{}\u{d7}{}", p.width, p.height));
        set(out, "orientation", i64::from(p.rotation));
    }
}

/// The cover of a sound, as a picture file: from the sound itself, or the best one beside it.
pub(super) fn cover(os: &Arc<Os>, path: &str) -> Option<Vec<u8>> {
    if let Some(cover) = container(os, path)?.tags().cover {
        return Some(cover);
    }
    let (folder, _) = path.rsplit_once('/')?;
    // Pictures in these folders belong to something else.
    if folder == STORAGE || folder.ends_with("/Download") {
        return None;
    }
    let name = files::list(os, folder).into_iter().filter(|n| rank(n).is_some()).max_by_key(|n| rank(n))?;
    files::read(os, &format!("{folder}/{name}")).ok()
}

/// How good a picture is as a cover, by its name.
fn rank(name: &str) -> Option<u32> {
    let low = name.to_lowercase();
    if low.ends_with(".png") {
        return Some(0);
    }
    low.strip_suffix(".jpg").map(|stem| match stem.find("albumart") {
        Some(0) if stem == "albumart" => 4,
        Some(0) => 3,
        Some(_) => 2,
        None => 1,
    })
}

/// A picture for a film, as a picture file: its cover, or what it shows in the middle.
pub(super) fn still(os: &Arc<Os>, path: &str) -> Option<Vec<u8>> {
    /// As large as the largest that an app asks for.
    const LARGEST: u32 = 1024;
    let file = container(os, path)?;
    file.tags().cover.or_else(|| retriever::still(file, LARGEST))
}

#[cfg(test)]
mod tests {
    use bareapk_media::container::{Packet, Pictures, Result, Seek, Tags, Track};

    use super::*;

    struct Film(Vec<Track>);

    impl Container for Film {
        fn mime(&self) -> &'static str {
            "video/mp4"
        }

        fn tracks(&self) -> &[Track] {
            &self.0
        }

        fn tags(&self) -> Tags {
            Tags {
                title: Some(" Two ".into()),
                artist: Some(String::new()),
                track_number: Some("3/12".into()),
                disc_number: Some("2".into()),
                date: Some("20240229T101500 2023-01-01".into()),
                made: Some(1_539_711_603),
                ..Tags::default()
            }
        }

        fn read(&mut self, _: usize) -> Result<Option<Packet>> {
            Ok(None)
        }

        fn seek(&mut self, _: usize, _: i64, _: Seek) -> Result<Option<i64>> {
            Ok(None)
        }
    }

    fn get(facts: &Facts, name: &str) -> String {
        facts.iter().find(|(n, _)| *n == name).map_or("-".into(), |(_, v)| v.to_text().text().into_owned())
    }

    #[test]
    fn a_file_says_more_than_its_place() {
        let mut facts = without_texts("/storage/emulated/0/Music/Tones/a.mp3", AUDIO);
        assert_eq!(
            ["album", "artist", MUSIC, "is_alarm"].map(|n| get(&facts, n)),
            ["Tones", "<unknown>", "1", "0"]
        );
        let picture = Pictures { width: 64, height: 48, rotation: 90, ..Pictures::default() };
        let track = |duration, picture| Track { duration: Some(duration), picture, ..Track::default() };
        tell(&Film(vec![track(1_500_000, Some(picture)), track(1_499_000, None)]), &mut facts);
        let names = [
            "title",
            "artist",
            "album",
            "track",
            "year",
            "duration",
            "resolution",
            "orientation",
            "datetaken",
        ];
        let wanted =
            ["Two", "<unknown>", "Tones", "2003", "2023", "1500", "64\u{d7}48", "90", "1539711603000"];
        assert_eq!(names.map(|n| get(&facts, n)), wanted);
        assert_eq!(facts.iter().filter(|(n, _)| *n == "track").count(), 1);
    }

    #[test]
    fn a_folder_says_what_a_sound_is_for() {
        let facts = |path: &str| without_texts(path, AUDIO);
        assert_eq!(get(&facts("/s/Alarms/x.ogg"), "is_alarm"), "1");
        assert_eq!(get(&facts("/s/Alarms/x.ogg"), MUSIC), "0");
        assert_eq!(get(&facts("/s/Other/x.ogg"), MUSIC), "1");
        assert_eq!(get(&without_texts("/s/DCIM/x.mp4", VIDEO), MUSIC), "-");
    }

    #[test]
    fn a_photo_has_its_own_day() {
        let clock = 1_709_201_701_000;
        let at = |zone, changed| moment(Taken { clock, zone }, changed);
        assert_eq!(at(Some(3_600_000), 0), Some(clock - 3_600_000));
        // Written two seconds later by a clock in Paris.
        assert_eq!(at(None, clock / 1000 - 3600 + 2), Some(clock - 3_600_000));
        assert_eq!(at(None, clock / 1000 + 86_400), None);
        let facts = picture(b"no picture", 7);
        assert_eq!(["width", "orientation", "datetaken"].map(|n| get(&facts, n)), ["", "0", "7000"]);
    }

    #[test]
    fn covers_have_an_order() {
        let names =
            ["a.txt", "back.png", "front.jpg", "my_albumart.jpg", "AlbumArt_small.JPG", "albumart.jpg"];
        assert_eq!(names.map(rank), [None, Some(0), Some(1), Some(2), Some(3), Some(4)]);
    }
}
