//! Pages that the browser has made and that nobody has taken yet. It announces each one a moment after it was made.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

/// The sessions of new pages by the name of the page. None after the end of the browser.
pub(super) struct Announced {
    sessions: Mutex<Option<HashMap<String, String>>>,
    news: Condvar,
}

impl Default for Announced {
    fn default() -> Self {
        Self { sessions: Mutex::new(Some(HashMap::new())), news: Condvar::new() }
    }
}

impl Announced {
    pub fn add(&self, target: String, session: String) {
        if let Some(sessions) = &mut *self.sessions.lock() {
            sessions.insert(target, session);
        }
        self.news.notify_all();
    }

    /// The browser is gone and announces nothing any more.
    pub fn end(&self) {
        self.sessions.lock().take();
        self.news.notify_all();
    }

    /// The session of a page. It waits for it as long as the browser is there, and no longer than this.
    pub fn take(&self, target: &str, patience: Duration) -> Option<String> {
        let mut sessions = self.sessions.lock();
        let end = Instant::now() + patience;
        loop {
            if let Some(session) = sessions.as_mut()?.remove(target) {
                return Some(session);
            }
            if self.news.wait_until(&mut sessions, end).timed_out() {
                return sessions.as_mut()?.remove(target);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_waits_for_a_browser_that_is_gone() {
        const LONG: Duration = Duration::from_secs(60);
        let all = Announced::default();
        all.add("first".into(), "1".into());
        assert_eq!(all.take("first", LONG).as_deref(), Some("1"));
        assert_eq!(all.take("first", Duration::ZERO), None);
        let start = Instant::now();
        std::thread::scope(|scope| {
            let (late, never) =
                (scope.spawn(|| all.take("late", LONG)), scope.spawn(|| all.take("never", LONG)));
            std::thread::sleep(Duration::from_millis(50));
            all.add("late".into(), "2".into());
            assert_eq!(late.join().unwrap().as_deref(), Some("2"));
            all.end();
            assert_eq!(never.join().unwrap(), None);
        });
        assert_eq!(all.take("other", LONG), None);
        assert!(start.elapsed() < LONG / 2);
    }
}
