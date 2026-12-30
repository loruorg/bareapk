//! Linux and other systems with X11 or Wayland: memory that the program and the display server share.

use std::sync::Arc;

use bareapk_control::{Bounds, FrameView};
use softbuffer::{Context, Rect};
use std::num::NonZeroU32;
use winit::window::Window;

use super::{
    super::view::Place,
    Surface,
    pixels::{Fit, touched},
};

pub(super) struct Buffer {
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    fit: Fit,
    last: Option<(Place, (u32, u32))>,
    /// What the frames before have changed, the newest first. An old buffer lacks it.
    changes: [Bounds; 2],
}

impl Buffer {
    pub fn new(window: &Arc<Window>) -> Result<Self, String> {
        let context = Context::new(Arc::clone(window)).map_err(|error| error.to_string())?;
        let surface =
            softbuffer::Surface::new(&context, Arc::clone(window)).map_err(|error| error.to_string())?;
        Ok(Self { surface, fit: Fit::new((1, 1), (1, 1)), last: None, changes: [Bounds::default(); 2] })
    }
}

impl Surface for Buffer {
    fn show(&mut self, frame: &FrameView<'_>, place: Place, window: (u32, u32)) -> Result<(), String> {
        let text = |error: softbuffer::SoftBufferError| error.to_string();
        let (Some(width), Some(height)) = (NonZeroU32::new(window.0), NonZeroU32::new(window.1)) else {
            return Ok(());
        };
        let (from, to) = ((frame.width, frame.height), (place.width, place.height));
        let all = FrameView::new(from.0, from.1, 0, &[]).damage;
        let new = self.last.replace((place, window)) != Some((place, window)) || !self.fit.is_for(from, to);
        if new {
            self.fit = Fit::new(from, to);
            self.surface.resize(width, height).map_err(text)?;
            self.changes = [all; 2];
        }
        let mut buffer = self.surface.buffer_mut().map_err(text)?;
        let damage = match buffer.age() {
            _ if new => all,
            0 => all,
            1 => frame.damage,
            2 => frame.damage.union(self.changes[0]),
            3 => frame.damage.union(self.changes[0]).union(self.changes[1]),
            _ => all,
        };
        self.changes = [frame.damage, self.changes[0]];
        let stride = window.0 as usize;
        if new || damage == all {
            // The parts beside the picture. A buffer that is new to us can have anything there.
            for (y, row) in buffer.chunks_exact_mut(stride).enumerate() {
                let inside = (place.top as usize..(place.top + place.height) as usize).contains(&y);
                let (left, right) = (place.left as usize, (place.left + place.width) as usize);
                let (left, right) =
                    if inside { (left.min(stride), right.min(stride)) } else { (stride, stride) };
                row[..left].fill(0);
                row[right..].fill(0);
            }
        }
        let part = touched(damage, from, place);
        if part.is_empty() {
            return Ok(());
        }
        let columns = part.left as u32..part.right as u32;
        for y in part.top as u32..part.bottom as u32 {
            let start = (place.top + y) as usize * stride + (place.left + columns.start) as usize;
            let Some(row) = buffer.get_mut(start..start + columns.len()) else { break };
            self.fit.row(frame, y, columns.clone(), row);
        }
        if new || damage == all {
            return buffer.present().map_err(text);
        }
        let shown = touched(frame.damage, from, place);
        let (width, height) = ((shown.right - shown.left) as u32, (shown.bottom - shown.top) as u32);
        let (Some(width), Some(height)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
            return Ok(());
        };
        let (x, y) = (place.left + shown.left as u32, place.top + shown.top as u32);
        buffer.present_with_damage(&[Rect { x, y, width, height }]).map_err(text)
    }
}
