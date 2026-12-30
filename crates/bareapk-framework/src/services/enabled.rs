//! Parts of the app that a person has switched on, in a file of the profile, so they are on again after the next start.

use std::path::PathBuf;

use parking_lot::Mutex;

use crate::session::Session;

pub(crate) struct Enabled {
    file: PathBuf,
    /// Class names.
    names: Mutex<Vec<String>>,
}

impl Enabled {
    /// If somebody has switched something on in this file, now or in an earlier session.
    pub fn exists(session: &Session, file: &str) -> bool {
        session.options.profile.join(file).exists()
    }

    pub fn open(session: &Session, file: &str) -> Self {
        let file = session.options.profile.join(file);
        let text = std::fs::read(&file).unwrap_or_default();
        // A damaged file switches all of them off, which the person sees.
        Self { file, names: Mutex::new(serde_json::from_slice(&text).unwrap_or_default()) }
    }

    pub fn all(&self) -> Vec<String> {
        self.names.lock().clone()
    }

    pub fn has(&self, name: &str) -> bool {
        self.names.lock().iter().any(|n| n == name)
    }

    /// Switches a name on or off. False if it was so before.
    pub fn set(&self, name: &str, on: bool) -> bool {
        let mut names = self.names.lock();
        if names.iter().any(|n| n == name) == on {
            return false;
        }
        names.retain(|n| n != name);
        if on {
            names.push(name.to_owned());
        }
        // A profile that cannot be written loses this only at its next start.
        if let Ok(text) = serde_json::to_vec(&*names) {
            let _ = std::fs::write(&self.file, text);
        }
        true
    }
}
