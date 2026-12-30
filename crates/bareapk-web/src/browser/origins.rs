//! The origins of pages, which are the names under which a browser keeps what they store. It has no list of them itself.

use std::collections::BTreeSet;
use std::path::PathBuf;

use parking_lot::Mutex;

pub(super) struct Origins {
    file: PathBuf,
    known: Mutex<BTreeSet<String>>,
}

impl Origins {
    pub fn open(file: PathBuf) -> Self {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        Self { file, known: Mutex::new(text.lines().map(str::to_owned).collect()) }
    }

    /// Notes the origin of a document. Those without a name of their own store nothing.
    pub fn add(&self, origin: &str) {
        let is_named = origin.starts_with("http") || origin.starts_with("file:");
        if !is_named || !self.known.lock().insert(origin.to_owned()) {
            return;
        }
        let text: String = self.all().iter().map(|origin| format!("{origin}\n")).collect();
        // Without the file, the next session does not know what older ones have stored.
        let _ = std::fs::write(&self.file, text);
    }

    pub fn all(&self) -> Vec<String> {
        self.known.lock().iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_last() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("browser.origins");
        let first = Origins::open(file.clone());
        for origin in ["https://b.test", "https://a.test:8443", "https://b.test", "null", "://"] {
            first.add(origin);
        }
        assert_eq!(Origins::open(file).all(), ["https://a.test:8443", "https://b.test"]);
    }
}
