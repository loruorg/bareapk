//! Tools such as Appium look into the pages of an app as on a phone: a list of pages over HTTP, and the DevTools protocol over a
//! WebSocket. A tool gets a session of its own for each page, so that it does not disturb the one of the embedder. It reaches
//! only the pages of this app, and nothing that belongs to the whole browser.

mod socket;

use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read, Result, Write};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Sender, channel, sync_channel};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::cdp::{self, Outcome};
use super::{Host, Link, memory};
use socket::{Head, Message};

const NOT_FOUND: i32 = -32601;
const NO_SESSION: i32 = -32001;
const FAILED: i32 = -32000;
/// The end of the name of a tab. The rest is the name of its page.
const TAB: &str = ".tab";

/// What goes to a tool.
enum Out {
    Text(String),
    Pong(Vec<u8>),
    End,
}

/// The place of a tool in the sessions of the browser.
pub(super) struct Guest {
    out: Sender<Out>,
    /// The tool talks to the browser, so it must hear which session an event is from.
    names_session: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Event<'a> {
    method: &'a str,
    params: &'a RawValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
}

impl Guest {
    /// Passes an event on. It runs on the thread that reads, so it only puts it into the queue.
    pub fn event(&self, session: &str, method: &str, params: &RawValue) {
        let event = Event { method, params, session_id: self.names_session.then_some(session) };
        if let Ok(text) = serde_json::to_string(&event) {
            // The tool can be away already.
            let _ = self.out.send(Out::Text(text));
        }
    }

    /// The page is gone.
    pub fn gone(&self, session: &str) {
        let end = if self.names_session {
            Out::Text(
                json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": session } })
                    .to_string(),
            )
        } else {
            Out::End
        };
        let _ = self.out.send(end);
    }
}

/// One WebSocket.
struct Tool {
    link: Arc<Link>,
    out: Sender<Out>,
    /// It has asked for a page and not for the browser.
    is_for_page: bool,
    /// Its only session then.
    page: Option<String>,
    sessions: Mutex<HashSet<String>>,
    /// Sessions for a tab, with the name of its page. A driver looks for tabs first and gets the page of each from it. Here a
    /// tab has only one page, so the browser does not hear of them.
    tabs: Mutex<HashMap<String, String>>,
}

impl Host {
    /// Whether tools may look into pages. Each page that is loaded after that is in the browser, because the small engine has
    /// nothing to show to a tool.
    pub fn set_debugging(&self, on: bool) {
        self.is_open_to_tools.store(on, Ordering::Relaxed);
    }

    pub fn is_open_to_tools(&self) -> bool {
        self.is_open_to_tools.load(Ordering::Relaxed)
    }

    /// Serves one connection of a tool, until one of both ends it.
    pub fn serve_devtools(&self, reader: impl Read, mut writer: impl Write + Send) -> Result<()> {
        let mut reader = BufReader::new(reader);
        while let Some(head) = Head::read(&mut reader)? {
            // A page in the browser of a person can reach a port of the computer, and then it has to name its origin. No tool
            // does that.
            if head.get("origin").is_some() {
                return writer.write_all(&socket::answer(403, "text/plain", "no page may look into an app"));
            }
            let link = match self.link_for_tool() {
                Ok(link) => link,
                Err(why) => return writer.write_all(&socket::answer(503, "text/plain", &why)),
            };
            let place = head.get("host").unwrap_or("localhost");
            if let Some(key) = head.get("sec-websocket-key") {
                let target = head.path.strip_prefix("/devtools/page/");
                let is_known = head.path.starts_with("/devtools/browser")
                    || target.is_some_and(|target| link.page_of_frame(target).is_some());
                if !is_known {
                    return writer.write_all(&socket::answer(404, "text/plain", "there is no such page"));
                }
                writer.write_all(&socket::welcome(key))?;
                return talk(&link, target, &mut reader, writer);
            }
            let found = match head.path.trim_end_matches('/') {
                "/json/version" => Some(self.version_for_tool(&link, place)),
                "/json" | "/json/list" => Some(list(&link, place)),
                _ => None,
            };
            let text = match found {
                Some(value) => socket::answer(200, "application/json; charset=UTF-8", &value.to_string()),
                None => socket::answer(404, "text/plain", &format!("nothing is at {}", head.path)),
            };
            writer.write_all(&text)?;
            writer.flush()?;
            if head.get("connection").is_some_and(|value| value.eq_ignore_ascii_case("close")) {
                break;
            }
        }
        Ok(())
    }

    /// The browser, which starts if necessary.
    fn link_for_tool(&self) -> std::result::Result<Arc<Link>, String> {
        let (tell, told) = sync_channel(1);
        self.run(move |host| {
            // Nobody waits any more after the end of the app.
            let _ = tell.send(host.start());
        });
        told.recv().unwrap_or_else(|_| Err("the app has ended".into()))
    }

    fn version_for_tool(&self, link: &Link, place: &str) -> Value {
        let version = link.connection.call(None, "Browser.getVersion", json!({})).unwrap_or_default();
        let mut out = json!({
            "Browser": format!("Chrome/{}", link.version.get().map_or("", String::as_str)),
            "Protocol-Version": version["protocolVersion"],
            "User-Agent": version["userAgent"],
            "V8-Version": version["jsVersion"],
            "WebKit-Version": format!("537.36 ({})", version["revision"].as_str().unwrap_or_default()),
            "webSocketDebuggerUrl": format!("ws://{place}/devtools/browser"),
        });
        // A tool takes a browser with this name for one of Android.
        if let Some(app) = self.app() {
            out["Android-Package"] = app.into();
        }
        out
    }
}

/// The pages of the app as the browser describes them.
fn targets(link: &Link) -> Vec<Value> {
    let mut all = link.connection.call(None, "Target.getTargets", json!({})).unwrap_or_default();
    let infos = all["targetInfos"].as_array_mut().map(std::mem::take).unwrap_or_default();
    let is_page = |info: &Value| {
        info["type"] == "page"
            && info["targetId"].as_str().is_some_and(|target| link.page_of_frame(target).is_some())
    };
    infos.into_iter().filter(is_page).collect()
}

/// The pages and their tabs, without those that a tool does not want. The first rule that fits decides.
fn wanted(link: &Link, rules: &Value) -> Vec<Value> {
    // What a browser does when nobody gives rules.
    let usual = json!([{ "type": "browser", "exclude": true }, { "type": "tab", "exclude": true }, {}]);
    let rules = rules.as_array().or(usual.as_array()).map_or(&[][..], Vec::as_slice);
    let is_wanted = |info: &Value| {
        let rule = rules.iter().find(|rule| rule["type"].is_null() || rule["type"] == info["type"]);
        rule.is_some_and(|rule| rule["exclude"] != true)
    };
    let with_tab = |info: Value| {
        let mut tab = info.clone();
        tab["type"] = "tab".into();
        tab["targetId"] = format!("{}{TAB}", info["targetId"].as_str().unwrap_or_default()).into();
        [tab, info]
    };
    targets(link).into_iter().flat_map(with_tab).filter(is_wanted).collect()
}

fn list(link: &Link, place: &str) -> Value {
    let each = |info: Value| {
        let id = info["targetId"].as_str().unwrap_or_default().to_owned();
        let page = link.page_of_frame(&id);
        let (size, is_visible) = page.as_ref().map(|page| page.look()).unwrap_or_default();
        let url = info["url"].as_str().unwrap_or_default();
        let url = page.map_or_else(|| url.to_owned(), |page| page.known(url));
        let view = json!({
            "attached": true, "empty": size.width == 0 || size.height == 0, "visible": is_visible,
            "screenX": 0, "screenY": 0, "width": size.width, "height": size.height,
        });
        json!({
            "description": view.to_string(), "id": id, "title": info["title"], "type": "page", "url": url,
            "webSocketDebuggerUrl": format!("ws://{place}/devtools/page/{id}"),
        })
    };
    targets(link).into_iter().map(each).collect()
}

/// Passes messages between a tool and the browser.
fn talk(
    link: &Arc<Link>,
    target: Option<&str>,
    reader: &mut impl Read,
    mut writer: impl Write + Send,
) -> Result<()> {
    let (out, outs) = channel();
    let mut tool = Tool {
        link: link.clone(),
        out,
        is_for_page: target.is_some(),
        page: None,
        sessions: Mutex::default(),
        tabs: Mutex::default(),
    };
    if let Some(target) = target {
        tool.page = Some(tool.attach(target).map_err(std::io::Error::other)?);
    }
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for message in outs {
                let (bytes, is_last) = match message {
                    Out::Text(text) => {
                        let text = memory::with_usual(&text, |url| link.known(url));
                        (socket::frame(Message::TEXT, text.as_bytes()), false)
                    }
                    Out::Pong(data) => (socket::frame(Message::PONG, &data), false),
                    Out::End => (socket::frame(Message::CLOSE, &[]), true),
                };
                // Without the tool, the thread that reads ends too.
                if writer.write_all(&bytes).and_then(|()| writer.flush()).is_err() || is_last {
                    return;
                }
            }
        });
        let result = loop {
            match Message::read(reader) {
                Ok(Some(Message::Text(text))) => tool.order(&text),
                Ok(Some(Message::Ping(data))) => tool.send(Out::Pong(data)),
                Ok(Some(Message::Other)) => {}
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        tool.leave();
        result
    })
}

/// Orders that are for the whole browser also when a page gets them.
fn is_for_browser(method: &str) -> bool {
    ["Browser.", "Target.", "SystemInfo.", "Tethering.", "Extensions."]
        .iter()
        .any(|area| method.starts_with(area))
}

impl Tool {
    fn send(&self, out: Out) {
        // The thread that writes has ended without the tool.
        let _ = self.out.send(out);
    }

    /// Makes a session for a page.
    fn attach(&self, target: &str) -> std::result::Result<String, String> {
        if self.link.page_of_frame(target).is_none() {
            return Err("No target with given id found".into());
        }
        self.link.expected.lock().push(target.to_owned());
        let order = json!({ "targetId": target, "flatten": true });
        let answer = self.link.connection.call(None, "Target.attachToTarget", order);
        let session = answer.and_then(|answer| {
            answer["sessionId"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "the browser names no session".into())
        });
        let Ok(session) = session else {
            self.link.expected.lock().retain(|other| other != target);
            return session;
        };
        let guest = Guest { out: self.out.clone(), names_session: !self.is_for_page };
        self.link.guests.lock().insert(session.clone(), guest);
        self.sessions.lock().insert(session.clone());
        Ok(session)
    }

    fn detach(&self, session: &str) -> bool {
        let was_there = self.sessions.lock().remove(session);
        if was_there {
            self.link.guests.lock().remove(session);
            let order = json!({ "sessionId": session });
            self.link.connection.send(None, "Target.detachFromTarget", order, None::<fn(Outcome)>);
        }
        was_there
    }

    fn leave(&self) {
        let sessions: Vec<String> = self.sessions.lock().iter().cloned().collect();
        for session in sessions {
            self.detach(&session);
        }
        self.send(Out::End);
    }

    /// A message of the tool.
    fn order(&self, text: &str) {
        let Ok(mut order) = serde_json::from_str::<Value>(text) else { return };
        let (id, params) = (order["id"].take(), order["params"].take());
        let params = if params.is_null() { json!({}) } else { params };
        let method = order["method"].as_str().unwrap_or_default();
        let named = order["sessionId"].as_str().map(str::to_owned);
        let Some(session) = self.page.clone().or_else(|| named.clone()) else {
            return self.answer(id, None, self.for_browser(method, &params));
        };
        let tab = self.tabs.lock().get(&session).cloned();
        if let Some(target) = tab {
            return self.answer(id, named, self.for_tab(&session, &target, method, &params));
        }
        if !self.sessions.lock().contains(&session) {
            return self.answer(id, named, Err((NO_SESSION, "Session with given id not found.".into())));
        }
        if is_for_browser(method) {
            // Parts of a page have no sessions of their own here, so there is nothing to wait for.
            let known = ["Target.setAutoAttach", "Target.setDiscoverTargets"].contains(&method);
            let answer = if known { Ok(json!({})) } else { Err(unknown(method)) };
            return self.answer(id, named, answer);
        }
        let out = self.out.clone();
        let waiter = move |outcome: Outcome| {
            let text = reply(id, named, outcome.map_err(|text| (FAILED, text)));
            let _ = out.send(Out::Text(text));
        };
        self.link.connection.send(Some(&session), method, params, Some(waiter));
    }

    fn answer(&self, id: Value, session: Option<String>, answer: Answer) {
        self.send(Out::Text(reply(id, session, answer)));
    }

    /// An order for the browser. The tool gets what it needs to find the pages, and nothing else.
    fn for_browser(&self, method: &str, params: &Value) -> Answer {
        let target = params["targetId"].as_str().unwrap_or_default();
        let known = || wanted(&self.link, &json!([{}])).into_iter().find(|info| info["targetId"] == target);
        let missing = || (FAILED, "No target with given id found".to_owned());
        match method {
            "Browser.getVersion" => {
                let version = self.link.connection.call(None, method, json!({}));
                version.map_err(|text| (FAILED, text))
            }
            "Target.getTargets" => Ok(json!({ "targetInfos": wanted(&self.link, &params["filter"]) })),
            "Target.getTargetInfo" => known().map(|info| json!({ "targetInfo": info })).ok_or_else(missing),
            "Target.setDiscoverTargets" => {
                if params["discover"] == true {
                    for info in wanted(&self.link, &params["filter"]) {
                        self.tell("Target.targetCreated", json!({ "targetInfo": info }));
                    }
                }
                Ok(json!({}))
            }
            "Target.setAutoAttach" | "Target.activateTarget" => Ok(json!({})),
            "Target.attachToTarget" => {
                let info = known().ok_or_else(missing)?;
                let session = match target.strip_suffix(TAB) {
                    Some(page) => {
                        let mut tabs = self.tabs.lock();
                        let session = format!("{target}{}", tabs.len());
                        tabs.insert(session.clone(), page.to_owned());
                        session
                    }
                    None => self.attach(target).map_err(|text| (FAILED, text))?,
                };
                self.attached(None, &session, &info);
                Ok(json!({ "sessionId": session }))
            }
            "Target.detachFromTarget" => {
                let session = params["sessionId"].as_str().unwrap_or_default();
                if self.tabs.lock().remove(session).is_some() || self.detach(session) {
                    Ok(json!({}))
                } else {
                    Err((FAILED, "No session with given id".into()))
                }
            }
            _ => Err(unknown(method)),
        }
    }

    /// An order for a tab. It only leads to its page.
    fn for_tab(&self, session: &str, target: &str, method: &str, params: &Value) -> Answer {
        match method {
            "Target.setAutoAttach" => {
                if params["autoAttach"] == true {
                    let pages = targets(&self.link);
                    let info = pages.iter().find(|info| info["targetId"] == target);
                    let info = info.ok_or_else(|| (FAILED, "No target with given id found".to_owned()))?;
                    let page = self.attach(target).map_err(|text| (FAILED, text))?;
                    self.attached(Some(session), &page, info);
                }
                Ok(json!({}))
            }
            "Target.setDiscoverTargets" | "Runtime.runIfWaitingForDebugger" => Ok(json!({})),
            _ => Err(unknown(method)),
        }
    }

    /// Tells the tool about a new session, which it has got from another one or from the browser.
    fn attached(&self, from: Option<&str>, session: &str, info: &Value) {
        let params = json!({ "sessionId": session, "targetInfo": info, "waitingForDebugger": false });
        let mut event = json!({ "method": "Target.attachedToTarget", "params": params });
        if let Some(from) = from {
            event["sessionId"] = from.into();
        }
        self.send(Out::Text(event.to_string()));
    }

    fn tell(&self, method: &str, params: Value) {
        self.send(Out::Text(json!({ "method": method, "params": params }).to_string()));
    }
}

type Answer = std::result::Result<Value, (i32, String)>;

fn unknown(method: &str) -> (i32, String) {
    (NOT_FOUND, format!("'{method}' wasn't found"))
}

fn reply(id: Value, session: Option<String>, answer: Answer) -> String {
    let mut out = match answer {
        Ok(result) => json!({ "id": id, "result": result }),
        Err((code, message)) => json!({ "id": id, "error": { "code": code, "message": message } }),
    };
    if let Some(session) = session {
        out["sessionId"] = session.into();
    }
    out.to_string()
}

impl Link {
    /// Whether an event is for a tool, or about the session of one.
    pub(super) fn guest_event(&self, session: Option<&str>, method: &str, params: &RawValue) -> bool {
        if let Some(session) = session {
            let guests = self.guests.lock();
            let guest = guests.get(session);
            if let Some(guest) = guest {
                guest.event(session, method, params);
            }
            return guest.is_some();
        }
        if !["Target.attachedToTarget", "Target.detachedFromTarget"].contains(&method) {
            return false;
        }
        let Some(value) = cdp::read::<Value>(params) else { return false };
        if method == "Target.attachedToTarget" {
            let mut expected = self.expected.lock();
            let place = expected.iter().position(|target| value["targetInfo"]["targetId"] == target.as_str());
            return place.map(|place| expected.swap_remove(place)).is_some();
        }
        let session = value["sessionId"].as_str().unwrap_or_default();
        let guest = self.guests.lock().remove(session);
        if let Some(guest) = &guest {
            guest.gone(session);
        }
        guest.is_some()
    }
}
