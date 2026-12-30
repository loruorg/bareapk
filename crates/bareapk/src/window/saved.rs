//! What a window remembers in the profile of the app: its place, its size and the zoom.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE: &str = "window.json";

/// Sizes and places are logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub place: Option<(f64, f64)>,
    pub size: Option<(f64, f64)>,
    pub zoom: Option<f64>,
    pub maximized: bool,
}

pub struct File(PathBuf);

impl File {
    pub fn in_profile(profile: &Path) -> Self {
        Self(profile.join(FILE))
    }

    /// The last window of this profile. A missing or damaged file is the same as no window before.
    pub fn read(&self) -> Saved {
        let saved: Saved = std::fs::read(&self.0)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let possible = |(a, b): &(f64, f64)| a.is_finite() && b.is_finite();
        Saved {
            place: saved.place.filter(possible),
            size: saved.size.filter(possible).filter(|(w, h)| *w >= 1.0 && *h >= 1.0),
            zoom: saved.zoom.filter(|z| z.is_finite()),
            ..saved
        }
    }

    /// Writes the file. The next window has the usual place when this fails.
    pub fn write(&self, saved: &Saved) {
        if let Ok(bytes) = serde_json::to_vec(saved) {
            let _ = std::fs::write(&self.0, bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        let file = File::in_profile(folder.path());
        assert_eq!(file.read(), Saved::default());
        let saved = Saved { place: Some((-20.0, 30.0)), size: Some((400.0, 800.0)), ..Saved::default() };
        file.write(&saved);
        assert_eq!(file.read(), saved);
        std::fs::write(folder.path().join(FILE), r#"{"size":[0,-1],"zoom":2}"#).unwrap();
        assert_eq!(file.read(), Saved { zoom: Some(2.0), ..Saved::default() });
        std::fs::write(folder.path().join(FILE), "{").unwrap();
        assert_eq!(file.read(), Saved::default());
    }
}
