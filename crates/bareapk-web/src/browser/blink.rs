//! A cursor that blinks. The browser sends a picture each time, for as long as a field of the page has the cursor. That is no
//! movement of the page. A phone tells nobody of it, so a tool that waits until an app rests must not wait for it either.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bareapk_gfx::bitmap::Bitmap;

use super::page::Core;
use super::{Host, twins};
use crate::page::Picture;

/// A cursor changes twice in a second. Pictures that come much faster belong to a movement.
const PAUSE: Duration = Duration::from_millis(250);
/// The widest cursor, in units of the page. A letter moves the cursor too, so it always changes more than this.
const WIDEST: f32 = 2.0;

/// How many tools wait until the app rests.
#[derive(Default)]
pub(super) struct Waiters(AtomicU32);

/// While somebody has this, the app does not draw a cursor that blinks.
pub struct StillCursors(Arc<Host>);

impl Drop for StillCursors {
    fn drop(&mut self) {
        if self.0.waiters.0.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.open_pages().iter().for_each(|page| page.show_held_back());
        }
    }
}

impl Host {
    /// Keeps the cursors of pages as they are until the answer is dropped.
    pub fn hold_cursors(self: &Arc<Self>) -> StillCursors {
        self.waiters.0.fetch_add(1, Ordering::AcqRel);
        StillCursors(self.clone())
    }

    pub(super) fn holds_cursors(&self) -> bool {
        self.waiters.0.load(Ordering::Acquire) > 0
    }
}

impl Core {
    /// Lets the app draw a new picture, unless it shows only a cursor and a tool waits for rest.
    pub(super) fn redraw(&self, is_blink: bool) {
        let is_held_back = is_blink && self.host.holds_cursors();
        self.state.lock().is_held_back = is_held_back;
        if !is_held_back {
            self.client.redraw();
        }
    }

    fn show_held_back(&self) {
        if std::mem::take(&mut self.state.lock().is_held_back) {
            self.client.redraw();
        }
    }

    /// Whether a picture differs from the one that shows only by a cursor.
    pub(super) fn is_blink(&self, new: &Bitmap, at: (i32, i32), taken: Instant) -> bool {
        let (widest, edge) = {
            let state = self.state.lock();
            if !state.flow.was_still(taken, PAUSE) {
                return false;
            }
            // The edges of a cursor can lie between two pixels.
            ((WIDEST * state.size.density).ceil() as usize + 1, state.edge())
        };
        // Pictures share their pixels, so this copies none.
        let shown = match &*self.picture.lock() {
            Picture::Pixels { bitmap, x, y } if (*x, *y) == at => bitmap.clone(),
            _ => return false,
        };
        width_of_change(&shown, new, edge).is_some_and(|width| width <= widest)
    }
}

/// How many columns lie between the first and the last one that differ. None for pictures of other sizes.
fn width_of_change(old: &Bitmap, new: &Bitmap, edge: u32) -> Option<usize> {
    let pixel = new.info().stride() / (new.width() as usize).max(1);
    let mut change: Option<(usize, usize)> = None;
    twins::each_row(old, new, edge, |a, b| {
        if a != b {
            let differs = |x: &usize| a[x * pixel..][..pixel] != b[x * pixel..][..pixel];
            let columns = 0..a.len() / pixel;
            if let (Some(first), Some(last)) = (columns.clone().find(differs), columns.rev().find(differs)) {
                let (left, right) = change.unwrap_or((first, last));
                change = Some((left.min(first), right.max(last)));
            }
        }
        true
    })?;
    Some(change.map_or(0, |(left, right)| right - left + 1))
}

#[cfg(test)]
mod tests {
    use bareapk_gfx::bitmap::ImageInfo;

    use super::*;

    #[test]
    fn a_cursor_is_narrow() {
        let page = || Bitmap::new(ImageInfo::rgba(60, 40)).unwrap();
        let (old, new) = (page(), page());
        assert_eq!(width_of_change(&old, &new, 1), Some(0));
        let paint = |bitmap: &Bitmap, x: usize, y: usize| {
            let at = y * bitmap.stride() + x * 4;
            bitmap.write().bytes_mut()[at..at + 4].fill(0xff);
        };
        for y in 10..30 {
            paint(&new, 20, y);
            paint(&new, 22, y);
        }
        assert_eq!(width_of_change(&old, &new, 1), Some(3));
        paint(&new, 31, 12);
        assert_eq!(width_of_change(&old, &new, 1), Some(12));
        assert_eq!(width_of_change(&old, &Bitmap::new(ImageInfo::rgba(60, 42)).unwrap(), 1), None);
    }
}
