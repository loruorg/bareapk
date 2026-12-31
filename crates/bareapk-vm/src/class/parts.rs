//! The [parts](bareapk_dex::parts) with the code that a DEX file of the platform does not have. The folder `X.dex.parts` has them,
//! each with its number as the name. A session reads a part when one of its methods runs for the first time.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bareapk_dex::{Code, parts};

use crate::mem::space::Space;

pub(crate) struct Parts {
    folder: PathBuf,
    /// Code has to lie in the range of the runtime, like the DEX files.
    space: Arc<Space>,
    /// What this session has read, by number.
    known: Mutex<BTreeMap<u32, &'static [u8]>>,
}

impl Parts {
    /// The parts of a DEX file. None if the file is whole.
    pub fn of(space: &Arc<Space>, file: &Path) -> Option<Arc<Parts>> {
        let mut folder = file.as_os_str().to_owned();
        folder.push(".parts");
        let folder = PathBuf::from(folder);
        folder.is_dir().then(|| Arc::new(Parts { folder, space: space.clone(), known: Mutex::default() }))
    }

    /// The code item for an offset of the DEX file. This can wait for a server.
    pub fn code(&self, off: u32) -> Result<Code<'static>, String> {
        let number = parts::part_of(off);
        let path = self.folder.join(number.to_string());
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let part = match known.get(&number) {
            Some(part) => part,
            None => {
                let part = self.read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                known.entry(number).or_insert(part)
            }
        };
        match parts::code(part, off) {
            Ok(Some(code)) => Ok(code),
            Ok(None) => Err(format!("{} has no code for the offset {off}", path.display())),
            Err(error) => Err(format!("{} is damaged: {error}", path.display())),
        }
    }

    fn read(&self, path: &Path) -> io::Result<&'static [u8]> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len() as usize;
        self.space.add_bytes(len, |bytes| file.read_exact(bytes))
    }
}
