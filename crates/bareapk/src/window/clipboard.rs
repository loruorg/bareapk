//! One clipboard for the host and the app. The app sees the text of the host when its window gets the focus.

use std::sync::{Arc, Mutex, PoisonError};

use bareapk_control::{Engine, Reply, Request};

use super::orders::Orders;

#[derive(Clone, Default)]
pub struct Clipboard(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    /// The clipboard of the host. It stays open, because on some hosts the text goes away with the program that wrote it.
    host: Option<arboard::Clipboard>,
    /// The text that both sides have.
    same: Option<String>,
}

impl State {
    fn host(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.host.is_none() {
            self.host = arboard::Clipboard::new().ok();
        }
        self.host.as_mut()
    }
}

impl Clipboard {
    /// Gives a new text of the host to the app.
    pub fn give_to(&self, orders: &Orders) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(text) = state.host().and_then(|host| host.get_text().ok()) else { return };
        if state.same.as_ref() != Some(&text) {
            state.same = Some(text.clone());
            orders.give(Request::SetClipboard { text });
        }
    }

    /// The app has a new text, which the host gets. Another thread asks for it, because the app can be busy.
    pub fn take_from(&self, engine: Arc<dyn Engine>) {
        let own = self.clone();
        std::thread::spawn(move || {
            let Ok((Reply::Clipboard { text: Some(text) }, _)) = engine.handle(Request::GetClipboard) else {
                return;
            };
            let mut state = own.0.lock().unwrap_or_else(PoisonError::into_inner);
            if state.same.as_ref() != Some(&text) {
                if let Some(host) = state.host() {
                    // A clipboard that another program holds keeps its own text.
                    let _ = host.set_text(text.clone());
                }
                state.same = Some(text);
            }
        });
    }
}
