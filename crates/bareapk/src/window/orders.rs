//! What the window wants from the app, in order. The thread of the window never waits for the app.

use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, PoisonError},
    thread,
};

use bareapk_control::{Engine, PointerAction, Request};

#[derive(Default)]
pub struct Orders {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<Request>,
    closed: bool,
}

/// Joins a new order to the last one that waits, when both say the same thing with newer values.
fn join(last: &mut Request, new: &Request) -> bool {
    use PointerAction::Move;
    match (&mut *last, new) {
        (Request::Pointer { action: Move, id: a, .. }, Request::Pointer { action: Move, id: b, .. })
            if a == b => {}
        (Request::Hover { at: Some(_) }, Request::Hover { at: Some(_) })
        | (Request::FitWindow { .. }, Request::FitWindow { .. })
        | (Request::Compose { .. }, Request::Compose { .. })
        | (Request::Redraw, Request::Redraw) => {}
        (
            Request::Scroll { x, y, dx, dy },
            Request::Scroll { x: new_x, y: new_y, dx: more_x, dy: more_y },
        ) => {
            (*x, *y, *dx, *dy) = (*new_x, *new_y, *dx + more_x, *dy + more_y);
            return true;
        }
        (
            Request::CapturedMouse { dx, dy, buttons, scroll },
            Request::CapturedMouse { dx: more_x, dy: more_y, buttons: new_buttons, scroll: more },
        ) if buttons == new_buttons => {
            (*dx, *dy, *scroll) = (*dx + more_x, *dy + more_y, *scroll + more);
            return true;
        }
        _ => return false,
    }
    *last = new.clone();
    true
}

impl Orders {
    pub fn give(&self, order: Request) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.waiting.back_mut().is_some_and(|last| join(last, &order)) {
            state.waiting.push_back(order);
        }
        self.wake.notify_one();
    }

    /// Gives the orders to the app, on a thread of its own, until [`close`](Self::close).
    pub fn follow(self: &Arc<Self>, engine: Arc<dyn Engine>) -> std::io::Result<()> {
        let orders = Arc::clone(self);
        thread::Builder::new().name("window orders".into()).spawn(move || {
            while let Some(order) = orders.next() {
                // An app without a window or without a text field cannot take some input. Nobody has to know.
                let _ = engine.handle(order);
            }
        })?;
        Ok(())
    }

    fn next(&self) -> Option<Request> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self
            .wake
            .wait_while(state, |state| state.waiting.is_empty() && !state.closed)
            .unwrap_or_else(PoisonError::into_inner);
        state.waiting.pop_front()
    }

    /// Lets the thread end after the orders that wait.
    pub fn close(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
        self.wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finger(action: PointerAction, id: u32, x: f32) -> Request {
        Request::Pointer { action, id, x, y: 0.0, pressure: 1.0 }
    }

    #[test]
    fn movements_of_a_captured_mouse_add_up_until_a_button_changes() {
        let mouse = |dx, buttons, scroll| Request::CapturedMouse { dx, dy: 1.0, buttons, scroll };
        let orders = Orders::default();
        for order in [mouse(1.0, 0, 0.0), mouse(2.0, 0, 1.0), mouse(4.0, 1, 0.0)] {
            orders.give(order);
        }
        orders.close();
        let got: Vec<_> = std::iter::from_fn(|| orders.next()).collect();
        assert_eq!(
            got,
            [Request::CapturedMouse { dx: 3.0, dy: 2.0, buttons: 0, scroll: 1.0 }, mouse(4.0, 1, 0.0)]
        );
    }

    #[test]
    fn moves_are_joined_and_other_orders_keep_their_place() {
        use PointerAction::{Down, Move, Up};
        let orders = Orders::default();
        for order in [
            finger(Down, 0, 1.0),
            finger(Move, 0, 2.0),
            finger(Move, 0, 3.0),
            finger(Move, 1, 9.0),
            finger(Up, 0, 4.0),
            Request::Scroll { x: 0.0, y: 0.0, dx: 0.0, dy: 1.0 },
            Request::Scroll { x: 5.0, y: 0.0, dx: 0.5, dy: 1.0 },
        ] {
            orders.give(order);
        }
        orders.close();
        let got: Vec<_> = std::iter::from_fn(|| orders.next()).collect();
        let scroll = Request::Scroll { x: 5.0, y: 0.0, dx: 0.5, dy: 2.0 };
        let moves = [finger(Move, 0, 3.0), finger(Move, 1, 9.0)];
        let [first, second] = moves;
        assert_eq!(got, [finger(Down, 0, 1.0), first, second, finger(Up, 0, 4.0), scroll]);
    }
}
