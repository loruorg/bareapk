//! A page in the browser: what a person does with it, and the scripts of the embedder.
//!
//! While a script of the page waits for an object of the embedder, the browser throws input away, and it runs other scripts in
//! the middle of the one that waits. So both wait here until the page can take them, in the order in which they came.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::calls::Calls;
use super::page::{Core, Place, State};
use super::values;
use crate::page::{Event, Finger, Input, Key, Reply, TouchAction};

/// How long a page may take over one thing before the next one goes to it all the same.
const LIMIT: Duration = Duration::from_secs(1);

/// How long a script of the embedder may work before another document comes. On a phone it always ends first. Here one that hangs
/// would hold up all pages of the app.
const SLOWEST: Duration = Duration::from_secs(5);

/// How long the scripts of a page wait for objects in the way that keeps the input, after something that a person did. A tap
/// can become a click some time after the finger has left the page.
const HURRY: Duration = Duration::from_secs(2);

/// `KeyboardEvent.keyCode` while an input method writes. No key has it.
const WRITING: u32 = 229;

type Answer = Box<dyn FnOnce(Value) + Send>;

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
    Agent(String, Answer),
    FinishComposing,
    /// Tells the scripts that a person uses the page.
    Hurry,
    Script(Script),
}

/// A script of the embedder.
struct Script {
    /// Its place among the others.
    turn: u64,
    text: String,
    reply: Option<Reply<String>>,
}

impl Order {
    /// Whether scripts of the page can run because of it, before the browser says that it is done.
    fn runs_scripts(&self) -> bool {
        match self {
            Self::Give { method: "Input.dispatchTouchEvent", params } => params["type"] == "touchEnd",
            Self::Give { method, .. } => *method != "Input.dispatchMouseEvent",
            Self::Script(_) => false,
            Self::Key { .. } | Self::Agent(..) | Self::FinishComposing | Self::Hurry => true,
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
    /// When the scripts of the page heard that a person uses it.
    hurried: Option<Instant>,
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

    /// Puts a script back that came in the middle of another one. Those that were sent before it are in front of it.
    fn put_back(&mut self, script: Script) {
        let is_before = |order: &Order| matches!(order, Order::Script(other) if other.turn < script.turn);
        let at = self.waiting.iter().position(|order| !is_before(order)).unwrap_or(self.waiting.len());
        self.waiting.insert(at, Order::Script(script));
    }

    /// Another document has not heard that a person uses it.
    pub fn forget_hurry(&mut self) {
        self.hurried = None;
    }

    /// The next order for the page, if it can take one, and its number if the others have to wait for it. A page that has
    /// objects of the embedder can call them at any time.
    fn next(&mut self, calls: &Calls, can_call: bool, now: Instant) -> Option<(Order, Option<u64>)> {
        if !calls.is_free() || self.under_way.is_some() {
            return None;
        }
        let is_input = !matches!(self.waiting.front()?, Order::Script(_));
        let has_heard = self.hurried.is_some_and(|at| now < at + HURRY / 2);
        let order = if is_input && !has_heard && can_call {
            self.hurried = Some(now);
            Order::Hurry
        } else {
            self.waiting.pop_front()?
        };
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
    /// Sends what waits, if the page can take it now.
    pub(super) fn go_on(&self) {
        let can_go_on = {
            let state = self.state.lock();
            state.calls.is_free() && !state.inputs.waiting.is_empty()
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
            let next = {
                let mut state = self.state.lock();
                let State { inputs, calls, objects, .. } = &mut *state;
                inputs.next(calls, !objects.is_empty(), Instant::now())
            };
            let Some((order, number)) = next else { return };
            self.wake(place);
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
                    // The next key waits for this answer, which is only about the last one.
                    me.ask_agent("bareapk.usesKey()".into(), move |is_used| {
                        let Some(me) = weak.upgrade().filter(|me| !me.is_closed()) else { return };
                        // Without an answer the page is gone, perhaps because of the key.
                        me.client.event(Event::KeyDone { id, is_used: is_used.as_bool().unwrap_or(true) });
                        me.done(number);
                    });
                });
            }
            Order::Agent(script, answer) => self.ask_agent(script, move |value| {
                answer(value);
                if let Some(me) = me.upgrade() {
                    me.done(number);
                }
            }),
            Order::Hurry => self.hurry(place, number),
            Order::Script(script) => self.evaluate_now(place, script),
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

    fn hurry(&self, place: &Place, number: Option<u64>) {
        let (key, callers) = {
            let state = self.state.lock();
            let mut callers = state.calls.callers.clone();
            callers.extend(state.main);
            (state.key.clone(), callers)
        };
        if callers.is_empty() {
            return self.done(number);
        }
        let left = Arc::new(AtomicUsize::new(callers.len()));
        for context in callers {
            let (me, left) = (self.me.clone(), left.clone());
            let script = format!("globalThis.{key}?.hurry({})", HURRY.as_millis());
            let params = json!({ "expression": script, "contextId": context, "silent": true });
            place.ask("Runtime.evaluate", params, move |_| {
                let is_last = left.fetch_sub(1, Ordering::AcqRel) == 1;
                if let Some(me) = me.upgrade().filter(|_| is_last) {
                    me.done(number);
                }
            });
        }
    }

    /// Asks `agent.js` in its turn, for something that needs a page whose scripts do not stand still.
    pub(super) fn ask_in_turn(&self, script: String, answer: impl FnOnce(Value) + Send + 'static) {
        self.when_there(move |me, place| {
            me.state.lock().inputs.add(Order::Agent(script, Box::new(answer)));
            me.give_waiting(place);
        });
    }

    /// Runs a script of the embedder in its turn. `reply` gets its result as JSON.
    pub(super) fn run_script(&self, place: &Place, text: String, reply: Option<Reply<String>>) {
        {
            let inputs = &mut self.state.lock().inputs;
            inputs.count += 1;
            let turn = inputs.count;
            inputs.add(Order::Script(Script { turn, text, reply }));
        }
        self.give_waiting(place);
    }

    fn evaluate_now(&self, place: &Place, script: Script) {
        let (key, has_objects) = {
            let state = self.state.lock();
            (state.key.clone(), !state.objects.is_empty())
        };
        // A call can begin while the script is on its way. The rule for the whole script must stay its first statement.
        let has_rule =
            ["'use strict'", "\"use strict\""].iter().any(|r| script.text.trim_start().starts_with(r));
        let guard = if has_objects && !has_rule {
            format!("if(globalThis.{key}?.isAsking)throw'{key}';")
        } else {
            String::new()
        };
        let text = format!("{guard}{}", script.text);
        let params = json!({ "expression": text, "returnByValue": true });
        let me = self.me.clone();
        self.state.lock().unfinished += 1;
        place.ask("Runtime.evaluate", params, move |outcome| {
            if let Some(me) = me.upgrade() {
                let mut state = me.state.lock();
                state.unfinished = state.unfinished.saturating_sub(1);
                if state.unfinished == 0 {
                    // Without a sender, nobody waits any more.
                    state.when_finished = None;
                }
            }
            let is_early =
                outcome.as_ref().is_ok_and(|o| o["exceptionDetails"]["exception"]["value"] == *key);
            if is_early && let Some(me) = me.upgrade() {
                me.state.lock().inputs.put_back(script);
                return me.go_on();
            }
            let Some(reply) = script.reply else { return };
            let value = outcome.ok().filter(|o| o["exceptionDetails"].is_null());
            reply(value.map_or("null".into(), |o| values::as_result(&o["result"]["value"])));
        });
    }

    /// Lets the page finish the scripts that came before another document. The browser can bring that one in the middle of them,
    /// and their messages would never come. This waits, on the thread that may.
    pub(super) fn finish_scripts(&self) {
        let finished = {
            let mut state = self.state.lock();
            if state.unfinished == 0 {
                return;
            }
            let (tell, finished) = channel::<()>();
            state.when_finished = Some(tell);
            finished
        };
        // A question to the page would not do: it answers in the middle of a script that waits for the embedder.
        let start = Instant::now();
        // When the script has worked last. The embedder may never answer one that waits for it, for example in a dialog.
        let mut worked = start;
        while finished.recv_timeout(LIMIT / 10) == Err(RecvTimeoutError::Timeout) {
            let is_waiting = {
                let state = self.state.lock();
                state.has_dialog || state.calls.has_question()
            };
            if !is_waiting {
                worked = Instant::now();
            }
            if start.elapsed() >= SLOWEST || worked.elapsed() >= LIMIT {
                return;
            }
        }
    }

    pub(super) fn send_input(&self, place: &Place, input: Input) {
        // Places are in units of the browser, also in a page with another density.
        let density = self.host.density().max(0.1);
        for order in orders(input, density) {
            self.state.lock().inputs.add(order);
        }
        self.give_waiting(place);
    }
}

fn orders(input: Input, density: f32) -> Vec<Order> {
    let css = |pixels: f32| pixels / density;
    let give = |method, params| vec![Order::Give { method, params }];
    let agent = |script| Order::Agent(script, Box::new(|_| {}));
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
        Input::Text(text) | Input::Compose { text, .. } if text == "\n" => press_enter(),
        Input::Text(text) => written(give("Input.insertText", json!({ "text": text }))),
        Input::Compose { text, cursor } => written(give(
            "Input.imeSetComposition",
            json!({ "text": text, "selectionStart": cursor, "selectionEnd": cursor }),
        )),
        Input::FinishComposing => vec![Order::FinishComposing],
        Input::Delete { before, after } => written(vec![agent(format!("bareapk.erase({before},{after})"))]),
        Input::Select { start, end } => vec![agent(format!("bareapk.select({start},{end})"))],
        Input::EditorAction => press_enter(),
    }
}

fn press_enter() -> Vec<Order> {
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

/// A change by an input method, between the two events of a key that a WebView sends with it. Pages see from them that somebody
/// types, also in an editor with an `EditContext`, where no `input` event comes.
fn written(change: Vec<Order>) -> Vec<Order> {
    let key =
        |is_down| order_of(&Key { is_down, key: "Unidentified".into(), number: WRITING, ..Key::default() });
    [vec![key(true)], change, vec![key(false)]].into_iter().flatten().collect()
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
    fn sent(inputs: &mut Inputs, calls: &Calls) -> Vec<String> {
        std::iter::from_fn(|| inputs.next(calls, !calls.callers.is_empty(), Instant::now()))
            .map(|(order, _)| match order {
                Order::Give { params, .. } => {
                    let word = params["type"].as_str().or(params["text"].as_str()).unwrap_or_default();
                    match params["touchPoints"][0]["x"].as_f64() {
                        Some(x) => format!("{word} {x}"),
                        None => word.to_owned(),
                    }
                }
                Order::Key { id, .. } => format!("key {id}"),
                Order::Agent(script, _) => script,
                Order::FinishComposing => "finish".into(),
                Order::Hurry => "hurry".into(),
                Order::Script(script) => script.text,
            })
            .collect()
    }

    fn add(inputs: &mut Inputs, input: Input) {
        orders(input, 2.0).into_iter().for_each(|order| inputs.add(order));
    }

    fn script(turn: u64, text: &str) -> Script {
        Script { turn, text: text.into(), reply: None }
    }

    #[test]
    fn a_tap_waits_for_the_words_before_it() {
        let (mut inputs, calls) = (Inputs::default(), Calls::default());
        add(&mut inputs, Input::Text("a".into()));
        add(&mut inputs, touch(TouchAction::Down, 8.0));
        add(&mut inputs, touch(TouchAction::Up, 8.0));
        add(&mut inputs, Input::Text("b".into()));
        assert_eq!(sent(&mut inputs, &calls), ["rawKeyDown"]);
        assert!(!inputs.done(7) && inputs.done(1));
        assert_eq!(sent(&mut inputs, &calls), ["a"]);
        assert!(inputs.done(2));
        assert_eq!(sent(&mut inputs, &calls), ["keyUp"]);
        assert!(inputs.done(3));
        assert_eq!(sent(&mut inputs, &calls), ["touchStart 4", "touchEnd"]);
        assert!(inputs.done(4));
        assert_eq!(sent(&mut inputs, &calls), ["rawKeyDown"]);
        assert!(inputs.done(5));
    }

    #[test]
    fn a_page_that_stands_still_gets_only_the_last_move() {
        let (mut inputs, mut calls) = (Inputs::default(), Calls::default());
        calls.is_paused = true;
        for (action, x) in [(TouchAction::Down, 2.0), (TouchAction::Move, 4.0), (TouchAction::Move, 6.0)] {
            add(&mut inputs, touch(action, x));
        }
        add(&mut inputs, touch(TouchAction::Up, 6.0));
        assert!(sent(&mut inputs, &calls).is_empty());
        calls.is_paused = false;
        assert_eq!(sent(&mut inputs, &calls), ["touchStart 1", "touchMove 3", "touchEnd"]);
    }

    #[test]
    fn a_page_that_calls_hears_of_a_person_first() {
        let (mut inputs, mut calls) = (Inputs::default(), Calls::default());
        calls.callers.insert(5);
        inputs.add(Order::Script(script(1, "one")));
        assert_eq!(sent(&mut inputs, &calls), ["one"]);
        add(&mut inputs, touch(TouchAction::Down, 2.0));
        assert_eq!(sent(&mut inputs, &calls), ["hurry"]);
        assert!(inputs.done(1));
        assert_eq!(sent(&mut inputs, &calls), ["touchStart 1"]);
    }

    #[test]
    fn scripts_keep_their_order() {
        let mut inputs = Inputs::default();
        inputs.add(Order::Script(script(4, "four")));
        inputs.put_back(script(1, "one"));
        inputs.put_back(script(3, "three"));
        inputs.put_back(script(2, "two"));
        assert_eq!(sent(&mut inputs, &Calls::default()), ["one", "two", "three", "four"]);
    }
}
