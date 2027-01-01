//! A page in the browser: each document and each part of one that it asks for, and why it did not get it.

use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::calls;
use super::cdp::read;
use super::memory::is_nameless;
use super::page::{Core, Place, can_navigate};
use super::relay::DOOR;
use super::setup::LINKS;
use super::trips::{Document, Form, Own};
use crate::page::{Decision, Event, Headers, LoadError, Request, Response, Settings};
use crate::url::{decode_percent, host_and_port, is_loopback, scheme};

/// What Chromium calls an error of the network, and what it is for the embedder.
const ERRORS: [(&str, LoadError); 26] = [
    ("ERR_NAME_NOT_RESOLVED", LoadError::NameNotResolved),
    ("ERR_NAME_RESOLUTION_FAILED", LoadError::NameNotResolved),
    ("ERR_INTERNET_DISCONNECTED", LoadError::Offline),
    ("ERR_CONNECTION_REFUSED", LoadError::Connect),
    ("ERR_CONNECTION_RESET", LoadError::Connect),
    ("ERR_CONNECTION_CLOSED", LoadError::Connect),
    ("ERR_CONNECTION_ABORTED", LoadError::Connect),
    ("ERR_CONNECTION_FAILED", LoadError::Connect),
    ("ERR_ADDRESS_UNREACHABLE", LoadError::Connect),
    ("ERR_ADDRESS_INVALID", LoadError::Connect),
    ("ERR_PROXY_CONNECTION_FAILED", LoadError::Connect),
    ("ERR_EMPTY_RESPONSE", LoadError::Io),
    ("ERR_CONNECTION_TIMED_OUT", LoadError::Timeout),
    ("ERR_TIMED_OUT", LoadError::Timeout),
    ("ERR_TOO_MANY_REDIRECTS", LoadError::TooManyRedirects),
    ("ERR_UNKNOWN_URL_SCHEME", LoadError::UnsupportedScheme),
    ("ERR_DISALLOWED_URL_SCHEME", LoadError::UnsupportedScheme),
    ("ERR_INVALID_URL", LoadError::BadUrl),
    ("ERR_FILE_NOT_FOUND", LoadError::FileNotFound),
    ("ERR_CLEARTEXT_NOT_PERMITTED", LoadError::Unknown),
    ("ERR_BLOCKED_BY_CLIENT", LoadError::Blocked),
    ("ERR_ACCESS_DENIED", LoadError::Blocked),
    ("ERR_SSL_PROTOCOL_ERROR", LoadError::Certificate),
    ("ERR_SSL_VERSION_OR_CIPHER_MISMATCH", LoadError::Certificate),
    ("ERR_ABORTED", LoadError::Aborted),
    ("ERR_FAILED", LoadError::Unknown),
];

pub(super) fn error_of(text: &str) -> LoadError {
    let name = text.trim_start_matches("net::");
    let name = name.split([' ', '(', '.']).next().unwrap_or_default();
    match ERRORS.iter().find(|(known, _)| *known == name) {
        Some((_, error)) => *error,
        None if name.starts_with("ERR_CERT") => LoadError::Certificate,
        None => LoadError::Unknown,
    }
}

/// The name that the protocol has for an error.
fn reason_of(error: LoadError) -> &'static str {
    match error {
        LoadError::NameNotResolved => "NameNotResolved",
        LoadError::Offline => "InternetDisconnected",
        LoadError::Connect => "ConnectionRefused",
        LoadError::Timeout => "TimedOut",
        LoadError::Blocked | LoadError::Cleartext => "BlockedByClient",
        LoadError::Aborted => "Aborted",
        _ => "Failed",
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Paused {
    request_id: String,
    request: Wanted,
    frame_id: String,
    resource_type: String,
    response_status_code: Option<u16>,
    response_error_reason: Option<String>,
    #[serde(default)]
    response_headers: Vec<Header>,
    redirected_request_id: Option<String>,
    /// The name of the whole trip. That of a document is the one of its navigation.
    network_id: Option<String>,
}

#[derive(Deserialize)]
struct Wanted {
    url: String,
    method: String,
    #[serde(default)]
    headers: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
struct Header {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sent {
    request_id: String,
    request: Wanted,
    #[serde(default)]
    frame_id: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    has_user_gesture: bool,
    redirect_response: Option<Value>,
}

fn headers_of(map: &serde_json::Map<String, Value>) -> Headers {
    map.iter().map(|(n, v)| (n.clone(), v.as_str().unwrap_or_default().to_owned())).collect()
}

/// The browser asks for this file by itself, which a phone does not.
fn is_own_icon(url: &str) -> bool {
    url.ends_with("/favicon.ico")
}

const REQUESTED_WITH: &str = "X-Requested-With";

/// Whether the embedder does not want a picture now.
pub(super) fn keeps_back(settings: &Settings, url: &str) -> bool {
    let is_network = || matches!(scheme(url).as_deref(), Some("http" | "https"));
    !settings.loads_images || settings.blocks_network_images && is_network()
}

/// Whether an address belongs to the device itself.
fn is_own(url: &str) -> bool {
    host_and_port(url).is_some_and(|(host, _)| is_loopback(host))
}

/// Whether the browser shows a type itself.
pub(super) fn is_shown(mime: &str) -> bool {
    const TYPES: [&str; 9] = [
        "application/xhtml+xml",
        "application/xml",
        "application/json",
        "application/javascript",
        "application/x-javascript",
        "application/ecmascript",
        "application/rss+xml",
        "application/atom+xml",
        "multipart/x-mixed-replace",
    ];
    ["text/", "image/", "audio/", "video/"].iter().any(|t| mime.starts_with(t) && mime != "text/csv")
        || TYPES.contains(&mime)
        || mime.is_empty()
}

/// What a document from a file may read with a script.
#[derive(Clone, Copy, PartialEq)]
enum Access {
    None,
    Files,
    All,
}

/// Where a request comes from.
enum Source {
    Page,
    /// A script of a document from a file.
    Script,
    /// The embedder, with the body of a form. The browser only knows that it should go to the address.
    Post(Arc<Vec<u8>>),
}

/// The browser asks a server whether a script may send this request.
fn asks_first(request: &Request) -> bool {
    let asks = |(name, _): &(String, String)| name.eq_ignore_ascii_case("access-control-request-method");
    request.method == "OPTIONS" && request.headers.iter().any(asks)
}

/// Headers with which a script may read the answer to its request.
fn open_to(request: &Request) -> Headers {
    let find = |name: &str| {
        request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
    };
    let mut out = vec![
        ("Access-Control-Allow-Origin".into(), find("origin").unwrap_or_else(|| "*".into())),
        ("Access-Control-Allow-Credentials".into(), "true".into()),
        (
            "Access-Control-Allow-Methods".into(),
            find("access-control-request-method").unwrap_or_else(|| "*".into()),
        ),
    ];
    if let Some(names) = find("access-control-request-headers") {
        out.push(("Access-Control-Allow-Headers".into(), names));
    }
    out
}

/// A request of a service worker.
pub(super) fn asked(place: Place, params: &RawValue, load: Option<super::ServiceLoad>) {
    let Some(paused) = read::<Paused>(params) else { return };
    let request = Request {
        url: paused.request.url,
        method: paused.request.method,
        headers: headers_of(&paused.request.headers),
        ..Request::default()
    };
    let id = paused.request_id;
    let is_script =
        |(name, value): &(String, String)| name.eq_ignore_ascii_case("service-worker") && value == "script";
    if place.session.is_empty() && !request.headers.iter().any(is_script) {
        // The page that wants this was asked before.
        return place.send("Fetch.continueRequest", json!({ "requestId": id }));
    }
    let is_network = matches!(scheme(&request.url).as_deref(), Some("http" | "https"));
    let url = request.url.clone();
    let reply = Box::new(move |decision| match decision {
        Decision::Respond(response) => fulfill(&place, &id, &response),
        Decision::Fail(error) => fail(&place, &id, error),
        // Files of the computer are never for a page.
        Decision::Continue if !is_network => fail(&place, &id, LoadError::FileNotFound),
        Decision::Continue => {
            if let Some(host) = place.link.host.upgrade() {
                host.relay.want(&url);
            }
            place.send("Fetch.continueRequest", json!({ "requestId": id }));
        }
    });
    match load {
        Some(load) => load(request, reply),
        None => reply(Decision::Continue),
    }
}

/// `realm=com.example&account=name&args=...`, each value encoded.
fn login_offer(header: &str) -> Option<Event> {
    let value = |name: &str| {
        let mut pairs = header.split('&').filter_map(|pair| pair.split_once('='));
        let (_, value) = pairs.find(|(key, _)| key.trim() == name)?;
        String::from_utf8(decode_percent(value.as_bytes())?).ok().filter(|v| !v.is_empty())
    };
    Some(Event::LoginOffer { realm: value("realm")?, account: value("account"), arguments: value("args")? })
}

impl Core {
    /// None for documents that are no files, and for requests that are not from scripts.
    fn access_from_files(&self, kind: &str) -> Option<Access> {
        let state = self.state.lock();
        if !matches!(kind, "XHR" | "Fetch" | "Preflight") || scheme(&state.url).as_deref() != Some("file") {
            return None;
        }
        Some(match &state.settings {
            s if s.universal_access_from_files => Access::All,
            s if s.file_access_from_files => Access::Files,
            _ => Access::None,
        })
    }

    /// A request for a document ends without one, and nobody waits for it.
    fn nothing_comes(&self) {
        self.state.lock().nothing_waits();
    }

    pub(super) fn paused(&self, params: &RawValue) {
        let Some(paused) = read::<Paused>(params) else { return };
        let Some(place) = self.state.lock().place.clone() else { return };
        if paused.response_status_code.is_some() || paused.response_error_reason.is_some() {
            return self.answered(&place, paused);
        }
        if paused.request.url == DOOR {
            return place.send("Fetch.continueRequest", json!({ "requestId": paused.request_id }));
        }
        if let Some(call) = paused.request.url.strip_prefix(calls::ADDRESS) {
            return self.call_waits(call, paused.request_id);
        }
        if let Some(link) = paused.request.url.strip_prefix(LINKS) {
            let url = decode_percent(link.as_bytes()).and_then(|url| String::from_utf8(url).ok());
            let url = url.unwrap_or_default();
            if scheme(&url).as_deref() == Some("content") {
                let request = Request { url, method: "GET".into(), is_document: true, ..Request::default() };
                return self.load(place, paused.request_id, request, Headers::new(), Source::Page);
            }
            fail(&place, &paused.request_id, LoadError::Aborted);
            return self.wants_to_leave(url, false, paused.frame_id == place.target, true);
        }
        let is_document = paused.resource_type == "Document";
        let is_main_frame = is_document && paused.frame_id == place.target;
        let is_redirect = paused.redirected_request_id.is_some();
        let trip = paused.network_id.as_deref().filter(|_| is_main_frame);
        if trip.is_some_and(|trip| self.state.lock().trips.is_over(trip)) {
            return fail(&place, &paused.request_id, LoadError::Aborted);
        }
        if paused.resource_type == "Other" && is_own_icon(&paused.request.url) {
            return fail(&place, &paused.request_id, LoadError::Blocked);
        }
        let request = Request {
            url: paused.request.url.clone(),
            method: paused.request.method.clone(),
            headers: headers_of(&paused.request.headers),
            is_main_frame,
            is_redirect,
            has_gesture: false,
            is_document,
        };
        if is_nameless(&request.url) {
            return self.nameless_asked(&place, &paused.request_id, &request);
        }
        let access = self.access_from_files(&paused.resource_type);
        if access == Some(Access::None) && scheme(&request.url).as_deref() == Some("file") {
            return fail(&place, &paused.request_id, LoadError::Blocked);
        }
        if access == Some(Access::All) && asks_first(&request) {
            let response = Response { status: 204, headers: open_to(&request), ..Response::default() };
            return fulfill(&place, &paused.request_id, &response);
        }
        let id = paused.request_id;
        if !is_main_frame {
            let source = if access.is_some() { Source::Script } else { Source::Page };
            return self.load(place, id, request, Headers::new(), source);
        }
        let own = {
            let mut state = self.state.lock();
            let trip = if is_redirect { None } else { state.trips.take(&request.url) };
            if !is_redirect {
                state.arriving = trip.as_ref().and_then(|trip| trip.document.clone());
            }
            let own = trip.map(|trip| trip.own);
            state.is_error = false;
            state.form = match &own {
                Some(Own::Post { body }) => Some(Form { body: Some(body.clone()) }),
                Some(Own::Entry(entry)) => state.forms.get(entry).cloned(),
                _ => (request.method == "POST").then_some(Form { body: None }),
            };
            // The browser writes addresses in its own way, and redirects lead to others.
            if state.trips.is_empty()
                && let Some(pending) = &mut state.pending
            {
                pending.clone_from(&request.url);
            }
            own
        };
        match own {
            Some(Own::Data) => {
                let document = self.state.lock().arriving.clone();
                self.emit(Event::Resource { url: request.url.clone() });
                fulfill(&place, &id, &document.map(|d| from_memory(&d)).unwrap_or_default());
            }
            Some(Own::Entry(entry)) => {
                let document = self.state.lock().documents.get(&entry).cloned();
                match document {
                    Some(document) => fulfill(&place, &id, &from_memory(&document)),
                    None => self.load(place, id, request, Headers::new(), Source::Page),
                }
            }
            Some(Own::Url { headers }) => self.load(place, id, request, headers, Source::Page),
            Some(Own::Post { body }) => {
                let form = ("Content-Type".into(), "application/x-www-form-urlencoded".into());
                let request = Request { method: "POST".into(), ..request };
                self.load(place, id, request, vec![form], Source::Post(body));
            }
            // The page goes there by itself, so the embedder is asked first. A form that is sent is not its business.
            None if request.method == "GET" => {
                let me = self.me.clone();
                let asked = Request { has_gesture: !is_redirect, ..request.clone() };
                let reply = Box::new(move |is_taken| {
                    if is_taken {
                        if let Some(me) = me.upgrade() {
                            me.nothing_comes();
                        }
                        return fail(&place, &id, LoadError::Aborted);
                    }
                    if let Some(me) = me.upgrade() {
                        me.state.lock().pending = Some(request.url.clone());
                        me.emit(Event::Progress(10));
                        me.load(place, id, request, Headers::new(), Source::Page);
                    }
                });
                self.client.takes_over(asked, reply);
            }
            None => self.load(place, id, request, Headers::new(), Source::Page),
        }
    }

    /// Lets the embedder answer a request, or the network.
    fn load(&self, place: Place, id: String, mut request: Request, extra: Headers, source: Source) {
        if !extra.is_empty() {
            request.headers.retain(|(n, _)| !extra.iter().any(|(e, _)| e.eq_ignore_ascii_case(n)));
            request.headers.extend(extra.iter().cloned());
        }
        let is_picture = request.headers.iter().any(|(n, v)| n == "Accept" && v.starts_with("image/"));
        let kind = scheme(&request.url).unwrap_or_default();
        let is_network = matches!(kind.as_str(), "http" | "https" | "ws" | "wss");
        let blocks_network = {
            let mut state = self.state.lock();
            if is_picture && !request.is_document && keeps_back(&state.settings, &request.url) {
                /// More than one document has. Those of old documents do no harm.
                const MOST: usize = 4096;
                if state.kept_back.len() >= MOST {
                    state.kept_back.clear();
                }
                state.kept_back.insert(request.url);
                drop(state);
                return fail(&place, &id, LoadError::Blocked);
            }
            state.settings.blocks_network
        };
        let app = if is_network && request.is_document { self.host.app() } else { None };
        let me = self.me.clone();
        let is_refused = is_network && self.host.is_refused(&request.url);
        let is_offline = is_network && self.host.is_offline() && !is_own(&request.url);
        let (url, headers) = (request.url.clone(), request.headers.clone());
        let (is_main_frame, is_document) = (request.is_main_frame, request.is_document);
        let access = (matches!(source, Source::Script)
            && self.access_from_files("Fetch") == Some(Access::All))
        .then(|| open_to(&request));
        let refuse = {
            let (me, place, id, url) = (me.clone(), place.clone(), id.clone(), url.clone());
            move |error| {
                // The browser has no words of its own for these.
                let text = match error {
                    LoadError::FileNotFound => Some("net::ERR_FILE_NOT_FOUND"),
                    LoadError::UnsupportedScheme => Some("net::ERR_UNKNOWN_URL_SCHEME"),
                    LoadError::Cleartext => Some("net::ERR_CLEARTEXT_NOT_PERMITTED"),
                    _ => None,
                };
                if let (Some(me), Some(text)) = (me.upgrade(), text) {
                    me.state.lock().refused.insert(url, text);
                }
                fail(&place, &id, error);
            }
        };
        let reply = Box::new(move |decision| match decision {
            Decision::Respond(mut response) => {
                // The browser has a page of its own for an error without words. A phone shows an empty one.
                if is_document && response.status >= 400 && response.body.is_empty() {
                    response.body.push(b'\n');
                }
                response.headers.extend(access.into_iter().flatten());
                fulfill(&place, &id, &response);
            }
            Decision::Fail(error) => refuse(error),
            // Files of the computer are never for a page.
            Decision::Continue if !is_network && !matches!(kind.as_str(), "data" | "blob") => {
                refuse(match kind.as_str() {
                    "file" | "content" => LoadError::FileNotFound,
                    _ => LoadError::UnsupportedScheme,
                });
            }
            Decision::Continue if blocks_network => refuse(LoadError::Blocked),
            Decision::Continue if is_refused => refuse(LoadError::Connect),
            Decision::Continue if is_offline => refuse(LoadError::Offline),
            Decision::Continue => {
                if let Some(me) = me.upgrade() {
                    me.host.relay.want(&url);
                    me.emit(Event::Resource { url });
                }
                let mut params = json!({ "requestId": id });
                let mut headers = headers;
                let mut is_changed = !extra.is_empty();
                if let Some(app) = app
                    && !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(REQUESTED_WITH))
                {
                    headers.push((REQUESTED_WITH.into(), app));
                    is_changed = true;
                }
                if is_changed {
                    params["headers"] = header_list(&headers);
                }
                if let Source::Post(body) = source {
                    params["method"] = "POST".into();
                    params["postData"] = BASE64_STANDARD.encode(body.as_slice()).into();
                }
                // The answer of a document is looked at too, for downloads.
                params["interceptResponse"] = (is_main_frame || access.is_some()).into();
                place.send("Fetch.continueRequest", params);
            }
        });
        self.client.load(request, reply);
    }

    /// The network has answered a request for a document.
    fn answered(&self, place: &Place, paused: Paused) {
        let find = |name: &str| {
            paused
                .response_headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(name))
                .map(|h| h.value.as_str())
        };
        let go_on = || place.send("Fetch.continueRequest", json!({ "requestId": paused.request_id }));
        let is_main_frame = paused.frame_id == place.target;
        let status = paused.response_status_code.unwrap_or_default();
        if !is_main_frame {
            if self.access_from_files(&paused.resource_type) != Some(Access::All) {
                return go_on();
            }
            let mut headers: Headers =
                paused.response_headers.iter().map(|h| (h.name.clone(), h.value.clone())).collect();
            headers.retain(|(n, _)| !n.to_ascii_lowercase().starts_with("access-control-allow-"));
            let request = Request { headers: headers_of(&paused.request.headers), ..Request::default() };
            headers.extend(open_to(&request));
            let params = json!({ "requestId": paused.request_id, "responseCode": status.max(200),
                "responseHeaders": header_list(&headers) });
            return place.send("Fetch.continueResponse", params);
        }
        if (301..=308).contains(&status) && status != 304 {
            // The browser does not report where a redirect leads if it cannot go there.
            let to = find("location")
                .filter(|to| scheme(to).is_some_and(|s| !can_navigate(to) && s != "data" && s != "about"));
            if let Some(to) = to {
                fail(place, &paused.request_id, LoadError::Aborted);
                self.nothing_comes();
                let request = Request {
                    url: to.to_owned(),
                    method: "GET".into(),
                    is_main_frame,
                    is_redirect: true,
                    is_document: true,
                    ..Request::default()
                };
                return self.leave_to_embedder(request);
            }
            return go_on();
        }
        if let Some(offer) = find("x-auto-login").and_then(login_offer) {
            self.emit(offer);
        }
        let mime = find("content-type").unwrap_or_default();
        let mime = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        let disposition = find("content-disposition").unwrap_or_default();
        let is_attached = disposition.trim_start().to_ascii_lowercase().starts_with("attachment");
        if (200..300).contains(&status) && (is_attached || !is_shown(&mime)) {
            let length = find("content-length").and_then(|l| l.parse().ok()).unwrap_or(-1);
            fail(place, &paused.request_id, LoadError::Aborted);
            self.nothing_comes();
            return self.emit(Event::Download {
                url: paused.request.url.clone(),
                disposition: disposition.to_owned(),
                mime,
                length,
            });
        }
        go_on();
    }

    /// The browser itself decided that something is a download, for example because the link says so.
    pub(super) fn download(&self, url: &str) {
        let headers = self.state.lock().download.take().filter(|(u, _)| u == url).map(|(_, h)| h);
        let find = |name: &str| {
            let found = headers.iter().flatten().find(|(n, _)| n.eq_ignore_ascii_case(name));
            found.map(|(_, v)| v.clone()).unwrap_or_default()
        };
        self.nothing_comes();
        self.emit(Event::Download {
            url: url.to_owned(),
            disposition: find("content-disposition"),
            mime: find("content-type"),
            length: find("content-length").parse().unwrap_or(-1),
        });
    }

    pub(super) fn sent(&self, place: &Place, value: &Value) {
        let Ok(sent) = Sent::deserialize(value) else { return };
        if sent.request.url.starts_with(calls::ADDRESS) || sent.request.url == DOOR {
            return;
        }
        let is_document = sent.kind == "Document";
        let request = Request {
            url: sent.request.url,
            method: sent.request.method,
            headers: headers_of(&sent.request.headers),
            is_main_frame: is_document && sent.frame_id == place.target,
            is_redirect: sent.redirect_response.is_some(),
            has_gesture: sent.has_user_gesture,
            is_document,
        };
        self.state.lock().requests.insert(sent.request_id, request);
    }

    pub(super) fn responded(&self, value: &Value) {
        let response = &value["response"];
        let status = response["status"].as_u64().unwrap_or_default() as u16;
        let headers = response["headers"].as_object().map(headers_of).unwrap_or_default();
        let request =
            self.state.lock().requests.get(value["requestId"].as_str().unwrap_or_default()).cloned();
        if let Some(request) = request.filter(|_| status >= 400) {
            let text = |name: &str| response[name].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
            self.emit(Event::HttpError {
                request,
                response: Response {
                    status,
                    reason: text("statusText").unwrap_or_default(),
                    headers,
                    mime: text("mimeType"),
                    encoding: text("charset"),
                    body: Vec::new(),
                },
            });
        }
    }

    /// Why an address could not be loaded: in the words of the browser, or in those for what was refused here.
    pub(super) fn words_for(&self, url: &str, text: &str) -> String {
        let own = self.state.lock().refused.get(url).copied();
        own.or_else(|| self.host.relay.reason(url, text)).unwrap_or(text).to_owned()
    }

    pub(super) fn failed(&self, value: &Value) {
        let id = value["requestId"].as_str().unwrap_or_default();
        let Some(request) = self.state.lock().requests.remove(id) else { return };
        if !request.is_document
            && (is_own_icon(&request.url)
                || is_nameless(&request.url)
                || self.state.lock().kept_back.contains(&request.url))
        {
            return;
        }
        let text = self.words_for(&request.url, value["errorText"].as_str().unwrap_or("net::ERR_FAILED"));
        let error = error_of(&text);
        if error == LoadError::Aborted || value["canceled"].as_bool() == Some(true) {
            if request.is_main_frame {
                self.gave_up(&request.url);
            }
            return;
        }
        if request.is_main_frame {
            self.navigation_failed(&request.url, &text);
        } else {
            self.emit(Event::Error { request, error, text });
        }
    }
}

pub(super) fn from_memory(document: &Document) -> Response {
    Response {
        status: 200,
        reason: "OK".into(),
        mime: Some(document.mime.clone()),
        encoding: document.encoding.clone(),
        body: document.body.to_vec(),
        ..Response::default()
    }
}

fn header_list(headers: &Headers) -> Value {
    headers.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect()
}

pub(super) fn fail(place: &Place, id: &str, error: LoadError) {
    let params = json!({ "requestId": id, "errorReason": reason_of(error) });
    place.send("Fetch.failRequest", params);
}

pub(super) fn fulfill(place: &Place, id: &str, response: &Response) {
    let mut headers = response.headers.clone();
    if let Some(mime) = &response.mime {
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        let encoding = response.encoding.as_deref().filter(|e| !e.is_empty());
        let value = encoding.map_or_else(|| mime.clone(), |e| format!("{mime}; charset={e}"));
        headers.push(("Content-Type".into(), value));
    }
    let status = if (100..=599).contains(&response.status) { response.status } else { 200 };
    let mut params = json!({ "requestId": id, "responseCode": status, "responseHeaders": header_list(&headers),
        "body": BASE64_STANDARD.encode(&response.body) });
    if !response.reason.is_empty() {
        params["responsePhrase"] = response.reason.clone().into();
    }
    place.send("Fetch.fulfillRequest", params);
}
