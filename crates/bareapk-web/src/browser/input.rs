//! A page in the browser: what a person does with it.

use serde_json::json;

use super::page::{Core, Place};
use crate::page::{Event, Finger, Input, Key, TouchAction};

impl Core {
    /// Sends something that a person has done. What the browser refuses is lost for the page, so the log names it.
    fn give(&self, place: &Place, method: &'static str, params: serde_json::Value) {
        let me = self.me.clone();
        place.ask(method, params, move |outcome| {
            if let (Err(why), Some(me)) = (outcome, me.upgrade().filter(|me| !me.is_closed())) {
                me.client.event(Event::Note(format!("the browser refuses {method}: {why}")));
            }
        });
    }

    pub(super) fn send_input(&self, place: &Place, input: Input) {
        let density = self.state.lock().size.density.max(0.1);
        let css = |pixels: f32| pixels / density;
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
                self.give(place, "Input.dispatchTouchEvent", json!({ "type": kind, "touchPoints": points }));
            }
            Input::Wheel { x, y, dx, dy } => {
                self.give(
                    place,
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseWheel", "x": css(x), "y": css(y), "deltaX": css(dx), "deltaY": css(dy) }),
                );
            }
            Input::Hover { x, y } => {
                let params = json!({ "type": "mouseMoved", "x": css(x), "y": css(y) });
                place.send("Input.dispatchMouseEvent", params);
            }
            Input::Key(key) => send_key(place, &key),
            Input::Text(text) => self.give(place, "Input.insertText", json!({ "text": text })),
            Input::Compose { text, cursor } => {
                let params = json!({ "text": text, "selectionStart": cursor, "selectionEnd": cursor });
                place.send("Input.imeSetComposition", params);
            }
            Input::FinishComposing => {
                // The browser has no order for this. The same text is written in place of what is composed.
                let me = self.me.clone();
                self.ask_agent("bareapk.composed()".into(), move |text| {
                    let place = me.upgrade().and_then(|me| me.state.lock().place.clone());
                    if let (Some(place), Some(text)) = (place, text.as_str()) {
                        place.send("Input.insertText", json!({ "text": text }));
                    }
                });
            }
            Input::Delete { before, after } => {
                self.ask_agent(format!("bareapk.erase({before},{after})"), |_| {});
            }
            Input::Select { start, end } => {
                self.ask_agent(format!("bareapk.select({start},{end})"), |_| {});
            }
            Input::EditorAction => {
                let enter = Key {
                    is_down: true,
                    key: "Enter".into(),
                    code: "Enter".into(),
                    number: 13,
                    text: "\r".into(),
                    ..Key::default()
                };
                send_key(place, &enter);
                send_key(place, &Key { is_down: false, text: String::new(), ..enter });
            }
        }
    }
}

fn send_key(place: &Place, key: &Key) {
    let kind = match (key.is_down, key.text.is_empty()) {
        (true, false) => "keyDown",
        (true, true) => "rawKeyDown",
        (false, _) => "keyUp",
    };
    let params = json!({ "type": kind, "key": key.key, "code": key.code, "text": key.text,
        "windowsVirtualKeyCode": key.number, "nativeVirtualKeyCode": key.number, "autoRepeat": key.is_repeat,
        "modifiers": key.modifiers });
    place.send("Input.dispatchKeyEvent", params);
}
