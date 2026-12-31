//! A display that the app has made. Its windows are put together for a surface of the app and not for the host. The app can read
//! this surface, or show it as a part of a window of its own.

use std::sync::Arc;

use bareapk_gfx::geom::IRect;
use parking_lot::Mutex;

use super::{Part, Picture, Shown, parts_of};
use crate::mix::Stack;
use crate::natives::view::surface::{Layer, Target};

/// What decides how a part looks: its picture, its place and its size, and the bits of its transparency and its shadow.
type Sign = ((i32, u64), (i32, i32), (u32, u32), (u32, u32));

fn sign(part: &Part) -> Sign {
    (part.mark, (part.x, part.y), part.size, (part.alpha.to_bits(), part.dim.to_bits()))
}

#[derive(Default)]
struct Inside {
    size: (u32, u32),
    /// None while the app has no surface for it.
    target: Option<Target>,
    /// The lowest first.
    windows: Vec<Shown>,
    /// What the surface shows now.
    last: Vec<Sign>,
}

#[derive(Default)]
pub(crate) struct Wall(Mutex<Inside>);

impl Wall {
    pub fn set_size(&self, size: (u32, u32)) {
        let mut inside = self.0.lock();
        inside.size = size;
        inside.last.clear();
    }

    pub fn set_target(&self, target: Option<Target>) {
        let mut inside = self.0.lock();
        inside.target = target;
        inside.last.clear();
    }

    pub fn set_windows(&self, windows: Vec<Shown>) {
        self.0.lock().windows = windows;
    }

    /// Gives the surface the present picture, if it is another one than before.
    pub(super) fn show(&self, layers: &[Arc<Layer>]) {
        let (target, picture) = {
            let mut inside = self.0.lock();
            let Some(target) = inside.target.clone() else { return };
            let parts = parts_of(layers, &inside.windows);
            let new: Vec<Sign> = parts.iter().map(sign).collect();
            if new == inside.last {
                return;
            }
            inside.last = new;
            let (width, height) = inside.size;
            let pieces: Vec<_> = parts.iter().map(Part::piece).collect();
            let mut pixels = vec![0; width as usize * height as usize * 4];
            let all = IRect::new(0, 0, width as i32, height as i32);
            Stack::new(&pieces, width, height).mix(&mut pixels, all);
            (target, Picture { width, height, pixels })
        };
        // The surface can be a part of the screen, which asks for the walls again.
        target.present_scaled(picture);
    }
}
