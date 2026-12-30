//! A page in the browser: questions to the embedder, and what the injected scripts tell.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::cdp::read;
use super::certificate;
use super::page::{Core, Place};
use super::values;
use crate::page::*;

fn answer_login(place: &Place, id: &Value, login: Option<(String, String)>) {
    let response = match login {
        Some((name, word)) => {
            json!({ "response": "ProvideCredentials", "username": name, "password": word })
        }
        None => json!({ "response": "CancelAuth" }),
    };
    place.send("Fetch.continueWithAuth", json!({ "requestId": id, "authChallengeResponse": response }));
}

impl Core {
    pub(super) fn dialog(&self, place: Place, value: &Value) {
        let text = |name: &str| value[name].as_str().unwrap_or_default().to_owned();
        let kind = match value["type"].as_str() {
            Some("confirm") => DialogKind::Confirm,
            Some("prompt") => DialogKind::Prompt,
            Some("beforeunload") => DialogKind::BeforeUnload,
            _ => DialogKind::Alert,
        };
        let reply = Box::new(move |answer: Option<String>| {
            let params = json!({ "accept": answer.is_some(), "promptText": answer.unwrap_or_default() });
            place.send("Page.handleJavaScriptDialog", params);
        });
        self.client.ask(Question::Dialog {
            kind,
            url: text("url"),
            text: text("message"),
            default: text("defaultPrompt"),
            reply,
        });
    }

    pub(super) fn choose_files(&self, place: Place, value: &Value) {
        let element = value["backendNodeId"].as_i64();
        let is_multiple = value["mode"].as_str() == Some("selectMultiple");
        let client = self.client.clone();
        let params = json!({ "backendNodeId": element });
        let next = place.clone();
        // The event does not say which types the element accepts.
        place.ask("DOM.describeNode", params, move |outcome| {
            let names = outcome.map(|mut o| o["node"]["attributes"].take()).unwrap_or_default();
            let names: Vec<&str> = names.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let find = |name: &str| names.chunks(2).find(|c| c[0] == name).and_then(|c| c.get(1)).copied();
            let accept = find("accept").unwrap_or_default().split(',').map(|t| t.trim().to_owned());
            client.ask(Question::Files {
                accept: accept.filter(|t| !t.is_empty()).collect(),
                is_multiple,
                is_folder: find("webkitdirectory").is_some(),
                reply: Box::new(move |files: Option<Vec<std::path::PathBuf>>| {
                    if let Some(files) = files {
                        let files: Vec<String> =
                            files.iter().map(|f| f.to_string_lossy().into_owned()).collect();
                        next.send(
                            "DOM.setFileInputFiles",
                            json!({ "files": files, "backendNodeId": element }),
                        );
                    }
                }),
            });
        });
    }

    pub(super) fn login(&self, place: Place, value: &Value) {
        let challenge = &value["authChallenge"];
        let id = value["requestId"].clone();
        if challenge["source"].as_str() == Some("Proxy") {
            let url = value["request"]["url"].as_str().unwrap_or_default().to_owned();
            // A proxy that asks twice does not know this name.
            let is_first = self.state.lock().asked_by_proxy.insert(url);
            let login = self.host.proxy().and_then(|p| p.login).filter(|_| is_first);
            return answer_login(&place, &id, login);
        }
        let origin = challenge["origin"].as_str().unwrap_or_default();
        let host = origin.split("://").nth(1).unwrap_or(origin).split(['/', ':']).next().unwrap_or_default();
        let has_tried = {
            let headers = value["request"]["headers"].as_object();
            headers.is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization")))
        };
        self.client.ask(Question::Login {
            host: host.to_owned(),
            realm: challenge["realm"].as_str().unwrap_or_default().to_owned(),
            is_first: !has_tried,
            reply: Box::new(move |answer| answer_login(&place, &id, answer)),
        });
    }

    pub(super) fn certificate(&self, place: Place, value: &Value) {
        let id = value["eventId"].clone();
        let url = value["requestURL"].as_str().unwrap_or_default().to_owned();
        let kind = value["errorType"].as_str().unwrap_or_default();
        let problem = match kind.trim_start_matches("net::") {
            "ERR_CERT_DATE_INVALID" => CertificateProblem::Expired,
            "ERR_CERT_COMMON_NAME_INVALID" => CertificateProblem::WrongName,
            "ERR_CERT_AUTHORITY_INVALID" => CertificateProblem::Untrusted,
            _ => CertificateProblem::Invalid,
        };
        let client = self.client.clone();
        // A connection of our own would go around the proxy.
        let may_ask = self.host.has_direct_way(&url);
        let ask = move || {
            let der = if may_ask { certificate::read(&url) } else { None }.unwrap_or_default();
            let reply = Box::new(move |goes_on: bool| {
                let action = if goes_on { "continue" } else { "cancel" };
                place.send("Security.handleCertificateError", json!({ "eventId": id, "action": action }));
            });
            client.ask(Question::Certificate { url, problem, der, reply });
        };
        // This thread reads what the browser says, so it must not wait for a server.
        if let Err(e) = std::thread::Builder::new().name("web-certificate".into()).spawn(ask) {
            self.emit(Event::Note(format!("cannot read a certificate: {e}")));
        }
    }

    pub(super) fn told(&self, params: &RawValue) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Told {
            name: String,
            payload: String,
            execution_context_id: i64,
        }
        let Some(told) = read::<Told>(params) else { return };
        let Ok(message) = serde_json::from_str::<Value>(&told.payload) else { return };
        let kind = message[0].as_str().unwrap_or_default();
        if told.name == "bareapkTell" {
            return self.agent_told(kind, &message[1]);
        }
        match kind {
            // The script stops next, and then the call is made.
            "call" => {
                let arguments = message[4].as_array().into_iter().flatten().map(values::unpack).collect();
                let call = ObjectCall {
                    object: message[2].as_u64().unwrap_or_default(),
                    method: message[3].as_str().unwrap_or_default().to_owned(),
                    arguments,
                    origin: message[5].as_str().unwrap_or_default().to_owned(),
                };
                self.state.lock().called =
                    Some((message[1].as_str().unwrap_or_default().to_owned(), Some(call)));
            }
            "again" => {
                self.state.lock().called = Some((message[1].as_str().unwrap_or_default().to_owned(), None))
            }
            "message" => {
                let port = message[1].as_u64().unwrap_or_default();
                let bytes = message[3].as_str().and_then(|t| BASE64_STANDARD.decode(t).ok());
                let is_listener = self.state.lock().listeners.values().any(|(id, _)| *id == port);
                let answer = if is_listener { self.answer_port(told.execution_context_id, port) } else { 0 };
                let to = self.state.lock().channels.peers.get(&port).copied().unwrap_or(port);
                let received = Message {
                    text: message[2].as_str().map(str::to_owned),
                    bytes,
                    ports: message[4].as_array().into_iter().flatten().filter_map(Value::as_u64).collect(),
                    origin: message[5].as_str().unwrap_or_default().to_owned(),
                    is_main_frame: message[6].as_bool().unwrap_or_default(),
                    answer,
                };
                self.client.message(to, received);
            }
            "ask" => self.asked(told.execution_context_id, &message),
            _ => {}
        }
    }

    fn asked(&self, context: i64, message: &Value) {
        let (id, origin) = (message[1].as_u64().unwrap_or_default(), message[4].as_str().unwrap_or_default());
        let me = self.me.clone();
        let answer = move |value: Value| {
            if let Some(me) = me.upgrade() {
                me.answer_script(context, id, &value);
            }
        };
        if message[2].as_str() == Some("position") {
            let reply = Box::new(move |at: Option<(f64, f64, f64)>| {
                answer(at.map_or(Value::Null, |(lat, lon, near)| json!([lat, lon, near])));
            });
            return self.client.ask(Question::Position { origin: origin.to_owned(), reply });
        }
        let wants = message[3].as_array().into_iter().flatten().filter_map(Value::as_str);
        let wants = wants.map(|w| if w == "camera" { Capability::Camera } else { Capability::Microphone });
        let reply = Box::new(move |granted: Vec<Capability>| {
            let names =
                granted.iter().map(|c| if *c == Capability::Camera { "camera" } else { "microphone" });
            answer(json!(names.collect::<Vec<_>>()));
        });
        self.client.ask(Question::Permission { origin: origin.to_owned(), wants: wants.collect(), reply });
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
        let (place, called) = {
            let mut state = self.state.lock();
            let Some(place) = state.place.clone() else { return };
            (place, state.called.take())
        };
        let frame =
            read::<Stopped>(params).and_then(|s| Some(s.call_frames.into_iter().next()?.call_frame_id));
        let (Some((id, call)), Some(frame)) = (called, frame) else {
            // The page itself has such a statement.
            return place.send("Debugger.resume", json!({}));
        };
        self.state.lock().calls.entry(id.clone()).or_default().frame = Some(frame);
        let Some(call) = call else { return self.deliver(&id, true) };
        let me = self.me.clone();
        let reply = Box::new(move |result: Result<ScriptValue, String>| {
            let packed = match result {
                Ok(value) => values::pack(&value),
                Err(text) => json!(["e", text]),
            };
            if let Some(me) = me.upgrade() {
                me.state.lock().calls.entry(id.clone()).or_default().answer = Some(packed.to_string());
                me.deliver(&id, false);
            }
        });
        self.client.call(call, reply);
    }

    /// Gives a script that has stopped the answer to its call, if both are there. After an answer that did not arrive, the
    /// script goes on only when the next one has, so that no order for it is left over.
    fn deliver(&self, id: &str, is_again: bool) {
        let (place, frame, answer) = {
            let mut state = self.state.lock();
            let Some(call) = state.calls.get_mut(id).filter(|c| c.answer.is_some() && c.frame.is_some())
            else {
                return;
            };
            let (frame, answer) = (call.frame.take(), call.answer.clone().unwrap_or_default());
            let Some(place) = state.place.clone() else { return };
            (place, frame, answer)
        };
        let expression =
            format!("box.id==={}&&(box.answer={},true)", Value::String(id.to_owned()), Value::String(answer));
        let params = json!({ "callFrameId": frame, "expression": expression, "silent": true });
        let (me, id, next) = (self.me.clone(), id.to_owned(), place.clone());
        place.ask("Debugger.evaluateOnCallFrame", params, move |outcome| {
            let has_arrived = outcome.is_ok_and(|o| o["result"]["value"].as_bool() == Some(true));
            if let Some(me) = me.upgrade().filter(|_| has_arrived) {
                me.state.lock().calls.remove(&id);
            }
            if is_again {
                next.send("Debugger.resume", json!({}));
            }
        });
        if !is_again {
            place.send("Debugger.resume", json!({}));
        }
    }

    fn agent_told(&self, kind: &str, value: &Value) {
        match kind {
            "place" => {
                let part = |i: usize| value[i].as_f64().unwrap_or_default() as f32;
                let (density, old) = {
                    let state = self.state.lock();
                    (state.size.density.max(0.1), state.scroll)
                };
                let scale = part(2) * density;
                let pixels = |css: f32| (css * scale).round() as i32;
                let now = (pixels(part(0)), pixels(part(1)));
                self.state.lock().scroll = now;
                self.emit(Event::ZoomRange(part(5) * density, part(6) * density));
                self.emit(Event::Scale(scale));
                self.emit(Event::ContentSize { width: pixels(part(3)), height: pixels(part(4)) });
                if now != old {
                    self.emit(Event::Scrolled { x: now.0, y: now.1 });
                }
            }
            "title" => {
                let title = value.as_str().unwrap_or_default().to_owned();
                {
                    let mut state = self.state.lock();
                    if state.is_error {
                        return;
                    }
                    let current = state.current;
                    if let Some((_, entry)) = state.entries.get_mut(current) {
                        entry.title.clone_from(&title);
                    }
                }
                self.emit(Event::Title(title));
            }
            "icons" => {
                for icon in value.as_array().into_iter().flatten() {
                    let url = icon[1].as_str().unwrap_or_default().to_owned();
                    match icon[0].as_str() {
                        Some("touch") => self.emit(Event::TouchIcon { url, is_precomposed: false }),
                        Some("touch-precomposed") => {
                            self.emit(Event::TouchIcon { url, is_precomposed: true })
                        }
                        _ => {}
                    }
                }
            }
            "field" => {
                let pair = |v: &Value| Some((v[0].as_u64()? as usize, v[1].as_u64()? as usize));
                let text = |name: &str| value[name].as_str().unwrap_or_default().to_owned();
                self.emit(Event::Editing((!value.is_null()).then(|| Editing {
                    text: text("text"),
                    selection: pair(&value["range"]).unwrap_or_default(),
                    composition: pair(&value["composing"]),
                    kind: text("kind"),
                    is_multiline: value["lines"].as_bool().unwrap_or_default(),
                    is_password: value["password"].as_bool().unwrap_or_default(),
                    action: text("action"),
                })));
            }
            "scale" => {
                let (settings, density) = {
                    let state = self.state.lock();
                    (state.settings.clone(), state.size.density.max(0.1))
                };
                let scale = match settings.initial_scale {
                    0 if settings.wide_viewport && !settings.overview && value.as_bool() == Some(true) => 1.0,
                    0 => return,
                    percent => percent as f32 / 100.0 / density,
                };
                self.when_there(move |_, place| {
                    place.send("Emulation.setPageScaleFactor", json!({ "pageScaleFactor": scale }));
                });
            }
            "selected" => {
                let density = self.state.lock().size.density.max(0.1);
                let edge = |i: usize| {
                    (value["bounds"][i].as_f64().unwrap_or_default() as f32 * density).round() as i32
                };
                self.emit(Event::Selected((!value.is_null()).then(|| Selected {
                    text: value["text"].as_str().unwrap_or_default().to_owned(),
                    bounds: [edge(0), edge(1), edge(2), edge(3)],
                })));
            }
            "fullscreen" => self.emit(Event::Fullscreen(value.as_bool().unwrap_or_default())),
            _ => {}
        }
    }
}
