//! Where the files of `MediaStore` lie: which folders a table allows, and the columns that come from the path.

use bareapk_sql::Value;

use super::super::documents::STORAGE;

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

const IMAGES: Rules =
    Rules { kind: "image", mime: "image/jpeg", folders: &["DCIM", "Pictures"], usual: "Pictures", by_type: false };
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
const DOWNLOADS: Rules = Rules {
    kind: "",
    mime: "application/octet-stream",
    folders: &["Download"],
    usual: "Download",
    by_type: false,
};
const FILES: Rules = Rules { folders: &["Documents", "Download"], by_type: true, ..DOWNLOADS };

impl Rules {
    /// Those for an address with this table.
    pub fn of(table: &str) -> Rules {
        match table {
            "images" => IMAGES,
            "video" => VIDEO,
            "audio" => AUDIO,
            "downloads" => DOWNLOADS,
            _ => FILES,
        }
    }

    /// Those for the table to which a type belongs.
    fn of_mime(mime: &str) -> Rules {
        let kind = mime.split('/').next().unwrap_or_default();
        [IMAGES, VIDEO, AUDIO].into_iter().find(|r| r.kind == kind).unwrap_or(FILES)
    }

    pub fn takes(&self, mime: &str) -> bool {
        self.kind.is_empty() || mime.split('/').next() == Some(self.kind)
    }

    /// If files of a type may lie in a folder.
    pub fn allows(&self, folder: &str, mime: &str) -> bool {
        let top = folder.split('/').find(|p| !p.is_empty()).unwrap_or_default();
        let is_in = |all: &[&str]| all.iter().any(|f| f.eq_ignore_ascii_case(top));
        is_in(self.folders) || self.by_type && is_in(Rules::of_mime(mime).folders)
    }
}

/// `String.hashCode`, from which the number of a folder is made.
pub(super) fn java_hash(text: &str) -> i64 {
    i64::from(text.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c))))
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
    fn numbers_folders_as_java_does() {
        assert_eq!(java_hash("/storage/emulated/0/dcim/camera"), -1_739_773_001);
        assert_eq!(java_hash(""), 0);
    }

    #[test]
    fn tables_have_folders() {
        assert!(Rules::of("images").allows("DCIM/Vacation/", "image/png"));
        assert!(Rules::of("images").allows("/pictures", "image/png"));
        assert!(!Rules::of("images").allows("Movies", "image/png"));
        assert!(!Rules::of("downloads").allows("Pictures", "image/png"));
        assert!(Rules::of("files").allows("Pictures", "image/png"));
        assert!(!Rules::of("files").allows("Pictures", "text/plain"));
        assert!(!Rules::of("files").allows("", "text/plain"));
        assert!(Rules::of("video").takes("video/mp4") && !Rules::of("video").takes("image/png"));
    }

    #[test]
    fn a_path_gives_columns() {
        let all = columns(&format!("{STORAGE}/Download/a/b.txt"));
        let of = |name: &str| all.iter().find(|(n, _)| *n == name).unwrap().1.clone();
        assert_eq!(of("relative_path"), Value::from("Download/a/"));
        assert_eq!((of("bucket_display_name"), of("_display_name")), (Value::from("a"), Value::from("b.txt")));
        assert_eq!(of("is_download"), Value::Int(1));
        assert_eq!(columns(&format!("{STORAGE}/b.txt"))[2].1, Value::from("/"));
    }
}
