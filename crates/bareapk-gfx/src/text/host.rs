//! Fonts of the host computer. They are asked last, for characters that no font of the platform has.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use super::family::{FontEntry, FontFamily, FontStyle, Variant};
use super::font::{ColorKind, Face, FontSource};
use super::locale::LocaleList;

/// Fonts that are looked up when they are needed.
#[derive(Debug, Default)]
pub struct HostFonts {
    folders: Vec<PathBuf>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// Files that were not opened yet. `None` before the first question.
    files: Option<Vec<PathBuf>>,
    families: Vec<Arc<FontFamily>>,
}

/// Fonts in one collection file that are looked at.
const MOST_IN_FILE: u32 = 32;

impl HostFonts {
    /// The folders where the operating system keeps fonts.
    pub fn system() -> Arc<HostFonts> {
        let mut folders: Vec<PathBuf> = Vec::new();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if cfg!(target_os = "macos") {
            folders.extend(["/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
            folders.extend(home.map(|h| h.join("Library/Fonts")));
        } else if cfg!(windows) {
            let root = std::env::var_os("SystemRoot").map_or_else(|| "C:\\Windows".into(), PathBuf::from);
            folders.push(root.join("Fonts"));
        } else {
            folders.extend(["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from));
            folders.extend(home.map(|h| h.join(".local/share/fonts")));
        }
        HostFonts::in_folders(folders)
    }

    pub fn in_folders(folders: Vec<PathBuf>) -> Arc<HostFonts> {
        Arc::new(HostFonts { folders, state: Mutex::default() })
    }

    pub(super) fn family(&self, i: u16) -> Option<Arc<FontFamily>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).families.get(i as usize).cloned()
    }

    /// The number of a family with the character. `color` prefers emoji fonts.
    pub(super) fn find(&self, c: u32, color: bool) -> Option<u16> {
        // Nothing has a letter for these.
        let never = c & 0xfffe == 0xfffe || (0xfdd0..=0xfdef).contains(&c);
        if never || c < 0x20 || (0xe000..=0xf8ff).contains(&c) || c >= 0xf0000 {
            return None;
        }
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let State { files, families } = &mut *s;
        let files = files.get_or_insert_with(|| {
            let mut list = Vec::new();
            self.folders.iter().for_each(|f| collect(f, 0, &mut list));
            // The same order on each run. Emoji fonts first, because they are asked for most.
            list.sort_by_key(|p| (!p.to_string_lossy().to_lowercase().contains("emoji"), p.clone()));
            list
        });
        let fits = |f: &FontFamily| f.covers(c) && f.is_color_emoji() == color;
        if let Some(i) = families.iter().position(|f| fits(f)) {
            return Some(i as u16);
        }
        while !files.is_empty() {
            let path = files.remove(0);
            let first = families.len();
            families.extend(open(&path));
            if let Some(i) = families[first..].iter().position(|f| fits(f)) {
                return Some((first + i) as u16);
            }
        }
        families.iter().position(|f| f.covers(c)).map(|i| i as u16)
    }
}

fn collect(folder: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            if depth < 6 {
                collect(&path, depth + 1, out);
            }
        } else if path.file_stem().is_some_and(|n| n.eq_ignore_ascii_case("LastResort")) {
            // It has a picture of a box for every character.
        } else if path
            .extension()
            .is_some_and(|x| ["ttf", "otf", "ttc", "otc"].iter().any(|k| x.eq_ignore_ascii_case(k)))
        {
            out.push(path);
        }
    }
}

fn open(path: &Path) -> Vec<Arc<FontFamily>> {
    let Ok(source) = FontSource::open(path) else { return Vec::new() };
    (0..MOST_IN_FILE)
        .map_while(|i| Face::new(&source, i, &[]))
        .filter_map(|f| {
            let locales = LocaleList::new(if f.color_kind() == ColorKind::None { "" } else { "und-Zsye" });
            let (weight, italic) = f.style();
            let entry = Arc::new(FontEntry::new(f, FontStyle { weight, italic }));
            FontFamily::new(vec![entry], locales, Variant::Default, false, false)
        })
        .collect()
}
