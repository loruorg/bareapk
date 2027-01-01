//! A browser that stands still together with its app.

use std::sync::atomic::Ordering;

use super::Host;

impl Host {
    /// Nothing of a page runs until [`resume`](Self::resume): no script, no film and no sound. Only what was asked of the browser
    /// before is still done.
    pub fn pause(&self) {
        *self.is_paused.lock() = true;
        // A browser can be about to start.
        if self.work.lock().has_thread {
            self.run(|host| {
                // The app can go on already, and it must not do so between this look and the order.
                let is_paused = host.is_paused.lock();
                if let Some(link) = host.link().filter(|_| *is_paused)
                    && let Some(process) = host.process.lock().clone()
                {
                    link.connection.is_still.store(true, Ordering::Release);
                    process.stand_still();
                }
            });
        }
    }

    pub fn resume(&self) {
        let mut is_paused = self.is_paused.lock();
        if !std::mem::take(&mut *is_paused) {
            return;
        }
        let process = self.process.lock().clone();
        if let Some(process) = process {
            process.go_on();
        }
        if let Some(link) = self.link() {
            link.connection.is_still.store(false, Ordering::Release);
        }
    }
}
