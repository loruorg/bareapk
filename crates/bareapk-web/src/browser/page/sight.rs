//! Who sees a page, and who has the keys, as the browser must know it. Each page is in a window of the browser, and a closed
//! window tells the document that nobody sees it: its animations stand still, and its timers are slow, as on a phone.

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
            Some(window) => {
                self.apply_window(place, window);
                self.order(place, window);
            }
            None if is_hidden => self.find_window(place),
            // It is open from the start.
            None => {}
        }
        if !is_hidden {
            self.apply_focus(place);
            self.cast(place);
        }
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
                    me.apply_window(place, window);
                    // A new page is in front of the others. It stays there if somebody sees it.
                    if me.state.lock().sight == Sight::Hidden {
                        me.order(place, window);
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

    /// A window is closed as long as all pages in it are hidden.
    fn apply_window(&self, place: &Place, window: i64) {
        let is_hidden = self.state.lock().sight == Sight::Hidden;
        let is_closed = is_hidden && self.neighbor(place, window).is_none();
        if place.link.closes_window(window, is_closed) {
            let state = if is_closed { "minimized" } else { "normal" };
            let params = json!({ "windowId": window, "bounds": { "windowState": state } });
            place.link.connection.send(None, "Browser.setWindowBounds", params, None::<fn(super::Outcome)>);
        }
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
