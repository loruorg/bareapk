//! Parts of the app that a person has switched on, in a file of the profile, so they are on again after the next start.

use std::path::PathBuf;

use parking_lot::Mutex;

use crate::kept;

pub(crate) struct Enabled {
    file: PathBuf,
    /// Class names.
    names: Mutex<Vec<String>>,
}

impl Enabled {
    /// `names` are those of the file. A damaged file switches all of them off, which the person sees.
    pub fn new(file: PathBuf, names: Vec<String>) -> Self {
        Self { file, names: Mutex::new(names) }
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
        kept::write(&self.file, &*names);
        true
    }
}
