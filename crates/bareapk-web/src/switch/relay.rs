//! What the browser says about a page that the small engine had before.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::Switch;
use crate::page::*;

/// Listens to the browser for a page that the small engine had before.
pub(super) struct Relay {
    pub page: Weak<Switch>,
    /// The browser loads what is on the screen already, so its first events are not news.
    pub quiet: Mutex<Option<Vec<Later>>>,
}

pub(super) type Later = Box<dyn FnOnce(&dyn Page) + Send>;

impl Relay {
    fn client(&self) -> Option<Arc<Switch>> {
        self.page.upgrade().filter(|p| !p.is_closed.load(Ordering::Acquire))
    }
}

impl Client for Relay {
    fn redraw(&self) {
        if let Some(page) = self.client() {
            page.client.redraw();
        }
    }

    fn event(&self, event: Event) {
        let Some(page) = self.client() else { return };
        let is_quiet = self.quiet.lock().is_some();
        if is_quiet {
            match &event {
                // What the embedder knows already.
                Event::Started { .. }
                | Event::Visited { .. }
                | Event::Visible { .. }
                | Event::Progress(_)
                | Event::Title(_)
                | Event::Resource { .. } => return,
                Event::Finished { .. } => {
                    let waiting = self.quiet.lock().take().unwrap_or_default();
                    let browser = page.state.lock().browser.clone();
                    if let Some(browser) = browser {
                        waiting.into_iter().for_each(|work| work(&*browser));
                    }
                    return;
                }
                _ => {}
            }
        }
        if let Event::History { entries, current } = event {
            // The pages before the browser came belong to the same history.
            let (all, current) = {
                let mut state = page.state.lock();
                state.browser_place = current;
                let before = state.past.iter().map(|p| p.entry.clone());
                let all: Vec<Entry> = before.chain(entries).collect();
                (all, state.past.len() + current)
            };
            return page.client.event(Event::History { entries: all, current });
        }
        page.client.event(event);
    }

    fn ask(&self, question: Question) {
        if let Some(page) = self.client() {
            page.client.ask(question);
        }
    }

    fn takes_over(&self, request: Request, reply: Reply<bool>) {
        match self.client() {
            Some(page) => page.client.takes_over(request, reply),
            None => reply(true),
        }
    }

    fn load(&self, request: Request, reply: Reply<Decision>) {
        match self.client() {
            Some(page) => page.client.load(request, reply),
            None => reply(Decision::Fail(LoadError::Aborted)),
        }
    }

    fn call(&self, call: ObjectCall, reply: Reply<Result<ScriptValue, String>>) {
        match self.client() {
            Some(page) => page.client.call(call, reply),
            None => reply(Ok(ScriptValue::Undefined)),
        }
    }

    fn message(&self, port: u64, message: Message) {
        if let Some(page) = self.client() {
            page.client.message(port, message);
        }
    }
}
