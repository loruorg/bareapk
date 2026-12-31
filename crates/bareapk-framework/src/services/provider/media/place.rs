//! Where the files of `MediaStore` lie: which folders a table allows, and the columns that come from the path.

use bareapk_sql::Value;

use super::super::documents::STORAGE;
use super::{java_hash, schema};

/// What a table takes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rules {
    /// The first half of the type of its files. Empty for all.
    pub kind: &'static str,
    /// The type of a file that names none.
    pub mime: &'static str,
    /// The folders at the top of the storage in which its files may lie.
    pub folders: &'static [&'static str],
    /// The one for files that name none.
    pub usual: &'static str,
    /// The folders for the type of a file are allowed too.
    by_type: bool,
}

const IMAGES: Rules = Rules {
    kind: "image",
    mime: "image/jpeg",
    folders: &["DCIM", "Pictures"],
    usual: "Pictures",
    by_type: false,
};
const VIDEO: Rules = Rules {
    kind: "video",
    mime: "video/mp4",
    folders: &["DCIM", "Movies", "Pictures"],
    usual: "Movies",
    by_type: false,
};
const AUDIO: Rules = Rules {
    kind: "audio",
    mime: "audio/mpeg",
    folders: &["Alarms", "Audiobooks", "Music", "Notifications", "Podcasts", "Recordings", "Ringtones"],
    usual: "Music",
    by_type: false,
};
const LISTS: Rules =
    Rules { mime: "audio/x-mpegurl", folders: &["Movies", "Music"], usual: "Music", ..AUDIO };
const DOWNLOADS: Rules = Rules {
    kind: "",
    mime: "application/octet-stream",
    folders: &["Download"],
    usual: "Download",
    by_type: false,
};
const FILES: Rules = Rules { folders: &["Documents", "Download"], by_type: true, ..DOWNLOADS };

/// Subtitles and playlists lie beside the films and songs.
const COMPANIONS: Rules = Rules { folders: &["Movies", "Music"], ..DOWNLOADS };

/// The folders for the sounds of the device.
const INSIDE: [&str; 3] = ["/system/media", "/product/media", "/oem/media"];

/// A path without `.`, `..` and empty parts.
pub(super) fn straight(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => _ = parts.pop(),
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The name of a file without its ending.
pub(super) fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or_default();
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// The usual form of a path that belongs to a volume, or None for other places.
pub(super) fn path_in(is_inside: bool, path: &str) -> Option<String> {
    let mut path = straight(path);
    for other in ["/sdcard/", "/mnt/sdcard/", "/storage/self/primary/"] {
        if let Some(rest) = path.strip_prefix(other) {
            path = format!("{STORAGE}/{rest}");
            break;
        }
    }
    let is_below = |top: &&str| path.strip_prefix(*top).is_some_and(|rest| rest.starts_with('/'));
    let fits = if is_inside { INSIDE.iter().any(|top| is_below(&top)) } else { is_below(&STORAGE) };
    fits.then_some(path)
}

/// The folders that [`path_in`] takes, for a message.
pub(super) fn volumes(is_inside: bool) -> String {
    if is_inside { INSIDE.join(", ") } else { STORAGE.to_owned() }
}

impl Rules {
    /// Those for an address with this table.
    pub fn of(table: &str) -> Rules {
        match table {
            "images" => IMAGES,
            "video" => VIDEO,
            "audio" => AUDIO,
            "downloads" => DOWNLOADS,
            "playlists" => LISTS,
            _ => FILES,
        }
    }

    /// Those for the table to which a type belongs.
    fn of_mime(mime: &str) -> Rules {
        match schema::media_type(mime) {
            schema::IMAGE => IMAGES,
            schema::AUDIO => AUDIO,
            schema::VIDEO => VIDEO,
            schema::LIST | schema::SUBTITLE => COMPANIONS,
            _ => FILES,
        }
    }

    pub fn takes(&self, mime: &str) -> bool {
        self.kind.is_empty() || mime.split('/').next() == Some(self.kind)
    }

    /// If files of a type may lie in a folder. The app has a folder of its own for all types.
    pub fn allows(&self, folder: &str, mime: &str, package: &str) -> bool {
        let own = folder.trim_matches('/').strip_prefix("Android/media/");
        if own.is_some_and(|rest| rest.split('/').next() == Some(package)) {
            return true;
        }
        let top = folder.split('/').find(|p| !p.is_empty()).unwrap_or_default();
        let is_in = |all: &[&str]| all.iter().any(|f| f.eq_ignore_ascii_case(top));
        is_in(self.folders) || self.by_type && is_in(Rules::of_mime(mime).folders)
    }
}

/// The columns that say where a file lies.
pub(super) fn columns(path: &str) -> Vec<(&'static str, Value)> {
    let (folder, name) = path.rsplit_once('/').unwrap_or_default();
    let relative = folder.strip_prefix(STORAGE).unwrap_or(folder).trim_start_matches('/');
    let bucket = folder.rsplit('/').next().unwrap_or_default();
    let is_download = relative == "Download" || relative.starts_with("Download/");
    let shown = if relative.is_empty() { "/".to_owned() } else { format!("{relative}/") };
    vec![
        ("_data", Value::from(path)),
        ("_display_name", Value::from(name)),
        ("relative_path", Value::from(shown.as_str())),
        ("bucket_id", Value::Int(java_hash(&folder.to_lowercase()))),
        ("bucket_display_name", Value::from(bucket)),
        ("is_download", Value::Int(is_download.into())),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_have_folders() {
        let allows = |table, folder, mime| Rules::of(table).allows(folder, mime, "a.b");
        assert!(allows("images", "DCIM/Vacation/", "image/png"));
        assert!(allows("images", "/pictures", "image/png"));
        assert!(!allows("images", "Movies", "image/png"));
        assert!(!allows("downloads", "Pictures", "image/png"));
        assert!(allows("files", "Pictures", "image/png"));
        assert!(!allows("files", "Pictures", "text/plain"));
        assert!(
            allows("files", "Movies", "application/x-subrip") && allows("files", "Music", "audio/x-mpegurl")
        );
        assert!(!allows("files", "Alarms", "application/x-subrip"));
        assert!(!allows("files", "", "text/plain"));
        assert!(allows("images", "Android/media/a.b/x", "image/png"));
        assert!(!allows("images", "Android/media/a.bc", "image/png"));
        assert!(Rules::of("video").takes("video/mp4") && !Rules::of("video").takes("image/png"));
    }

    #[test]
    fn paths_stay_in_their_volume() {
        let whole = |path: &str| path_in(false, path);
        assert_eq!(whole("/sdcard//DCIM/./a.jpg"), Some(format!("{STORAGE}/DCIM/a.jpg")));
        assert_eq!(whole(&format!("{STORAGE}/a.jpg")), Some(format!("{STORAGE}/a.jpg")));
        for path in ["/data/a.jpg", "/sdcard", "a.jpg", "/storage/emulated/01/a", "/sdcard/../data/a"] {
            assert_eq!(whole(path), None, "{path}");
        }
        assert_eq!(whole(&format!("{STORAGE}/../../../data/system/x")), None);
        assert_eq!(path_in(true, "/system/media/a.ogg").as_deref(), Some("/system/media/a.ogg"));
        assert_eq!(path_in(true, "/sdcard/a.ogg"), None);
    }

    #[test]
    fn a_path_gives_columns() {
        let all = columns(&format!("{STORAGE}/Download/a/b.txt"));
        let of = |name: &str| all.iter().find(|(n, _)| *n == name).unwrap().1.clone();
        assert_eq!(of("relative_path"), Value::from("Download/a/"));
        assert_eq!(
            (of("bucket_display_name"), of("_display_name")),
            (Value::from("a"), Value::from("b.txt"))
        );
        assert_eq!(of("is_download"), Value::Int(1));
        assert_eq!(columns(&format!("{STORAGE}/b.txt"))[2].1, Value::from("/"));
    }
}
