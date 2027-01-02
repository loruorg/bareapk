//! A browser can end by itself before a page is there, for example when its process for graphics does not come up on a busy
//! computer. A phone has no such case, and an app would tell its user that the page cannot be loaded. So the page gets a second
//! browser, and the app hears nothing of it.

use super::page::{Core, State};
use crate::page::{Event, Load};

/// What the embedder wants to see and what is not there yet.
pub(super) struct Order {
    load: Load,
    is_second: bool,
}

impl Order {
    /// None for a form, because its server may have it already.
    pub fn of(load: &Load, is_second: bool) -> Option<Self> {
        (!matches!(load, Load::Post { .. })).then(|| Self { load: load.clone(), is_second })
    }
}

/// The script in an address that is one.
pub(super) fn script_in(url: &str) -> Option<&str> {
    const KIND: &str = "javascript:";
    url.get(..KIND.len()).filter(|kind| kind.eq_ignore_ascii_case(KIND)).map(|_| &url[KIND.len()..])
}

impl State {
    /// Nobody waits for a document any more.
    pub(super) fn nothing_waits(&mut self) {
        (self.pending, self.order) = (None, None);
    }

    /// Another document comes. If the browser shows the words of an error now, that page may not have told its end yet, and nobody wants
    /// to hear it: the embedder got the end together with the error.
    pub(super) fn leave_error(&mut self) {
        if std::mem::take(&mut self.is_error) {
            self.is_loading = false;
        }
    }
}

impl Core {
    /// Gives an order to a new browser, because the one that had it has ended. False if that was the second one already.
    pub(super) fn begin_again(&self, order: Option<Order>) -> bool {
        let Some(order) = order.filter(|order| !order.is_second && !self.is_closed()) else { return false };
        if self.host.is_over() {
            return false;
        }
        let text =
            "the browser has ended before the page was there, so it starts again without the graphics card";
        self.client.event(Event::Note(text.into()));
        self.go_to(order.load, true);
        true
    }

    /// An order found no browser any more. The page hears of that end too, so only one of both may begin again.
    pub(super) fn lost_browser(&self, url: &str) {
        let order = {
            let mut state = self.state.lock();
            if state.place.is_some() {
                return;
            }
            state.order.take()
        };
        if !self.begin_again(order) {
            self.navigation_failed(url, "net::ERR_FAILED");
        }
    }
}
