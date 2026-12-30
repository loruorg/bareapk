//! What a file says about itself: the size of a picture, the length and the names of a sound or a video.

use std::sync::Arc;

use bareapk_media::container::{Container, open};
use bareapk_os::Os;
use bareapk_sql::Value;

use super::schema;
use crate::files;
use crate::natives::media::source::File;

/// As much of a picture as has its size in most files.
const HEAD: usize = 256 << 10;
/// `MediaStore.UNKNOWN_STRING`.
const UNKNOWN: &str = "<unknown>";

/// Columns of the table `files` with their values.
pub(super) type Facts = Vec<(&'static str, Value)>;

/// The use of a sound, which on a phone comes from its folder.
const USES: [(&str, &str); 6] = [
    ("/ringtones/", "is_ringtone"),
    ("/notifications/", "is_notification"),
    ("/alarms/", "is_alarm"),
    ("/podcasts/", "is_podcast"),
    ("/audiobooks/", "is_audiobook"),
    ("/recordings/", "is_recording"),
];

/// The first number in a text such as `3/12` or `2001-05-04`.
fn first_number(text: &str) -> Option<i64> {
    let digits = text.trim_start().split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

fn uses(path: &str) -> Facts {
    let path = path.to_lowercase();
    let mut out: Facts =
        USES.iter().map(|(folder, column)| (*column, Value::Int(path.contains(folder).into()))).collect();
    let is_music = out.iter().all(|(_, value)| value.to_int() == 0);
    out.push(("is_music", Value::Int(is_music.into())));
    out
}

fn text(value: Option<String>) -> Option<Value> {
    value.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).map(|t| Value::from(t.as_str()))
}

/// Length, tags and streams. A file that cannot be read has only the names that come from its path.
fn of_stream(file: Option<&dyn Container>, path: &str, is_video: bool) -> Facts {
    let mut out = Facts::new();
    let (folder, name) = path.rsplit_once('/').unwrap_or_default();
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let tags = file.map(Container::tags).unwrap_or_default();
    let tracks = file.map(Container::tracks).unwrap_or_default();
    let or = |value: Option<Value>, other: &str| value.unwrap_or_else(|| Value::from(other));
    out.push(("title", or(text(tags.title), stem)));
    out.push(("artist", or(text(tags.artist), UNKNOWN)));
    out.push(("album", or(text(tags.album), folder.rsplit('/').next().unwrap_or_default())));
    out.push(("album_artist", text(tags.album_artist).unwrap_or(Value::Null)));
    out.push(("composer", text(tags.composer).unwrap_or(Value::Null)));
    out.push(("genre", text(tags.genre).unwrap_or(Value::Null)));
    let year = tags.date.as_deref().and_then(first_number).filter(|year| *year > 0);
    out.push(("year", year.map_or(Value::Null, Value::Int)));
    // `MediaStore` has the disc in front of the last three digits.
    let disc = tags.disc_number.as_deref().and_then(first_number).unwrap_or(0);
    let track = tags.track_number.as_deref().and_then(first_number);
    out.push(("track", track.map_or(Value::Null, |track| Value::Int(disc * 1000 + track))));
    let length = tracks.iter().filter_map(|t| t.duration).max();
    out.push(("duration", length.map_or(Value::Null, |micros| Value::Int(micros / 1000))));
    let rate: i64 = tracks.iter().filter_map(|t| t.bit_rate).map(i64::from).sum();
    out.push(("bitrate", if rate > 0 { Value::Int(rate) } else { Value::Null }));
    if is_video {
        let picture = tracks.iter().find_map(|t| t.picture);
        let number = |of: Option<usize>| of.map_or(Value::Null, |n| Value::Int(n as i64));
        out.push(("width", number(picture.map(|p| p.width))));
        out.push(("height", number(picture.map(|p| p.height))));
        let resolution = picture.map(|p| Value::from(format!("{}\u{d7}{}", p.width, p.height).as_str()));
        out.push(("resolution", resolution.unwrap_or(Value::Null)));
        out.push(("orientation", number(picture.map(|p| p.rotation as usize))));
    } else {
        out.extend(uses(path));
    }
    out
}

pub(super) fn of(os: &Arc<Os>, path: &str, kind: i64) -> Facts {
    match kind {
        schema::IMAGE => {
            let head = files::read_some(os, path, HEAD).unwrap_or_default();
            let size = bareapk_gfx::picture::inspect(&head).ok().map(|info| (info.width, info.height));
            let [width, height] = [size.map(|s| s.0), size.map(|s| s.1)]
                .map(|n| n.map_or(Value::Null, |n| Value::Int(n.into())));
            vec![("width", width), ("height", height)]
        }
        schema::AUDIO | schema::VIDEO => {
            let file = File::open(os, path).ok().and_then(|file| open(Arc::new(file)).ok());
            of_stream(file.as_deref(), path, kind == schema::VIDEO)
        }
        _ => Facts::new(),
    }
}

#[cfg(test)]
mod tests {
    use bareapk_media::container::{Result, Seek, Tags, Track};

    use super::*;

    struct Song;

    impl Container for Song {
        fn mime(&self) -> &'static str {
            "audio/flac"
        }

        fn tracks(&self) -> &[Track] {
            static TRACKS: std::sync::OnceLock<Vec<Track>> = std::sync::OnceLock::new();
            TRACKS.get_or_init(|| vec![Track { duration: Some(61_500_000), ..Track::default() }])
        }

        fn tags(&self) -> Tags {
            Tags {
                title: Some(" Low ".into()),
                date: Some("2001-05-04".into()),
                track_number: Some("3/12".into()),
                disc_number: Some("2".into()),
                ..Tags::default()
            }
        }

        fn read(&mut self, _: usize) -> Result<Option<bareapk_media::container::Packet>> {
            Ok(None)
        }

        fn seek(&mut self, _: usize, _: i64, _: Seek) -> Result<Option<i64>> {
            Ok(None)
        }
    }

    fn value(facts: &Facts, name: &str) -> String {
        let value = facts.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone());
        value.map_or_else(|| "missing".into(), |v| v.to_text().text().into_owned())
    }

    #[test]
    fn a_song_has_its_names_and_its_length() {
        let facts = of_stream(Some(&Song), "/sdcard/Music/Bells/b.flac", false);
        let all =
            ["title", "artist", "album", "year", "track", "duration", "is_music"].map(|n| value(&facts, n));
        assert_eq!(all, ["Low", "<unknown>", "Bells", "2001", "2003", "61500", "1"]);
        let broken = of_stream(None, "/sdcard/Music/no tags.mp3", false);
        assert_eq!([value(&broken, "title"), value(&broken, "duration")], ["no tags", ""]);
    }

    #[test]
    fn folders_say_what_a_sound_is_for() {
        let ring = uses("/storage/emulated/0/Ringtones/ring.ogg");
        assert_eq!([value(&ring, "is_ringtone"), value(&ring, "is_music")], ["1", "0"]);
        assert_eq!(value(&uses("/storage/emulated/0/Computer/a.ogg"), "is_music"), "1");
    }
}
