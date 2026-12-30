//! What a file says about itself: the size of a picture, the names in a piece of music, the length of a film.

use std::sync::Arc;

use bareapk_gfx::picture::Orientation;
use bareapk_media::container::{Container, open};
use bareapk_os::Os;
use bareapk_sql::Value;

use super::schema;
use crate::files;
use crate::natives::media::source::File;

/// As much of a picture as has its size in most files.
const HEAD: usize = 256 << 10;

/// Columns with their values.
pub(super) type Facts = Vec<(&'static str, Value)>;

/// The facts of a file of a type. Empty when nobody can read it, and for files that say nothing.
pub(super) fn of(os: &Arc<Os>, path: &str, media_type: i64) -> Facts {
    match media_type {
        schema::IMAGE => picture(&files::read_some(os, path, HEAD).unwrap_or_default()),
        schema::AUDIO | schema::VIDEO => {
            let opened = File::open(os, path).ok().and_then(|file| open(Arc::new(file)).ok());
            opened.map(|file| medium(&*file, media_type)).unwrap_or_default()
        }
        _ => Facts::new(),
    }
}

fn picture(head: &[u8]) -> Facts {
    let Ok(info) = bareapk_gfx::picture::inspect(head) else { return Facts::new() };
    vec![
        ("width", Value::Int(info.width.into())),
        ("height", Value::Int(info.height.into())),
        ("resolution", Value::from(format!("{}\u{d7}{}", info.width, info.height).as_str())),
        ("orientation", Value::Int(Orientation::read(head).degrees().into())),
    ]
}

/// The first number in a text such as `2/10` or `2019-05-01`.
fn number(text: &str) -> Option<i64> {
    let digits = text.trim_start().split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

fn medium(file: &dyn Container, media_type: i64) -> Facts {
    let (tags, tracks) = (file.tags(), file.tracks());
    let text = |t: &Option<String>| t.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(Value::from);
    let int = |n: Option<i64>| n.map(Value::Int);
    let rates: i64 = tracks.iter().filter_map(|t| t.bit_rate).map(i64::from).sum();
    // The number of the disc stands in the thousands.
    let place = tags.track_number.as_deref().and_then(number);
    let disc = tags.disc_number.as_deref().and_then(number).unwrap_or(0);
    let mut out: Vec<(&'static str, Option<Value>)> = vec![
        ("title", text(&tags.title)),
        ("artist", text(&tags.artist)),
        ("album", text(&tags.album)),
        ("album_artist", text(&tags.album_artist)),
        ("composer", text(&tags.composer)),
        ("genre", text(&tags.genre)),
        ("track", int(place.map(|n| disc * 1000 + n))),
        ("cd_track_number", text(&tags.track_number)),
        ("disc_number", text(&tags.disc_number)),
        ("year", int(tags.date.as_deref().and_then(number).filter(|y| (1000..10_000).contains(y)))),
        // Milliseconds in the table, microseconds in the file.
        ("duration", int(tracks.iter().filter_map(|t| t.duration).max().map(|d| d / 1000))),
        ("bitrate", int(Some(rates).filter(|r| *r > 0))),
        ("num_tracks", int(Some(tracks.len() as i64))),
    ];
    if media_type == schema::VIDEO
        && let Some(picture) = tracks.iter().find_map(|t| t.picture)
    {
        let size = format!("{}\u{d7}{}", picture.width, picture.height);
        out.push(("width", Some(Value::Int(picture.width as i64))));
        out.push(("height", Some(Value::Int(picture.height as i64))));
        out.push(("resolution", Some(Value::from(size.as_str()))));
        out.push(("orientation", Some(Value::Int(picture.rotation.into()))));
    }
    out.into_iter().filter_map(|(name, value)| Some((name, value?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_in_texts() {
        assert_eq!(["2/10", " 7", "2019-05-01", "x", ""].map(number), [Some(2), Some(7), Some(2019), None, None]);
    }

    #[test]
    fn broken_files_say_nothing() {
        assert!(picture(b"no picture").is_empty());
    }
}
