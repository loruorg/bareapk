//! The windows that a person can see, for whoever reads their views.

use bareapk_vm::{Env, Thrown};

use super::{OPAQUE, Windows};

/// A window in sight, by something that all processes know.
pub(crate) struct InSight {
    /// The number of its layer.
    pub layer: i32,
    pub focused: bool,
}

impl Windows {
    /// The windows in sight, the lowest first. One without transparent parts that fills the screen hides all below it.
    pub fn in_sight(&self, env: &Env) -> Result<Vec<InSight>, Thrown> {
        let (width, height) = self.session.device.state().size();
        let mut out = Vec::new();
        for w in self.list.lock().iter().filter(|w| w.visible) {
            let (left, top, right, bottom) = w.frame;
            let fills = left <= 0 && top <= 0 && right >= width && bottom >= height;
            if fills && OPAQUE.contains(&env.field::<i32>(w.params.get(env), "format")?) {
                out.clear();
            }
            out.push(InSight { layer: w.layer.number(), focused: w.focused });
        }
        Ok(out)
    }

    /// The numbers of the processes that have windows, each once.
    pub fn processes(&self) -> Vec<i32> {
        let mut pids: Vec<i32> = self.list.lock().iter().map(|w| w.pid).collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    /// The process of the window with the focus.
    pub fn focused_process(&self) -> Option<i32> {
        self.list.lock().iter().find(|w| w.focused).map(|w| w.pid)
    }
}
