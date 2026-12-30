//! Files that the user drops on the window.

use std::path::{Path, PathBuf};

const APPS: [&str; 4] = ["apk", "apks", "xapk", "apkm"];

pub fn is_app(file: &Path) -> bool {
    let extension = file.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    extension.is_some_and(|e| APPS.contains(&e.as_str()))
}

/// Copies a file or a folder into the folder that the app shares with the host. A file that has the name already stays.
pub fn share(from: &Path, folder: &Path) -> std::io::Result<PathBuf> {
    let name = from.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(folder)?;
    let to = free_name(&folder.join(name));
    // A folder must not be copied into itself.
    if from.is_dir() && !folder.canonicalize()?.starts_with(from.canonicalize()?) {
        copy_folder(from, &to)?;
    } else {
        std::fs::copy(from, &to)?;
    }
    Ok(to)
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        // Links can lead out of the folder, so they are not followed.
        match entry.file_type()? {
            kind if kind.is_dir() => copy_folder(&entry.path(), &target)?,
            kind if kind.is_file() => _ = std::fs::copy(entry.path(), target)?,
            _ => {}
        }
    }
    Ok(())
}

fn free_name(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let end = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let names = (2..).map(|n| path.with_file_name(format!("{stem} {n}{end}")));
    std::iter::once(path.to_owned()).chain(names).find(|p| !p.exists()).unwrap_or_else(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_are_opened_and_other_files_are_not() {
        assert!(is_app(Path::new("/a/Notes.APK")) && is_app(Path::new("x.xapk")));
        assert!(!is_app(Path::new("photo.jpg")) && !is_app(Path::new("apk")));
    }

    #[test]
    fn a_file_never_replaces_another_one() {
        let folder = tempfile::tempdir().unwrap();
        let (from, shared) = (folder.path().join("a.txt"), folder.path().join("shared"));
        std::fs::write(&from, "new").unwrap();
        assert_eq!(share(&from, &shared).unwrap(), shared.join("a.txt"));
        assert_eq!(share(&from, &shared).unwrap(), shared.join("a 2.txt"));
        assert_eq!(std::fs::read_to_string(shared.join("a 2.txt")).unwrap(), "new");
    }

    #[test]
    fn a_folder_is_copied_with_its_files() {
        let folder = tempfile::tempdir().unwrap();
        let from = folder.path().join("photos");
        std::fs::create_dir_all(from.join("old")).unwrap();
        std::fs::write(from.join("old/1.jpg"), "1").unwrap();
        let to = share(&from, &folder.path().join("shared")).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("old/1.jpg")).unwrap(), "1");
        assert!(share(&from, &from.join("inside")).is_err());
    }
}
