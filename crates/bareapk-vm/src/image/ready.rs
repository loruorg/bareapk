//! The memory of a runtime, which another thread maps while the session still opens the files of its app. That thread also
//! brings the pages that the last start needed, so the main thread finds them when it starts the runtime.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, sync_channel};

use super::format::Key;
use super::{load, pages};
use crate::vm::{Memory, StartImages};

/// Memory that is ready, or will be soon. Whoever does not take it gives it back.
pub struct Ready(Receiver<Memory>);

impl Ready {
    /// Starts to map the start image that the last session of an app had. `app` is the folder of the images of the app, see
    /// [`Options::app_images`](crate::Options::app_images). None without a thread.
    ///
    /// Without a list of pages from an earlier session nothing happens, and the runtime maps its image itself.
    pub fn begin(images: StartImages, platform: PathBuf, app: PathBuf) -> Option<Ready> {
        let (tell, told) = sync_channel(1);
        let work = move || {
            let Some(list) = pages::last_list(&app, &images.folder) else { return };
            list.bring_program_aside();
            // 32-bit code shares its addresses with the runtime. The session makes room for both first.
            if list.is_small {
                return;
            }
            let Ok(Some(memory)) = map(&images, list.platform, &platform) else { return };
            let (space, areas) = (memory.space.clone(), memory.space.new_areas());
            if tell.send(memory).is_ok() {
                list.bring(&space, &areas);
            }
        };
        std::thread::Builder::new().name("read ahead".into()).spawn(work).ok()?;
        Some(Ready(told))
    }

    /// The memory with the image for this key. None if there is none, or if it is for another key.
    pub(super) fn take(self, key: &Key) -> Option<Memory> {
        self.0.recv().ok().filter(|memory| memory.key.as_ref() == Some(key))
    }
}

fn map(images: &StartImages, key: Key, platform: &Path) -> Result<Option<Memory>, super::format::Refused> {
    load::find(images, key, platform, false, false)
}
