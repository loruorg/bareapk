//! A page in the browser: what a person does with it.
//!
//! Each call to an object of the embedder makes a script stand still. In that time the browser throws away all input for the
//! page, and it runs other scripts in the middle of the one that waits, which no page expects. So both wait here until the
//! page can take them, in the order in which they came.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::page::{Core, Place};
use crate::page::{Event, Finger, Input, Key, TouchAction};

/// How long a page may take over one thing before the next one goes to it all the same.
const LIMIT: Duration = Duration::from_secs(1);

type Work = Box<dyn FnOnce(&Core, &Place) + Send>;

enum Order {
    /// Goes to the browser as if a person had done it.
    Give {
        method: &'static str,
        params: Value,
    },
    /// The same for a key, about which the embedder wants to know more.
    Key {
        id: u64,
        params: Value,
    },
    /// Goes to `agent.js`, because the browser has no order for it.
    Agent(String),
    FinishComposing,
    /// Scripts of the embedder.
    Work(Work),
}

impl Order {
    /// Whether scripts of the page can run because of it, before the browser says that it is done.
    fn runs_scripts(&self) -> bool {
        match self {
            Self::Give { method: "Input.dispatchTouchEvent", params } => params["type"] == "touchEnd",
            Self::Give { method, .. } => *method != "Input.dispatchMouseEvent",
            Self::Work(_) => false,
            Self::Key { .. } | Self::Agent(_) | Self::FinishComposing => true,
        }
    }

    /// Whether `next` says all that this one says, so that a slow page needs only `next`.
    fn is_covered_by(&self, next: &Self) -> bool {
        let (Self::Give { params: old, .. }, Self::Give { params: new, .. }) = (self, next) else {
            return false;
        };
        let fingers = |params: &Value| params["touchPoints"].as_array().map(Vec::len);
        ["touchMove", "mouseMoved"].iter().any(|kind| old["type"] == *kind && new["type"] == *kind)
            && fingers(old) == fingers(new)
    }
}

/// What a person has done and the page has not seen yet.
#[derive(Default)]
pub(super) struct Inputs {
    waiting: VecDeque<Order>,
    is_stopped: bool,
    /// The number of the order with which the page is busy.
    under_way: Option<u64>,
    count: u64,
}

impl Inputs {
    fn add(&mut self, order: Order) {
        match self.waiting.back_mut() {
            Some(last) if last.is_covered_by(&order) => *last = order,
            _ => self.waiting.push_back(order),
        }
    }

    /// The next order for the page, if it can take one, and its number if the others have to wait for it.
    fn next(&mut self) -> Option<(Order, Option<u64>)> {
        if self.is_stopped || self.under_way.is_some() {
            return None;
        }
        let order = self.waiting.pop_front()?;
        if order.runs_scripts() {
            self.count += 1;
            self.under_way = Some(self.count);
        }
        Some((order, self.under_way))
    }

    /// Whether something can go to the page now that could not before.
    fn done(&mut self, number: u64) -> bool {
        let was_busy = self.under_way == Some(number);
        if was_busy {
            self.under_way = None;
        }
        was_busy && !self.waiting.is_empty()
    }
}

impl Core {
    /// A script of the page stands still, or goes on.
    pub(super) fn set_stopped(&self, is_stopped: bool) {
        let can_go_on = {
            let mut state = self.state.lock();
            state.inputs.is_stopped = is_stopped;
            !is_stopped && !state.inputs.waiting.is_empty()
        };
        if can_go_on {
            self.when_there(|me, place| me.give_waiting(place));
        }
    }

    fn done(&self, number: Option<u64>) {
        if number.is_some_and(|n| self.state.lock().inputs.done(n)) {
            self.when_there(|me, place| me.give_waiting(place));
        }
    }

    fn give_waiting(&self, place: &Place) {
        loop {
            let next = self.state.lock().inputs.next();
            let Some((order, number)) = next else { return };
            if number.is_some() {
                let me = self.me.clone();
                self.host.later.run_at(Instant::now() + LIMIT, move || {
                    if let Some(me) = me.upgrade() {
                        me.done(number);
                    }
                });
            }
            self.carry_out(place, order, number);
        }
    }

    fn carry_out(&self, place: &Place, order: Order, number: Option<u64>) {
        let me = self.me.clone();
        match order {
            // What the browser refuses is lost for the page, so the log names it.
            Order::Give { method, params } => place.ask(method, params, move |outcome| {
                let Some(me) = me.upgrade().filter(|me| !me.is_closed()) else { return };
                if let Err(why) = outcome {
                    me.client.event(Event::Note(format!("the browser refuses {method}: {why}")));
                }
                me.done(number);
            }),
            Order::Key { id, params } => {
                place.ask("Input.dispatchKeyEvent", params, move |_| {
                    let Some(me) = me.upgrade() else { return };
                    let weak = me.me.clone();
                    me.ask_agent("bareapk.usesKey()".into(), move |is_used| {
                        let Some(me) = weak.upgrade().filter(|me| !me.is_closed()) else { return };
                        // Without an answer the page is gone, perhaps because of the key.
                        me.client.event(Event::KeyDone { id, is_used: is_used.as_bool().unwrap_or(true) });
                    });
                    me.done(number);
                });
            }
            Order::Agent(script) => self.ask_agent(script, move |_| {
                if let Some(me) = me.upgrade() {
                    me.done(number);
                }
            }),
            Order::Work(work) => work(self, place),
            // The same text is written in place of what is composed.
            Order::FinishComposing => self.ask_agent("bareapk.composed()".into(), move |text| {
                let Some(me) = me.upgrade() else { return };
                let place = me.state.lock().place.clone();
                let (Some(place), Some(text)) = (place, text.as_str()) else { return me.done(number) };
                let write = Order::Give { method: "Input.insertText", params: json!({ "text": text }) };
                me.carry_out(&place, write, number);
            }),
        }
    }

    /// Runs work when no script of the page stands still, after all that waits already.
    pub(super) fn in_turn(&self, place: &Place, work: impl FnOnce(&Self, &Place) + Send + 'static) {
        self.state.lock().inputs.add(Order::Work(Box::new(work)));
        self.give_waiting(place);
    }

    pub(super) fn send_input(&self, place: &Place, input: Input) {
        let density = self.state.lock().size.density.max(0.1);
        for order in orders(input, density) {
            self.state.lock().inputs.add(order);
        }
        self.give_waiting(place);
    }
}

fn orders(input: Input, density: f32) -> Vec<Order> {
    let css = |pixels: f32| pixels / density;
    let give = |method, params| vec![Order::Give { method, params }];
    match input {
        Input::Touch { action, fingers } => {
            let point = |f: &Finger| {
                json!({ "x": css(f.x), "y": css(f.y), "id": f.id, "force": f.pressure.clamp(0.0, 1.0),
                    "radiusX": 10, "radiusY": 10 })
            };
            let points: Vec<_> = fingers.iter().map(point).collect();
            let kind = match action {
                TouchAction::Down => "touchStart",
                // The browser sees by itself which finger is gone.
                TouchAction::Move => "touchMove",
                TouchAction::Up if !points.is_empty() => "touchMove",
                TouchAction::Up => "touchEnd",
                TouchAction::Cancel => "touchCancel",
            };
            let points = if action == TouchAction::Cancel { Vec::new() } else { points };
            give("Input.dispatchTouchEvent", json!({ "type": kind, "touchPoints": points }))
        }
        Input::Wheel { x, y, dx, dy } => give(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": css(x), "y": css(y), "deltaX": css(dx), "deltaY": css(dy) }),
        ),
        Input::Hover { x, y } => {
            give("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": css(x), "y": css(y) }))
        }
        Input::Key(key) => vec![order_of(&key)],
        Input::Text(text) => give("Input.insertText", json!({ "text": text })),
        Input::Compose { text, cursor } => give(
            "Input.imeSetComposition",
            json!({ "text": text, "selectionStart": cursor, "selectionEnd": cursor }),
        ),
        Input::FinishComposing => vec![Order::FinishComposing],
        Input::Delete { before, after } => vec![Order::Agent(format!("bareapk.erase({before},{after})"))],
        Input::Select { start, end } => vec![Order::Agent(format!("bareapk.select({start},{end})"))],
        Input::EditorAction => {
            let enter = Key {
                is_down: true,
                key: "Enter".into(),
                code: "Enter".into(),
                number: 13,
                text: "\r".into(),
                ..Key::default()
            };
            let up = Key { is_down: false, text: String::new(), ..enter.clone() };
            vec![order_of(&enter), order_of(&up)]
        }
    }
}

fn order_of(key: &Key) -> Order {
    let kind = match (key.is_down, key.text.is_empty()) {
        (true, false) => "keyDown",
        (true, true) => "rawKeyDown",
        (false, _) => "keyUp",
    };
    let params = json!({ "type": kind, "key": key.key, "code": key.code, "text": key.text,
        "windowsVirtualKeyCode": key.number, "nativeVirtualKeyCode": key.number, "autoRepeat": key.is_repeat,
        "modifiers": key.modifiers });
    match key.id {
        0 => Order::Give { method: "Input.dispatchKeyEvent", params },
        id => Order::Key { id, params },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(action: TouchAction, x: f32) -> Input {
        let is_there = matches!(action, TouchAction::Down | TouchAction::Move);
        let finger = Finger { id: 0, x, y: 0.0, pressure: 1.0 };
        Input::Touch { action, fingers: if is_there { vec![finger] } else { Vec::new() } }
    }

    /// Everything that goes out now, in short.
    fn sent(inputs: &mut Inputs) -> Vec<String> {
        std::iter::from_fn(|| inputs.next())
            .map(|(order, _)| match order {
                Order::Give { params, .. } => {
                    let word = params["type"].as_str().or(params["text"].as_str()).unwrap_or_default();
                    match params["touchPoints"][0]["x"].as_f64() {
                        Some(x) => format!("{word} {x}"),
                        None => word.to_owned(),
                    }
                }
                Order::Key { id, .. } => format!("key {id}"),
                Order::Agent(script) => script,
                Order::FinishComposing => "finish".into(),
                Order::Work(_) => "work".into(),
            })
            .collect()
    }

    fn add(inputs: &mut Inputs, input: Input) {
        orders(input, 2.0).into_iter().for_each(|order| inputs.add(order));
    }

    #[test]
    fn a_tap_waits_for_the_words_before_it() {
        let mut inputs = Inputs::default();
        add(&mut inputs, Input::Text("a".into()));
        add(&mut inputs, Input::Select { start: 0, end: 1 });
        add(&mut inputs, touch(TouchAction::Down, 8.0));
        add(&mut inputs, touch(TouchAction::Up, 8.0));
        add(&mut inputs, Input::Text("b".into()));
        assert_eq!(sent(&mut inputs), ["a"]);
        assert!(!inputs.done(7) && inputs.done(1));
        assert_eq!(sent(&mut inputs), ["bareapk.select(0,1)"]);
        assert!(inputs.done(2));
        assert_eq!(sent(&mut inputs), ["touchStart 4", "touchEnd"]);
        assert!(inputs.done(3));
        assert_eq!(sent(&mut inputs), ["b"]);
        assert!(!inputs.done(4));
    }

    #[test]
    fn a_page_that_stands_still_gets_only_the_last_move() {
        let mut inputs = Inputs { is_stopped: true, ..Inputs::default() };
        for (action, x) in [(TouchAction::Down, 2.0), (TouchAction::Move, 4.0), (TouchAction::Move, 6.0)] {
            add(&mut inputs, touch(action, x));
        }
        add(&mut inputs, touch(TouchAction::Up, 6.0));
        assert!(sent(&mut inputs).is_empty());
        inputs.is_stopped = false;
        assert_eq!(sent(&mut inputs), ["touchStart 1", "touchMove 3", "touchEnd"]);
    }
}
