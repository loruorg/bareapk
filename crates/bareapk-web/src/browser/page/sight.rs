//! Who sees a page, and who has the keys, as the browser must know it. Each page is in a window of the browser, and a closed
//! window tells the document that nobody sees it: its animations stand still, and its timers are slow, as on a phone.

use std::time::Instant;

use serde_json::json;

use super::{Core, Place};
use crate::page::Sight;

impl Core {
    /// Opens or closes the window of the page, and lets its pictures come or not.
    pub(super) fn apply_sight(&self, place: &Place) {
        let is_hidden = self.state.lock().sight == Sight::Hidden;
        if is_hidden {
            self.cast(place);
            self.apply_focus(place);
        }
        let window = self.state.lock().own_window;
        match window {
            Some(window) => self.put(place, window),
            None if is_hidden => self.find_window(place),
            // It is open from the start.
            None => {}
        }
        if !is_hidden {
            self.apply_focus(place);
            self.cast(place);
        }
    }

    /// Brings the page to its place in the window.
    fn put(&self, place: &Place, window: i64) {
        // No question for a picture gets between the look at it and the orders.
        let _sending = self.sending.lock();
        if self.apply_window(place, window) {
            self.order(place, window);
        }
    }

    /// Whether the browser still makes a picture of this page, or of any page in a window that closes. It keeps the page awake for
    /// that, and when nobody can see the page before the picture is there, it never comes. So a page is hidden behind the answer.
    fn waits_for_picture(&self, place: &Place, closing: Option<i64>) -> bool {
        let now = Instant::now();
        let pages = place.link.living();
        let busy = pages.iter().filter_map(|page| {
            let state = page.state.lock();
            let counts = std::ptr::eq(&**page, self) || closing.is_some() && state.own_window == closing;
            state.asked.busy_until(now).filter(|_| counts)
        });
        let Some(until) = busy.max() else { return false };
        // The browser can have lost the question, and then no answer leads here.
        let me = self.me.clone();
        self.host.later.run_at(until, move || {
            if let Some(me) = me.upgrade() {
                me.hide_again();
            }
        });
        true
    }

    /// Goes on with what had to wait, if nobody sees the page still.
    pub(super) fn hide_again(&self) {
        self.when_there(|me, place| {
            let window =
                Some(me.state.lock()).filter(|s| s.sight == Sight::Hidden).and_then(|s| s.own_window);
            if let Some(window) = window {
                me.put(place, window);
            }
        });
    }

    /// The browser keeps a page with the focus awake, also in a closed window.
    pub(super) fn apply_focus(&self, place: &Place) {
        let has_focus = {
            let mut state = self.state.lock();
            // A page whose view never had the focus is treated as if it had it, because nobody has taken it away.
            let wants = state.sight != Sight::Hidden && state.focus.unwrap_or(true);
            if std::mem::replace(&mut state.has_focus, wants) == wants {
                return;
            }
            wants
        };
        place.send("Emulation.setFocusEmulationEnabled", json!({ "enabled": has_focus }));
    }

    /// Asks for the window of the page, which opens or closes then as the page needs it.
    pub(super) fn find_window(&self, place: &Place) {
        let (me, session) = (self.me.clone(), place.session.clone());
        let found = move |outcome: super::Outcome| {
            let Some(me) = me.upgrade() else { return };
            // A browser that does not tell it shows the page for ever.
            let Some(window) = outcome.ok().and_then(|answer| answer["windowId"].as_i64()) else { return };
            me.when_there(move |me, place| {
                if place.session == session {
                    me.state.lock().own_window = Some(window);
                    // A new page is in front of the others. It stays there if somebody sees it.
                    if me.state.lock().sight == Sight::Hidden {
                        me.put(place, window);
                    } else {
                        me.apply_window(place, window);
                    }
                }
            });
        };
        let params = json!({ "targetId": place.target });
        place.link.connection.send(None, "Browser.getWindowForTarget", params, Some(found));
    }

    /// Another page in this window that is not hidden.
    fn neighbor(&self, place: &Place, window: i64) -> Option<Place> {
        let pages = place.link.living();
        pages.iter().filter(|page| !std::ptr::eq(&***page, self)).find_map(|page| {
            let state = page.state.lock();
            let is_here = state.own_window == Some(window) && state.sight != Sight::Hidden;
            state.place.clone().filter(|_| is_here)
        })
    }

    /// A window is closed as long as all pages in it are hidden. False if a hidden page has to wait.
    fn apply_window(&self, place: &Place, window: i64) -> bool {
        let is_hidden = self.state.lock().sight == Sight::Hidden;
        let is_closed = is_hidden && self.neighbor(place, window).is_none();
        if is_hidden && self.waits_for_picture(place, is_closed.then_some(window)) {
            return false;
        }
        if place.link.closes_window(window, is_closed) {
            let state = if is_closed { "minimized" } else { "normal" };
            let params = json!({ "windowId": window, "bounds": { "windowState": state } });
            place.link.connection.send(None, "Browser.setWindowBounds", params, None::<fn(super::Outcome)>);
        }
        true
    }

    /// A page behind this one comes to the front now. Its window closes if it is hidden.
    pub(super) fn leave_window(&self, place: &Place) {
        let Some(window) = self.state.lock().own_window else { return };
        for page in place.link.living() {
            let other = {
                let state = page.state.lock();
                state.place.clone().filter(|_| state.own_window == Some(window))
            };
            if let Some(other) = other {
                let _sending = page.sending.lock();
                page.apply_window(&other, window);
            }
        }
    }

    /// Of several pages in one window, the browser shows only that in front.
    fn order(&self, place: &Place, window: i64) {
        if let Some(other) = self.neighbor(place, window) {
            let is_hidden = self.state.lock().sight == Sight::Hidden;
            let front = if is_hidden { &other } else { place };
            front.send("Page.bringToFront", json!({}));
        }
    }
}
