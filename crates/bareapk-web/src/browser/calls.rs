//! A page in the browser: calls of its scripts to objects of the embedder.
//!
//! A script waits for the answer in one of two ways. Usually it stops at a `debugger` statement, which is fast and works in
//! every frame. But in that time the browser throws away what a person does. So while somebody uses the page, the script
//! waits for a request instead, which is answered here.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::cdp::read;
use super::events::Held;
use super::page::Core;
use super::requests::fulfill;
use super::values;
use crate::page::{ObjectCall, Response, ScriptValue};

/// The requests that wait for an answer go here. No server has such a name.
pub(super) const ADDRESS: &str = "https://calls.bareapk.invalid/";

/// Where a script waits, as soon as that is known.
enum Way {
    /// The frame of its function.
    Statement(Option<String>),
    /// The number of its request.
    Request(Option<String>),
}

struct Waiting {
    context: i64,
    way: Way,
    answer: Option<String>,
}

#[derive(Default)]
pub(super) struct Calls {
    /// A call whose script has not stopped yet, with its number. Without a call, the script asks for its answer again.
    next: Option<(String, Option<ObjectCall>)>,
    open: HashMap<String, Waiting>,
    pub is_paused: bool,
    /// Contexts whose scripts have called.
    pub callers: HashSet<i64>,
}

impl Calls {
    /// Whether the page takes input, and runs scripts one after the other.
    pub fn is_free(&self) -> bool {
        !self.is_paused && self.open.values().all(|w| matches!(w.way, Way::Request(_)))
    }

    /// Whether a script waits for the embedder itself, and not only for the browser to bring it the answer.
    pub fn has_question(&self) -> bool {
        self.open.values().any(|waiting| waiting.answer.is_none())
    }

    /// The scripts of a context are gone.
    pub fn forget(&mut self, context: i64) {
        self.open.retain(|_, waiting| waiting.context != context);
        self.callers.remove(&context);
    }
}

impl Core {
    pub(super) fn call_told(&self, kind: &str, context: i64, message: &Value) {
        let id = message[1].as_str().unwrap_or_default().to_owned();
        if kind == "call" || kind == "read" {
            let arguments = message[4].as_array().into_iter().flatten().map(values::unpack).collect();
            let call = ObjectCall {
                object: message[2].as_u64().unwrap_or_default(),
                method: message[3].as_str().unwrap_or_default().to_owned(),
                arguments,
                origin: message[5].as_str().unwrap_or_default().to_owned(),
            };
            return self.begin(id, call, context, kind == "read");
        }
        {
            let calls = &mut self.state.lock().calls;
            if kind == "gave up" {
                calls.open.remove(&id);
            } else {
                // Not every page may make requests.
                if let Some(waiting) = calls.open.get_mut(&id)
                    && matches!(waiting.way, Way::Request(_))
                {
                    waiting.way = Way::Statement(None);
                }
                calls.next = Some((id, None));
            }
        }
        self.go_on();
    }

    fn begin(&self, id: String, call: ObjectCall, context: i64, is_request: bool) {
        let call = {
            let mut state = self.state.lock();
            // The document in the main frame hears of it before its first call.
            if state.calls.callers.insert(context) && state.main != Some(context) {
                state.inputs.forget_hurry();
            }
            let way = if is_request { Way::Request(None) } else { Way::Statement(None) };
            let new = Waiting { context, way, answer: None };
            state.calls.open.entry(id.clone()).or_insert(new).context = context;
            if is_request {
                call
            } else {
                // The script stops next, and then the call is made.
                state.calls.next = Some((id, Some(call)));
                return;
            }
        };
        self.make(id, call);
    }

    fn make(&self, id: String, call: ObjectCall) {
        if let Some(call) = self.held_back(Held::Call(id, call)) {
            self.tell(call);
        }
    }

    pub(super) fn make_now(&self, id: String, call: ObjectCall) {
        let me = self.me.clone();
        let reply = Box::new(move |result: Result<ScriptValue, String>| {
            let packed = match result {
                Ok(value) => values::pack(&value),
                Err(text) => json!(["e", text]),
            };
            let Some(me) = me.upgrade() else { return };
            {
                let mut state = me.state.lock();
                // The document can be gone by now.
                let Some(waiting) = state.calls.open.get_mut(&id) else { return };
                waiting.answer = Some(packed.to_string());
            }
            me.deliver(&id, false);
        });
        self.client.call(call, reply);
    }

    /// A script waits for a request with the number of its call.
    pub(super) fn call_waits(&self, id: &str, request: String) {
        {
            let mut state = self.state.lock();
            let new = || Waiting { context: 0, way: Way::Request(None), answer: None };
            let waiting = state.calls.open.entry(id.to_owned()).or_insert_with(new);
            if let Way::Request(own) = &mut waiting.way {
                *own = Some(request);
            }
        }
        self.deliver(id, false);
    }

    pub(super) fn stopped(&self, params: &RawValue) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Stopped {
            call_frames: Vec<Frame>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Frame {
            call_frame_id: String,
        }
        let frame =
            read::<Stopped>(params).and_then(|s| Some(s.call_frames.into_iter().next()?.call_frame_id));
        let (place, called) = {
            let mut state = self.state.lock();
            state.calls.is_paused = true;
            let Some(place) = state.place.clone() else { return };
            let called = state.calls.next.take().filter(|(id, _)| {
                let waiting = state.calls.open.get_mut(id).filter(|_| frame.is_some());
                waiting.map(|waiting| waiting.way = Way::Statement(frame)).is_some()
            });
            (place, called)
        };
        let Some((id, call)) = called else {
            // The page itself has such a statement.
            return place.send("Debugger.resume", json!({}));
        };
        match call {
            Some(call) => self.make(id, call),
            None => self.deliver(&id, true),
        }
    }

    pub(super) fn goes_on(&self) {
        self.state.lock().calls.is_paused = false;
        self.go_on();
    }

    /// Gives a script that waits the answer to its call, if both are there. After an answer that did not arrive, the script
    /// goes on only when the next one has, so that no order for it is left over.
    fn deliver(&self, id: &str, is_again: bool) {
        let (place, way, answer) = {
            let mut state = self.state.lock();
            let Some(place) = state.place.clone() else { return };
            let Some(waiting) = state.calls.open.get_mut(id) else { return };
            let Some(answer) = waiting.answer.clone() else { return };
            let way = match &mut waiting.way {
                Way::Statement(frame) => Way::Statement(frame.take()),
                Way::Request(request) => Way::Request(request.take()),
            };
            if matches!(way, Way::Request(Some(_))) {
                state.calls.open.remove(id);
            }
            (place, way, answer)
        };
        let frame = match way {
            Way::Statement(Some(frame)) => frame,
            Way::Request(Some(request)) => {
                let response = Response {
                    status: 200,
                    reason: "OK".into(),
                    mime: Some("text/plain".into()),
                    encoding: Some("utf-8".into()),
                    headers: vec![("Access-Control-Allow-Origin".into(), "*".into())],
                    body: answer.into_bytes(),
                };
                return fulfill(&place, &request, &response);
            }
            // The script does not wait yet.
            Way::Statement(None) | Way::Request(None) => return,
        };
        let expression =
            format!("box.id==={}&&(box.answer={},true)", Value::String(id.to_owned()), Value::String(answer));
        let params = json!({ "callFrameId": frame, "expression": expression, "silent": true });
        let (me, id, next) = (self.me.clone(), id.to_owned(), place.clone());
        place.ask("Debugger.evaluateOnCallFrame", params, move |outcome| {
            let has_arrived = outcome.is_ok_and(|o| o["result"]["value"].as_bool() == Some(true));
            if let Some(me) = me.upgrade().filter(|_| has_arrived) {
                me.state.lock().calls.open.remove(&id);
                me.go_on();
            }
            if is_again {
                next.send("Debugger.resume", json!({}));
            }
        });
        if !is_again {
            place.send("Debugger.resume", json!({}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_on_its_way_is_no_question() {
        let mut calls = Calls::default();
        assert!(calls.is_free() && !calls.has_question());
        calls.open.insert("one".into(), Waiting { context: 1, way: Way::Statement(None), answer: None });
        assert!(!calls.is_free() && calls.has_question());
        // The embedder has answered, and the script does not have it yet.
        calls.open.get_mut("one").unwrap().answer = Some("1".into());
        assert!(!calls.is_free() && !calls.has_question());
        calls.forget(1);
        assert!(calls.is_free());
    }
}
