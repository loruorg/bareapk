//! A page in the browser: questions to the embedder, and what the injected scripts tell.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::cdp::read;
use super::certificate;
use super::events::Held;
use super::page::{Core, Place};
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
        self.state.lock().has_dialog = true;
        let reply = Box::new(move |answer: Option<String>| {
            let params = json!({ "accept": answer.is_some(), "promptText": answer.unwrap_or_default() });
            place.send("Page.handleJavaScriptDialog", params);
        });
        self.client.ask(Question::Dialog {
            kind,
            url: self.known(&text("url")),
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
                        let files: Vec<_> = files.into_iter().map(|file| next.link.readable(file)).collect();
                        let files: Vec<_> = files.iter().map(|f| f.to_string_lossy()).collect();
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
            // That is always the relay. The proxy of the device hears its name and its password from there.
            return answer_login(&place, &id, Some(self.host.relay.login()));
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
        let host = self.host.clone();
        let ask = move || {
            let der = certificate::read(&host, &url).unwrap_or_default();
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
            "leave" => self.agent_told(kind, &json!([message[1], message[2], message[3]])),
            "call" | "read" | "again" | "gave up" => {
                self.call_told(kind, told.execution_context_id, &message);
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
                if let Some(message) = self.held_back(Held::Message(to, received)) {
                    self.tell(message);
                }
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
            let me = self.me.clone();
            let reply = Box::new(move |located: Located| {
                let at = match located {
                    Located::Refused => return answer(false.into()),
                    Located::Unknown => None,
                    Located::At(at) => Some(at),
                };
                // The browser tells the place itself, so it must know it before the page goes on.
                if let Some(me) = me.upgrade() {
                    me.open_location(at);
                }
                answer(true.into());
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
            "leave" => {
                let is = |i: usize| value[i].as_bool().unwrap_or_default();
                self.wants_to_leave(value[0].as_str().unwrap_or_default().to_owned(), is(1), is(2), true);
            }
            "title" => {
                let title = value.as_str().unwrap_or_default().to_owned();
                {
                    let mut state = self.state.lock();
                    if state.is_error {
                        return;
                    }
                    let current = state.current;
                    // While the history is on its way, the entry here can be that of the document before.
                    if state.held.is_some() {
                        state.title = Some(title.clone());
                    } else if let Some((_, entry)) = state.entries.get_mut(current) {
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
                // At once: an app that scrolls as soon as the page is there must find this scale.
                let place = self.state.lock().place.clone();
                if let Some(place) = place {
                    place.send("Emulation.setPageScaleFactor", json!({ "pageScaleFactor": scale }));
                }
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
