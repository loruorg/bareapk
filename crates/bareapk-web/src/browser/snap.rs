//! Browsers in a snap, as Ubuntu has them. A snap may not open hidden folders of the home folder, and it has a `/tmp` of its
//! own. So its browser works in a folder where the snap keeps its own files, and files for a page are copied there.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

/// In the folder of the profile, with the name of the folder in the snap.
const PLACE: &str = "snap";
/// In the folder in the snap, with the path of the folder of the profile.
const OWNER: &str = "bareapk-owner";
const UPLOADS: &str = "bareapk-uploads";

/// The name of the snap that a program belongs to.
pub fn name_of(program: &Path) -> Option<String> {
    // Every command of a snap is a link to the same program.
    let starts = std::fs::read_link(program).ok()?;
    if starts.file_name()? != "snap" {
        return None;
    }
    // `name`, or `name.command`.
    program.file_name()?.to_str()?.split('.').next().map(str::to_owned)
}

/// The version of a snap, from its description.
pub fn version(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(Path::new("/snap").join(name).join("current/meta/snap.yaml")).ok()?;
    let version = text.lines().find_map(|line| line.strip_prefix("version:"))?;
    Some(version.trim().trim_matches(['\'', '"']).to_owned())
}

/// The folder for the browser of a profile, whose own folder is `own`.
pub fn folder(name: &str, own: &Path) -> std::io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    folder_in(&Path::new(&home).join("snap").join(name).join("common").join("bareapk"), own)
}

fn folder_in(all: &Path, own: &Path) -> std::io::Result<PathBuf> {
    remove_abandoned(all);
    let place = own.join(PLACE);
    let name = match std::fs::read_to_string(&place) {
        Ok(name) if is_name(&name) => name,
        // A new profile never gets the files of an older one with the same path.
        _ => {
            let name = format!("{:016x}", RandomState::new().hash_one(own));
            std::fs::create_dir_all(own)?;
            std::fs::write(&place, &name)?;
            name
        }
    };
    let folder = all.join(name);
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join(OWNER), own.as_os_str().as_encoded_bytes())?;
    // The page that wanted them is gone.
    let _ = std::fs::remove_dir_all(folder.join(UPLOADS));
    Ok(folder)
}

fn is_name(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Removes the folders of profiles that somebody has deleted.
fn remove_abandoned(all: &Path) {
    for entry in std::fs::read_dir(all).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Something without an owner is not from here.
        let Ok(owner) = std::fs::read_to_string(entry.path().join(OWNER)) else { continue };
        let place = std::fs::read_to_string(Path::new(&owner).join(PLACE));
        if is_name(&name) && place.map_or(true, |place| place != name) {
            // The next start tries again.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A copy of a file that the browser can read, with the same name.
pub fn copy_for(folder: &Path, file: &Path) -> std::io::Result<PathBuf> {
    let name = file.file_name().ok_or_else(|| std::io::Error::other("the file has no name"))?;
    let place = folder.join(UPLOADS).join(format!("{:016x}", RandomState::new().hash_one(file)));
    std::fs::create_dir_all(&place)?;
    let copy = place.join(name);
    std::fs::copy(file, &copy)?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_belong_to_their_profiles() {
        let root = tempfile::tempdir().unwrap();
        let (all, own) = (root.path().join("all"), root.path().join("profile/web/browser"));
        let first = folder_in(&all, &own).unwrap();
        std::fs::write(first.join("cookies"), "secret").unwrap();
        assert_eq!(folder_in(&all, &own).unwrap(), first);
        assert!(first.join("cookies").exists());
        // The same path is another profile after the first one was deleted.
        std::fs::remove_dir_all(root.path().join("profile")).unwrap();
        let second = folder_in(&all, &own).unwrap();
        assert!(second != first && second.is_dir() && !first.exists());
        let file = root.path().join("a file.txt");
        std::fs::write(&file, "words").unwrap();
        let copy = copy_for(&second, &file).unwrap();
        assert!(copy.starts_with(&second) && copy.ends_with("a file.txt"));
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "words");
    }
}
