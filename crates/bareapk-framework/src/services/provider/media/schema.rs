//! The tables behind `MediaStore`, with the columns that apps can ask for.

/// `MediaStore.getVersion`. Apps read everything again when it changes.
pub(super) const VERSION: &str = "1400:2";
/// The number of the present layout of the tables, which stands in the file.
pub(super) const LAYOUT: i64 = 4;

pub(super) const IMAGE: i64 = 1;
pub(super) const AUDIO: i64 = 2;
pub(super) const VIDEO: i64 = 3;
pub(super) const LIST: i64 = 4;
pub(super) const SUBTITLE: i64 = 5;
const DOCUMENT: i64 = 6;

/// Values of the column `_modifier`: the file was found, or an app has announced a file that is not there yet.
pub(super) const FOUND: i64 = 3;
pub(super) const ANNOUNCED: i64 = 4;

const LISTS: [&str; 7] = [
    "application/vnd.apple.mpegurl",
    "application/vnd.ms-wpl",
    "application/x-extension-smpl",
    "application/xspf+xml",
    "audio/mpegurl",
    "audio/x-mpegurl",
    "audio/x-scpls",
];
const SUBTITLES: [&str; 9] = [
    "application/lrc",
    "application/smil+xml",
    "application/ttml+xml",
    "application/x-extension-cap",
    "application/x-extension-srt",
    "application/x-extension-sub",
    "application/x-extension-vtt",
    "application/x-subrip",
    "text/vtt",
];

/// `MediaStore.Files.FileColumns.MEDIA_TYPE_*`.
pub(super) fn media_type(mime: &str) -> i64 {
    if LISTS.contains(&mime) {
        return LIST;
    }
    if SUBTITLES.contains(&mime) {
        return SUBTITLE;
    }
    match mime.split_once('/').unwrap_or((mime, "")) {
        ("image", _) => IMAGE,
        ("audio", _) => AUDIO,
        ("video", _) => VIDEO,
        ("text", _) => DOCUMENT,
        ("application", kind) => {
            let documents = ["pdf", "msword", "epub+zip", "rtf"];
            if documents.contains(&kind) || kind.starts_with("vnd.") { DOCUMENT } else { 0 }
        }
        _ => 0,
    }
}

/// Columns that say where a file lies and what it is. A change of them moves the file or puts it into another table.
pub(super) const PLACES: [&str; 5] = ["_data", "relative_path", "_display_name", "mime_type", "media_type"];

/// Columns that an app may set at any time.
pub(super) const LASTING: [&str; 7] =
    ["is_pending", "is_favorite", "is_trashed", "date_expires", "bookmark", "tags", "category"];

/// Columns that an app may set until its file is complete. Then they come from the file.
pub(super) const WRITABLE: [&str; 34] = [
    "_size",
    "title",
    "description",
    "is_pending",
    "is_favorite",
    "is_trashed",
    "date_modified",
    "datetaken",
    "date_expires",
    "duration",
    "orientation",
    "width",
    "height",
    "artist",
    "album",
    "track",
    "year",
    "is_ringtone",
    "is_alarm",
    "is_notification",
    "is_music",
    "tags",
    "album_artist",
    "bookmark",
    "category",
    "composer",
    "download_uri",
    "genre",
    "is_audiobook",
    "is_podcast",
    "is_recording",
    "isprivate",
    "language",
    "referer_uri",
];

/// The next number of a change. Apps ask for all that is newer than the last one that they know.
pub(super) const NEXT: &str = "(SELECT coalesce(max(generation_modified), 0) + 1 FROM files)";

/// The changes that lead to each layout from the one before. Files whose size is forgotten are read again.
pub(super) const UPGRADES: [(i64, &str); 3] = [
    (
        2,
        "ALTER TABLE files ADD COLUMN genre_id INTEGER;
         DROP VIEW IF EXISTS audio;
         DROP VIEW IF EXISTS albums;
         UPDATE files SET _size = -1 WHERE media_type IN (1, 2, 3);",
    ),
    (3, "DROP TABLE IF EXISTS lists; UPDATE files SET _size = -1 WHERE media_type = 4;"),
    (
        4,
        "ALTER TABLE files ADD COLUMN _modifier INTEGER DEFAULT 3;
         UPDATE files SET _modifier = 4 WHERE _size IS NULL;
         UPDATE files SET _size = -1 WHERE media_type IN (1, 3) AND _modifier = 3;
         UPDATE files SET latitude = NULL, longitude = NULL;
         DROP VIEW IF EXISTS images; DROP VIEW IF EXISTS audio; DROP VIEW IF EXISTS video; DROP VIEW IF EXISTS playlists;
         DROP VIEW IF EXISTS downloads; DROP VIEW IF EXISTS albums;",
    ),
];

pub(super) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS files (
    _id INTEGER PRIMARY KEY AUTOINCREMENT, _data TEXT UNIQUE COLLATE NOCASE, _size INTEGER, _display_name TEXT, title TEXT,
    mime_type TEXT, media_type INTEGER NOT NULL DEFAULT 0, date_added INTEGER, date_modified INTEGER, datetaken INTEGER,
    date_expires INTEGER, width INTEGER, height INTEGER, orientation INTEGER, bucket_id INTEGER, bucket_display_name TEXT,
    group_id INTEGER, relative_path TEXT, volume_name TEXT DEFAULT 'external_primary', owner_package_name TEXT,
    is_pending INTEGER DEFAULT 0, is_trashed INTEGER DEFAULT 0, is_favorite INTEGER DEFAULT 0, is_download INTEGER DEFAULT 0,
    is_drm INTEGER DEFAULT 0, isprivate INTEGER, duration INTEGER, resolution TEXT, description TEXT, tags TEXT, category TEXT,
    language TEXT, latitude REAL, longitude REAL, artist TEXT DEFAULT '<unknown>', album TEXT, album_artist TEXT,
    composer TEXT, author TEXT, writer TEXT, genre TEXT, track INTEGER, year INTEGER, bookmark INTEGER, bitrate INTEGER,
    capture_framerate REAL, cd_track_number TEXT, disc_number TEXT, num_tracks INTEGER, compilation INTEGER,
    is_ringtone INTEGER DEFAULT 0, is_music INTEGER DEFAULT 0, is_alarm INTEGER DEFAULT 0, is_notification INTEGER DEFAULT 0,
    is_podcast INTEGER DEFAULT 0, is_audiobook INTEGER DEFAULT 0, is_recording INTEGER DEFAULT 0, xmp BLOB, document_id TEXT,
    instance_id TEXT, original_document_id TEXT, mini_thumb_magic INTEGER, picasa_id TEXT, scene_capture_type INTEGER,
    exposure_time TEXT, f_number TEXT, iso INTEGER, color_standard INTEGER, color_transfer INTEGER, color_range INTEGER,
    parent INTEGER, format INTEGER, storage_id INTEGER, generation_added INTEGER DEFAULT 1,
    generation_modified INTEGER DEFAULT 1, download_uri TEXT, referer_uri TEXT,
    album_id INTEGER, artist_id INTEGER, genre_id INTEGER, _modifier INTEGER DEFAULT 3,
    title_key TEXT AS (lower(title)), album_key TEXT AS (lower(album)), artist_key TEXT AS (lower(artist)),
    _count INTEGER
);
CREATE INDEX IF NOT EXISTS files_type ON files(media_type);
CREATE INDEX IF NOT EXISTS files_generation ON files(generation_modified);
CREATE INDEX IF NOT EXISTS files_album ON files(album_id);
CREATE TABLE IF NOT EXISTS thumbnails (_id INTEGER PRIMARY KEY, _data TEXT, image_id INTEGER, video_id INTEGER, kind INTEGER,
    width INTEGER, height INTEGER);
CREATE TABLE IF NOT EXISTS album_art (album_id INTEGER PRIMARY KEY, _data TEXT);
CREATE TABLE IF NOT EXISTS members (_id INTEGER PRIMARY KEY AUTOINCREMENT, playlist_id INTEGER, audio_id INTEGER,
    play_order INTEGER);
CREATE VIEW IF NOT EXISTS images AS SELECT * FROM files WHERE media_type = 1;
CREATE VIEW IF NOT EXISTS audio AS SELECT *, _id AS audio_id FROM files WHERE media_type = 2;
CREATE VIEW IF NOT EXISTS video AS SELECT * FROM files WHERE media_type = 3;
CREATE VIEW IF NOT EXISTS playlists AS SELECT *, title AS name FROM files WHERE media_type = 4;
CREATE VIEW IF NOT EXISTS playlist_members AS SELECT members._id AS _id, members.playlist_id AS playlist_id,
    members.audio_id AS audio_id, members.play_order AS play_order, title, title_key, artist, artist_key, artist_id, album,
    album_key, album_id, album_artist, composer, genre, genre_id, track, year, duration, bookmark, _data, _display_name, _size,
    mime_type, date_added, date_modified, is_music, is_ringtone, is_alarm, is_notification, is_podcast, is_audiobook,
    relative_path, bucket_id, bucket_display_name, owner_package_name, volume_name, is_pending, is_trashed, is_favorite
    FROM members JOIN files ON files._id = members.audio_id;
CREATE VIEW IF NOT EXISTS downloads AS SELECT * FROM files WHERE is_download = 1;
CREATE VIEW IF NOT EXISTS albums AS SELECT album_id AS _id, album_id, album, album_key,
    coalesce(album_artist, artist) AS artist, artist_id, artist_key,
    count(*) AS numsongs, (SELECT count(*) FROM files AS own WHERE own.album_id = files.album_id
        AND own.artist_id IS files.artist_id AND own.media_type = 2 AND own.is_music = 1) AS numsongs_by_artist,
    min(year) AS minyear, max(year) AS maxyear, NULL AS album_art
    FROM files WHERE media_type = 2 AND is_music = 1 GROUP BY album_id;
CREATE VIEW IF NOT EXISTS artists AS SELECT artist_id AS _id, artist, artist_key, count(*) AS number_of_tracks,
    count(DISTINCT album_id) AS number_of_albums FROM files WHERE media_type = 2 AND is_music = 1 GROUP BY artist_id;
CREATE VIEW IF NOT EXISTS genres AS SELECT genre_id AS _id, genre AS name FROM files
    WHERE media_type = 2 AND genre_id IS NOT NULL GROUP BY genre_id;
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_types() {
        let kinds = ["image/png", "audio/mpeg", "video/mp4", "audio/x-mpegurl", "application/pdf", "a/b"];
        assert_eq!(kinds.map(media_type), [1, 2, 3, 4, 6, 0]);
        let kinds = ["application/lrc", "text/vtt", "text/plain", "application/vnd.apple.mpegurl"];
        assert_eq!(kinds.map(media_type), [5, 5, 6, 4]);
    }

    #[test]
    fn older_tables_get_the_new_columns() {
        let mut base = bareapk_sql::Connection::open(":memory:").unwrap();
        base.execute(
            &TABLES
                .replace(", genre_id INTEGER, _modifier INTEGER DEFAULT 3", "")
                .replace(", _id AS audio_id", ""),
        )
        .unwrap();
        let add = "INSERT INTO files (_data, _size, media_type) VALUES ('/a.mp3', 9, 2), ('/a.png', 9, 1)";
        base.execute(add).unwrap();
        UPGRADES.iter().for_each(|(_, change)| base.execute(change).unwrap());
        base.execute(TABLES).unwrap();
        base.execute("UPDATE files SET genre_id = 5, genre = 'Rock' WHERE media_type = 2").unwrap();
        let mut one = |sql: &str| base.query(sql, &[]).unwrap()[0][0].to_text().text().into_owned();
        assert_eq!(one("SELECT _size || ' ' || audio_id FROM audio"), "-1 1");
        assert_eq!(one("SELECT _id || ' ' || name FROM genres"), "5 Rock");
        assert_eq!(one("SELECT _size FROM images"), "-1");
    }
}
