//! Loading a document into the small engine, or handing it to the browser.

use std::sync::Arc;
use std::time::Duration;

use super::text::decode;
use super::{Now, Past, Switch};
use crate::page::*;
use crate::small::{Part, Source};
use crate::url;

/// What a person sees in place of a page that shows nothing without a browser.
const NEEDS_BROWSER: &str = "<html><head><meta name=viewport content='width=device-width'></head><body><p>This page needs a \
    browser. Get one with <b>bareapk setup --browser</b>, then start the app again.</p></body></html>";

/// The content of a document, or why the small engine does not get it.
pub(super) enum Got {
    Document {
        body: Vec<u8>,
        mime: String,
    },
    Failed(LoadError, String),
    /// Only a browser can load it.
    Browser(String),
}

impl Switch {
    /// Asks the embedder for something and waits for the answer.
    pub(super) fn ask(&self, address: &str, headers: Headers, is_main_frame: bool) -> Decision {
        let (tell, told) = std::sync::mpsc::sync_channel(1);
        let request = Request {
            url: address.to_owned(),
            method: "GET".into(),
            headers,
            is_main_frame,
            is_document: is_main_frame,
            ..Request::default()
        };
        self.client.load(
            request,
            Box::new(move |decision| {
                // The page may have given up.
                let _ = tell.send(decision);
            }),
        );
        told.recv_timeout(Duration::from_secs(60)).unwrap_or(Decision::Fail(LoadError::Timeout))
    }

    pub(super) fn fetch(&self, load: &Load) -> Got {
        let (address, headers) = match load {
            Load::Data { body, mime, .. } => return Got::Document { body: body.clone(), mime: mime.clone() },
            Load::Post { .. } => return Got::Browser("it sends a form".into()),
            Load::Url { url, headers } => (url, headers),
        };
        let kind = url::scheme(address).unwrap_or_default();
        match kind.as_str() {
            "data" => match url::read_data(url::split_fragment(address).0) {
                Some((mime, body)) => Got::Document { body, mime },
                None => Got::Failed(LoadError::BadUrl, "net::ERR_INVALID_URL".into()),
            },
            "about" => Got::Document { body: Vec::new(), mime: "text/html".into() },
            "file" | "content" => {
                let (address, _) = url::split_fragment(address);
                match self.ask(address, headers.clone(), true) {
                    Decision::Respond(response) => Got::Document {
                        mime: match (&response.mime, &response.encoding) {
                            (Some(mime), Some(encoding)) => format!("{mime};charset={encoding}"),
                            (Some(mime), None) => mime.clone(),
                            // A page without a type is one of HTML when it looks like that.
                            (None, _) => "text/html".into(),
                        },
                        body: response.body,
                    },
                    Decision::Fail(error) => Got::Failed(error, error_text(error).into()),
                    Decision::Continue => {
                        Got::Failed(LoadError::FileNotFound, "net::ERR_FILE_NOT_FOUND".into())
                    }
                }
            }
            "http" | "https" => Got::Browser("it comes from the network".into()),
            _ => Got::Browser(format!("it has the scheme {kind}")),
        }
    }

    /// Loads something in the small engine, or gives it to the browser. `at` is the place in the history that it fills.
    pub(super) fn show(&self, load: Load, at: Option<usize>, scroll: i32) {
        let turn = {
            let mut state = self.state.lock();
            state.turn += 1;
            state.fling = None;
            state.turn
        };
        self.client.event(Event::Progress(10));
        let (address, shown) = names(&load);
        let (settings, size) = {
            let state = self.state.lock();
            (state.settings.clone(), state.size)
        };
        let to_browser = |why: String| {
            self.client.event(Event::Note(format!("a browser shows {}: {why}", short(&address))));
            {
                let mut state = self.state.lock();
                // The browser counts its own entries after those that are here.
                let keep = at.unwrap_or(if state.now.is_some() { state.current + 1 } else { 0 });
                state.past.truncate(keep);
            }
            if !self.hand_over(Some(load.clone()), None) {
                self.failed(&address, LoadError::Unknown, "net::ERR_FAILED");
            }
        };
        let has_browser = self.engines.browser.program().is_some();
        if has_browser && self.engines.browser.is_open_to_tools() {
            return to_browser("tools may look into it".into());
        }
        let got = self.fetch(&load);
        let (body, mime) = match got {
            Got::Document { body, mime } => (body, mime),
            Got::Browser(why) if has_browser => return to_browser(why),
            Got::Browser(why) => {
                self.miss_browser(format!("{} is not shown: {why}", short(&address)));
                (NEEDS_BROWSER.into(), "text/html".into())
            }
            Got::Failed(error, text) => return self.failed(&address, error, &text),
        };
        let Some(platform) = (self.engines.platform)() else {
            return to_browser("there are no fonts for the small engine".into());
        };
        let kind = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        let html = match kind.as_str() {
            "text/html" | "application/xhtml+xml" => decode(&body, &mime, &settings.encoding),
            "text/plain" => {
                let text = decode(&body, &mime, &settings.encoding);
                let text = text.replace('&', "&amp;").replace('<', "&lt;");
                format!("<!doctype html><pre style='word-wrap:break-word;white-space:pre-wrap'>{text}</pre>")
            }
            _ if has_browser => return to_browser(format!("it is of the type {kind}")),
            _ => {
                self.miss_browser(format!("{} is not shown: it is of the type {kind}", short(&address)));
                NEEDS_BROWSER.to_owned()
            }
        };
        let mut notes = Vec::new();
        let mut lacks_pictures = false;
        let mut source = Source::read(&html, &address, &settings, &mut |part| {
            let address = match &part {
                Part::Sheet(address) | Part::Picture(address) => address,
            };
            match url::scheme(address).as_deref() {
                Some("file" | "content") => match self.ask(address, Headers::new(), false) {
                    Decision::Respond(response) => Ok(Some(response.body)),
                    _ => {
                        notes.push(address.clone());
                        Ok(None)
                    }
                },
                Some("http" | "https") if settings.blocks_network => Ok(None),
                Some("http" | "https")
                    if matches!(part, Part::Picture(_)) && settings.blocks_network_images =>
                {
                    lacks_pictures = true;
                    Ok(None)
                }
                _ => Err("parts of the page come from the network".into()),
            }
        });
        source.lacks_pictures |= lacks_pictures;
        // Without a size the page is laid out for a phone, which is enough to see whether the engine can do it.
        let guess = Size { width: 1080, height: 1920, density: size.density.max(2.0) };
        let size = if size.width > 0 { size } else { guess };
        let mut drawn = source.draw(&platform, size, &settings, "");
        let title = source.title();
        if !drawn.doubts.is_empty() {
            let why = drawn.doubts.join(", ");
            if has_browser {
                return to_browser(why);
            }
            // Many pages say something without their scripts. A game does not, and an empty view tells nobody what is missing.
            let has_words = source.tree(&mut drawn).is_some_and(|page| page.children.iter().any(has_words));
            let state = if has_words { "may look wrong" } else { "is not shown" };
            self.miss_browser(format!("{} {state}: {why}", short(&address)));
            if !has_words {
                source = Source::read(NEEDS_BROWSER, &address, &settings, &mut |_| Ok(None));
                drawn = source.draw(&platform, size, &settings, "");
            }
        }
        let entry = Entry {
            url: shown.clone(),
            original_url: shown.clone(),
            title: title.clone().unwrap_or_default(),
        };
        let height = drawn.height;
        let history = {
            let mut state = self.state.lock();
            if state.turn != turn {
                return;
            }
            let at = at.unwrap_or(if state.past.is_empty() { 0 } else { state.current + 1 });
            let is_new = at >= state.past.len() || state.past[at].entry.url != shown;
            if is_new {
                state.past.truncate(at);
            }
            let past = Past { load, entry, scroll };
            if at < state.past.len() {
                state.past[at] = past
            } else {
                state.past.push(past)
            }
            state.current = at;
            state.now = Some(Now { source: Arc::new(source), drawn, address: address.clone() });
            (state.scroll, state.current_word) = (0, 0);
            state.words.clear();
            let entries = state.past.iter().map(|p| p.entry.clone()).collect();
            Event::History { entries, current: at }
        };
        let tell = |event| self.client.event(event);
        tell(history);
        tell(Event::Started { url: address.clone() });
        tell(Event::Visited { url: address.clone(), is_reload: false });
        for missing in notes {
            let request = Request { url: missing, method: "GET".into(), ..Request::default() };
            let (error, text) = (LoadError::FileNotFound, "net::ERR_FILE_NOT_FOUND".to_owned());
            tell(Event::Error { request, error, text });
        }
        if let Some(title) = title {
            tell(Event::Title(title));
        }
        tell(Event::ZoomRange(size.density, size.density * 5.0));
        tell(Event::Scale(size.density));
        tell(Event::ContentSize { width: size.width as i32, height: height.ceil() as i32 });
        self.client.redraw();
        tell(Event::Visible { url: address.clone() });
        tell(Event::Progress(100));
        tell(Event::Finished { url: address.clone() });
        let place = url::split_fragment(&address).1.and_then(|name| self.place_of(name));
        match place {
            Some(y) if scroll == 0 => self.move_to(y as i32),
            _ if scroll > 0 => self.move_to(scroll),
            _ => false,
        };
    }

    fn miss_browser(&self, why: String) {
        self.client.event(Event::NeedsBrowser { why });
    }

    pub(super) fn failed(&self, address: &str, error: LoadError, text: &str) {
        let request = Request {
            url: address.to_owned(),
            method: "GET".into(),
            is_main_frame: true,
            is_document: true,
            ..Request::default()
        };
        let platform = (self.engines.platform)();
        {
            let mut state = self.state.lock();
            let page = crate::browser::error_page(address, text);
            let source = Source::read(&page, address, &state.settings, &mut |_| Ok(None));
            let size = state.size;
            if let Some(platform) = platform.filter(|_| size.width > 0) {
                let drawn = source.draw(&platform, size, &state.settings, "");
                state.now = Some(Now { source: Arc::new(source), drawn, address: address.to_owned() });
            }
            state.scroll = 0;
        }
        let tell = |event| self.client.event(event);
        tell(Event::Started { url: address.to_owned() });
        tell(Event::Error { request, error, text: text.to_owned() });
        tell(Event::Progress(100));
        tell(Event::Finished { url: address.to_owned() });
        self.client.redraw();
    }

    /// Lays the page out again, after a new size or new settings.
    pub(super) fn refresh(&self) {
        let Some(platform) = (self.engines.platform)() else { return };
        let (source, size, settings, words) = {
            let state = self.state.lock();
            let Some(now) = &state.now else { return };
            (now.source.clone(), state.size, state.settings.clone(), state.words.clone())
        };
        if size.width == 0 {
            return;
        }
        let drawn = source.draw(&platform, size, &settings, &words);
        let height = drawn.height.ceil() as i32;
        let mut doubts = drawn.doubts.clone();
        if source.lacks_pictures && settings.loads_images && !settings.blocks_network_images {
            doubts.push("its pictures may come now".into());
        }
        {
            let mut state = self.state.lock();
            let Some(now) = &mut state.now else { return };
            now.drawn = drawn;
        }
        self.client.event(Event::Scale(size.density));
        self.client.event(Event::ContentSize { width: size.width as i32, height });
        let y = self.state.lock().scroll;
        self.move_to(y);
        self.client.redraw();
        // A page can fit into a wide view and not into a small one.
        if !doubts.is_empty() && self.engines.browser.program().is_some() {
            self.in_browser(&doubts.join(", "), |_| {});
        }
    }
}

/// Whether a part of a page has something to read. The sign for a picture that is not there is no word.
fn has_words(part: &Node) -> bool {
    part.text.chars().filter(|c| c.is_alphanumeric()).count() > 1 || part.children.iter().any(has_words)
}

/// The address that events have, and the one in the history.
fn names(load: &Load) -> (String, String) {
    match load {
        Load::Url { url, .. } | Load::Post { url, .. } => (url.clone(), url.clone()),
        Load::Data { base, history, .. } => {
            let blank = || "about:blank".to_owned();
            (base.clone().unwrap_or_else(blank), history.clone().unwrap_or_else(blank))
        }
    }
}

/// An address for a note. Those with the whole document in them are cut.
fn short(address: &str) -> String {
    let end = address.char_indices().nth(80).map(|(i, _)| i);
    end.map_or_else(|| address.to_owned(), |end| format!("{}...", &address[..end]))
}

fn error_text(error: LoadError) -> &'static str {
    match error {
        LoadError::FileNotFound => "net::ERR_FILE_NOT_FOUND",
        LoadError::Blocked => "net::ERR_ACCESS_DENIED",
        LoadError::Cleartext => "net::ERR_CLEARTEXT_NOT_PERMITTED",
        _ => "net::ERR_FAILED",
    }
}
