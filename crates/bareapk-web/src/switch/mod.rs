//! Chooses the engine for each page: the small one when it can show the page right, else the browser.
//!
//! A page begins in the small engine. When something needs a browser, for example a script or a site in the network, the
//! browser takes the page over with its settings and its history, and it keeps it from then on. The embedder sees one page
//! in both cases.

mod load;
mod page;
mod relay;
mod reply;
mod text;
mod touch;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Instant;

use parking_lot::Mutex;

use crate::browser::Host;
use crate::fling::Fling;
use crate::page::*;
use crate::small::{Drawn, Platform, Source};
use crate::worker::Worker;
use relay::{Later, Relay};

/// Makes pages that begin in the small engine.
pub struct Engines {
    browser: Arc<Host>,
    /// None when there are no fonts, and then every page goes to the browser.
    platform: Box<dyn Fn() -> Option<Arc<Platform>> + Send + Sync>,
    worker: Arc<Worker>,
}

impl Engines {
    /// `platform` gives the fonts when the first page needs them.
    pub fn new(
        browser: Arc<Host>,
        platform: impl Fn() -> Option<Arc<Platform>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self { browser, platform: Box::new(platform), worker: Arc::new(Worker::new("web-small")) })
    }

    pub fn browser(&self) -> &Arc<Host> {
        &self.browser
    }

    pub fn open(self: &Arc<Self>, client: Arc<dyn Client>) -> Arc<dyn Page> {
        Arc::new_cyclic(|me| Switch {
            engines: self.clone(),
            client,
            state: Mutex::default(),
            is_closed: AtomicBool::new(false),
            me: me.clone(),
        })
    }
}

/// A document in the history of the small engine, with all that it takes to show it again.
#[derive(Clone)]
struct Past {
    load: Load,
    entry: Entry,
    scroll: i32,
}

/// What is on the screen from the small engine.
struct Now {
    source: Arc<Source>,
    drawn: Drawn,
    /// Address of the document, for the events.
    address: String,
}

/// What the browser must know when it takes a page over.
#[derive(Default)]
struct Kept {
    objects: BTreeMap<String, (u64, Vec<String>)>,
    scripts: BTreeMap<u64, (String, Vec<String>)>,
    listeners: BTreeMap<String, (u64, Vec<String>)>,
}

#[derive(Default)]
struct State {
    settings: Settings,
    size: Size,
    sight: Sight,
    motion: Motion,
    is_focused: bool,
    kept: Kept,
    past: Vec<Past>,
    current: usize,
    now: Option<Now>,
    browser: Option<Arc<dyn Page>>,
    /// The current entry in the history of the browser.
    browser_place: usize,
    scroll: i32,
    touch: Touch,
    fling: Option<Fling>,
    words: String,
    current_word: usize,
    /// Counts loads, so that an old one does not report after a new one began.
    turn: u64,
}

/// A finger on the page.
#[derive(Default)]
struct Touch {
    start: Option<(f32, f32)>,
    last: f32,
    is_moving: bool,
    /// Times and places of the last movements, for the speed.
    track: Vec<(Instant, f32)>,
}

struct Switch {
    engines: Arc<Engines>,
    client: Arc<dyn Client>,
    state: Mutex<State>,
    is_closed: AtomicBool,
    me: Weak<Switch>,
}

impl Switch {
    /// Runs work on the thread of the small engine, in order.
    fn run(&self, work: impl FnOnce(&Switch) + Send + 'static) {
        let me = self.me.clone();
        self.engines.worker.run(move || {
            if let Some(me) = me.upgrade().filter(|me| !me.is_closed.load(Ordering::Acquire)) {
                work(&me);
            }
        });
    }

    fn browser(&self) -> Option<Arc<dyn Page>> {
        self.state.lock().browser.clone()
    }

    /// Runs work in the browser, which takes the page over if it does not have it yet. The work waits until the page is there.
    fn in_browser(&self, why: &str, work: impl FnOnce(&dyn Page) + Send + 'static) {
        if let Some(browser) = self.browser() {
            return work(&*browser);
        }
        if self.engines.browser.program().is_none() {
            // The page stays, because there is nothing else that could show it.
            return self
                .client
                .event(Event::NeedsBrowser { why: format!("a page does less than it could: {why}") });
        }
        let why = why.to_owned();
        self.run(move |me| {
            if let Some(browser) = me.browser() {
                return work(&*browser);
            }
            let current = {
                let mut state = me.state.lock();
                let at = state.current;
                // The browser makes an entry of its own for this page.
                let page = state.past.get(at).cloned();
                state.past.truncate(at);
                page
            };
            me.client.event(Event::Note(format!("a browser shows this page: {why}")));
            let Some(page) = current else {
                me.hand_over(None, None);
                if let Some(browser) = me.browser() {
                    work(&*browser);
                }
                return;
            };
            let scroll = me.state.lock().scroll;
            let restore: Later = Box::new(move |page| {
                if scroll > 0 {
                    page.scroll_to(0, scroll);
                }
                work(page);
            });
            me.hand_over(Some(page.load), Some(restore));
        });
    }

    /// Opens the page in the browser. With `then`, it is on the screen already and its first events are not reported. False if
    /// this system can have no browser.
    fn hand_over(&self, load: Option<Load>, then: Option<Later>) -> bool {
        let relay = Arc::new(Relay { page: self.me.clone(), quiet: Mutex::new(then.map(|t| vec![t])) });
        let Some(browser) = self.engines.browser.page_for(relay) else { return false };
        {
            let state = self.state.lock();
            browser.set_settings(state.settings.clone());
            if state.size.width > 0 {
                browser.set_size(state.size);
            }
            browser.set_sight(state.sight);
            browser.set_motion(state.motion);
            browser.set_focused(state.is_focused);
            for (name, (id, methods)) in &state.kept.objects {
                browser.add_object(name.clone(), *id, methods.clone());
            }
            for (id, (script, origins)) in &state.kept.scripts {
                browser.add_script(*id, script.clone(), origins.clone());
            }
            for (name, (id, origins)) in &state.kept.listeners {
                browser.listen(*id, name.clone(), origins.clone());
            }
        }
        if let Some(load) = load {
            browser.load(load);
        }
        let mut state = self.state.lock();
        state.fling = None;
        state.browser = Some(browser);
        true
    }

    /// The picture of the small engine stays until the browser has one.
    fn small_picture(&self) -> Picture {
        let state = self.state.lock();
        match &state.now {
            Some(now) => Picture::Drawing { list: now.drawn.list.clone(), background: now.drawn.background },
            None => Picture::None,
        }
    }
}
