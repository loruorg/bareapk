//! The scripts in `tests/apps`. `tests/apps/README.md` describes their form.

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::fragments;
use super::mail::Mailbox;
use super::make;
use super::server::HOST;

/// What one app has to do.
#[derive(Debug, Default, PartialEq)]
pub struct Script {
    /// Name of the file at F-Droid.
    pub apk: String,
    pub sha256: String,
    /// Files that the shared folder has at the start.
    pub files: Vec<File>,
    /// Pages of the web server.
    pub pages: Vec<Page>,
    /// What the mail server has.
    pub mailbox: Option<Mailbox>,
    /// Parts of log lines with exceptions that a phone logs too.
    pub allowed: Vec<String>,
    /// The app draws always, as a game does, so it is of no use to wait long for its rest.
    pub is_restless: bool,
    pub steps: Vec<Step>,
}

#[derive(Debug, PartialEq)]
pub struct File {
    pub name: String,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// It can have the address of the web server in it.
    Text(String),
    Bytes(Vec<u8>),
}

impl Default for Content {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl Content {
    /// Adds what follows the `|` of a line: text, `= BASE64`, or `~` and a sound or a picture.
    fn add(&mut self, line: &str) -> Result<(), String> {
        let bytes = if let Some(text) = line.strip_prefix('=') {
            STANDARD.decode(text.trim()).map_err(|e| format!("this is no Base64: {e}"))?
        } else if let Some(text) = line.strip_prefix('~') {
            let (kind, numbers) = text.trim().split_once(' ').unwrap_or((text.trim(), ""));
            made(kind, numbers)?
        } else {
            let Self::Text(own) = self else { return Err("text cannot follow bytes".into()) };
            own.push_str(line.strip_prefix(' ').unwrap_or(line));
            own.push('\n');
            return Ok(());
        };
        match self {
            Self::Bytes(own) => own.extend(bytes),
            Self::Text(text) if text.is_empty() => *self = Self::Bytes(bytes),
            Self::Text(_) => return Err("bytes cannot follow text".into()),
        }
        Ok(())
    }

    /// The bytes, with the address of the web server in a text.
    pub fn filled(&self, fill: impl Fn(&str) -> String) -> Vec<u8> {
        match self {
            Self::Text(text) => fill(text).into_bytes(),
            Self::Bytes(bytes) => bytes.clone(),
        }
    }
}

/// A `tone` with a frequency and a length, or an `image` with a width and a height.
fn made(kind: &str, numbers: &str) -> Result<Vec<u8>, String> {
    let all: Result<Vec<u32>, _> = numbers.split_whitespace().map(str::parse).collect();
    match (kind, &all.unwrap_or_default()[..]) {
        ("tone", &[hertz, millis]) => Ok(make::tone(hertz, millis)),
        ("image", &[width, height]) => make::image(width, height),
        ("film", &[width, height, millis]) => make::film(width, height, millis),
        ("fragments", &[width, height, millis]) => fragments::fragments(make::film(width, height, millis)?),
        ("tone" | "image", _) => Err(format!("`{kind}` needs two numbers")),
        ("film" | "fragments", _) => Err(format!("`{kind}` needs three numbers")),
        _ => Err(format!("nothing makes `{kind}`, only `tone`, `image`, `film` and `fragments`")),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Scheme {
    #[default]
    Http,
    Https,
    /// A file of a file server.
    Ftp,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub method: String,
    pub scheme: Scheme,
    /// A WebSocket, which sends each line of the content as a message.
    pub is_socket: bool,
    pub host: String,
    /// With the question, when the page answers only this one.
    pub path: String,
    pub mime_type: String,
    pub status: u16,
    /// `Name: value`.
    pub headers: Vec<String>,
    /// What the server needs for the answer beside the time of the connection.
    pub late: Duration,
    pub content: Content,
}

impl Page {
    /// Reads `[METHOD] ADDRESS [TYPE] [STATUS]`. An address can be only a path.
    fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace().peekable();
        let is_method = |w: &&str| w.bytes().all(|b| b.is_ascii_uppercase());
        let method = words.next_if(is_method).unwrap_or("GET").to_owned();
        let address = words.next()?;
        let (word, rest) = address.split_once("://").unwrap_or(("http", address));
        let scheme = match word {
            "https" | "wss" => Scheme::Https,
            "ftp" => Scheme::Ftp,
            _ => Scheme::Http,
        };
        let at = rest.find('/')?;
        let host = if at == 0 { HOST } else { &rest[..at] };
        Some(Self {
            method,
            scheme,
            is_socket: matches!(word, "ws" | "wss"),
            host: host.to_owned(),
            path: rest[at..].to_owned(),
            mime_type: words.next().unwrap_or("text/plain").to_owned(),
            status: words.next().map_or(Some(200), |s| s.parse().ok())?,
            headers: Vec::new(),
            late: Duration::ZERO,
            content: Content::default(),
        })
    }
}

#[derive(Debug, PartialEq)]
pub struct Step {
    /// Number of the line, from 1.
    pub line: usize,
    pub text: String,
    pub what: What,
}

#[derive(Debug, PartialEq)]
pub enum What {
    /// `> name arguments`
    Do { name: String, arguments: Value },
    /// `< part` of the last answer, or `~ part` that it must not have.
    Answer { part: String, present: bool },
    /// `! part` of something that the app does after the last request, such as a toast.
    Event { part: String },
}

/// The argument that an action or a word of the runner takes without its name.
fn main_argument(name: &str) -> Option<&'static str> {
    Some(match name {
        "tap" | "long_press" | "wait_for" | "find" | "gone" | "scroll_to" | "swipe_left" | "swipe_right"
        | "swipe_up" | "swipe_down" | "clear" | "fetch" => "selector",
        "press_key" => "key",
        "type_text" | "set_clipboard" => "text",
        "open_url" => "url",
        "rotate" => "orientation",
        "set_locale" => "locale",
        "shell" => "command",
        "picture" | "read_file" | "folder" => "name",
        "pixel" => "at",
        _ => return None,
    })
}

fn arguments(name: &str, text: &str) -> Result<Value, String> {
    if text.is_empty() {
        return Ok(json!({}));
    }
    if text.starts_with('{') {
        return serde_json::from_str(text).map_err(|e| format!("the arguments are not JSON: {e}"));
    }
    if name == "set_theme" {
        return match text {
            "dark" | "light" => Ok(json!({ "dark": text == "dark" })),
            _ => Err("a theme is `dark` or `light`".into()),
        };
    }
    let argument = main_argument(name).ok_or_else(|| format!("`{name}` takes its arguments as JSON"))?;
    Ok(json!({ argument: text }))
}

impl Script {
    pub fn has_server(&self) -> bool {
        !self.pages.is_empty() || self.mailbox.is_some()
    }

    /// Reads a script. An error names the line.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self::default();
        // Where lines with `| ` go.
        let mut block: Option<Block> = None;
        for (at, line) in text.lines().enumerate() {
            let fail = |why: String| format!("line {}: {why}", at + 1);
            if let Some(more) = line.strip_prefix('|') {
                if let (Some(Block::Letter), Some(mailbox)) = (&block, &mut out.mailbox)
                    && let Some(letter) = mailbox.letters.last_mut()
                {
                    letter.push_str(more.strip_prefix(' ').unwrap_or(more));
                    letter.push('\n');
                    continue;
                }
                let content = match block {
                    Some(Block::File) => out.files.last_mut().map(|f| &mut f.content),
                    Some(Block::Page) => out.pages.last_mut().map(|p| &mut p.content),
                    Some(Block::Letter) | None => None,
                };
                let content = content
                    .ok_or_else(|| fail("`|` needs a line with `file` or `serve` before it".into()))?;
                content.add(more).map_err(fail)?;
                continue;
            }
            block = None;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let rest = rest.trim();
            let what = match word {
                "apk" => {
                    out.apk = rest.into();
                    continue;
                }
                "sha256" => {
                    out.sha256 = rest.into();
                    continue;
                }
                "allow" => {
                    out.allowed.push(rest.into());
                    continue;
                }
                "restless" => {
                    out.is_restless = true;
                    continue;
                }
                "file" => {
                    out.files.push(File { name: rest.into(), content: Content::default() });
                    block = Some(Block::File);
                    continue;
                }
                "tone" | "image" | "film" => {
                    let count = if word == "film" { 3 } else { 2 };
                    // The name can have spaces, so the numbers are taken from the end.
                    let at = rest.rmatch_indices(' ').nth(count - 1).map(|(at, _)| at);
                    let at = at.ok_or_else(|| fail(format!("`{word}` needs a name and {count} numbers")))?;
                    let (name, numbers) = rest.split_at(at);
                    let content = made(word, numbers).map_err(fail)?;
                    out.files.push(File { name: name.into(), content: Content::Bytes(content) });
                    continue;
                }
                "song" => {
                    let wrong = || {
                        fail(
                            "`song` needs a name without spaces, two numbers, and `TITLE / ARTIST / ALBUM`"
                                .into(),
                        )
                    };
                    let parts: Vec<&str> = rest.splitn(4, ' ').collect();
                    let &[name, hertz, millis, texts] = &parts[..] else { return Err(wrong()) };
                    let number = |text: &str| text.parse::<u32>().map_err(|_| wrong());
                    let texts: Vec<_> =
                        ["TITLE", "ARTIST", "ALBUM"].into_iter().zip(texts.split(" / ")).collect();
                    let content = make::song(number(hertz)?, number(millis)?, &texts)?;
                    out.files.push(File { name: name.into(), content: Content::Bytes(content) });
                    continue;
                }
                "serve" => {
                    let page = Page::parse(rest);
                    out.pages.push(page.ok_or_else(|| fail("a page needs a path or an address".into()))?);
                    block = Some(Block::Page);
                    continue;
                }
                "header" => {
                    let page = out.pages.last_mut();
                    let page = page.ok_or_else(|| fail("`header` belongs to a line with `serve`".into()))?;
                    page.headers.push(rest.into());
                    block = Some(Block::Page);
                    continue;
                }
                "late" => {
                    let page = out.pages.last_mut();
                    let page = page.ok_or_else(|| fail("`late` belongs to a line with `serve`".into()))?;
                    let millis =
                        rest.parse().map_err(|_| fail("`late` needs a time in milliseconds".into()))?;
                    page.late = Duration::from_millis(millis);
                    block = Some(Block::Page);
                    continue;
                }
                "mail" => {
                    let (address, password) = rest
                        .split_once(' ')
                        .ok_or_else(|| fail("`mail` needs an address and a password".into()))?;
                    let (address, password) = (address.to_owned(), password.to_owned());
                    out.mailbox = Some(Mailbox { address, password, letters: Vec::new() });
                    continue;
                }
                "letter" => {
                    let mailbox = out.mailbox.as_mut();
                    let mailbox =
                        mailbox.ok_or_else(|| fail("`letter` needs a line with `mail` before it".into()))?;
                    mailbox.letters.push(String::new());
                    block = Some(Block::Letter);
                    continue;
                }
                ">" => {
                    let (name, text) = rest.split_once(' ').unwrap_or((rest, ""));
                    What::Do { name: name.into(), arguments: arguments(name, text.trim()).map_err(fail)? }
                }
                "<" | "~" => What::Answer { part: rest.into(), present: word == "<" },
                "!" => What::Event { part: rest.into() },
                _ => return Err(fail(format!("no line begins with `{word}`"))),
            };
            out.steps.push(Step { line: at + 1, text: line.into(), what });
        }
        if out.apk.is_empty() || out.sha256.len() != 64 {
            return Err("the head needs `apk FILE` and `sha256 HASH`".into());
        }
        if out.steps.is_empty() {
            return Err("it has no steps".into());
        }
        Ok(out)
    }
}

enum Block {
    File,
    Page,
    Letter,
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "# An app.\napk a.apk\n";

    fn script(steps: &str) -> Result<Script, String> {
        Script::parse(&format!("{HEAD}sha256 {}\n{steps}", "a".repeat(64)))
    }

    #[test]
    fn reads_all_kinds_of_lines() {
        let s = script(
            "allow java.io.IOException\nfile a.txt\n| one\n|\n| two\ntone my tone.wav 440 10\nsong b.flac 440 10 A song / Me\nserve /x text/html\n| <p>\n\
             > start {\"dark\":true}\n> tap text=A & class=Button\n< \"checked\":true\n~ no\n! \"text\":\"Saved\"\n> set_theme dark\n",
        )
        .unwrap();
        assert_eq!((s.apk.as_str(), s.allowed.len(), s.is_restless), ("a.apk", 1, false));
        assert!(script("restless\n> start").unwrap().is_restless);
        assert_eq!(s.files[0], File { name: "a.txt".into(), content: Content::Text("one\n\ntwo\n".into()) });
        assert!(s.files[1].name == "my tone.wav" && matches!(s.files[1].content, Content::Bytes(_)));
        assert!(s.files[2].name == "b.flac" && matches!(s.files[2].content, Content::Bytes(_)));
        assert_eq!(
            (s.pages[0].mime_type.as_str(), &s.pages[0].content),
            ("text/html", &Content::Text("<p>\n".into()))
        );
        let page = Page::parse("POST https://a.example/b?c=1 application/json 201").unwrap();
        assert_eq!(
            (page.method.as_str(), page.scheme, page.host.as_str()),
            ("POST", Scheme::Https, "a.example")
        );
        assert_eq!((page.path.as_str(), page.status), ("/b?c=1", 201));
        assert!(Page::parse("https://a.example").is_none() && Page::parse("/a text/html x").is_none());
        let request = |name: &str, arguments| What::Do { name: name.into(), arguments };
        let steps: Vec<&What> = s.steps.iter().map(|s| &s.what).collect();
        assert_eq!(*steps[0], request("start", json!({ "dark": true })));
        assert_eq!(*steps[1], request("tap", json!({ "selector": "text=A & class=Button" })));
        assert_eq!(*steps[2], What::Answer { part: "\"checked\":true".into(), present: true });
        assert_eq!(*steps[3], What::Answer { part: "no".into(), present: false });
        assert_eq!(*steps[4], What::Event { part: "\"text\":\"Saved\"".into() });
        assert_eq!(*steps[5], request("set_theme", json!({ "dark": true })));
        assert_eq!(s.steps[0].line, 13);
    }

    #[test]
    fn content_can_be_bytes() {
        let s = script("file a\n|= AAEC\nserve PROPFIND /a image/png 207\nlate 500\n|~ image 2 2\n> start")
            .unwrap();
        assert_eq!(s.files[0].content, Content::Bytes(vec![0, 1, 2]));
        let page = &s.pages[0];
        assert_eq!((page.method.as_str(), page.status, page.late.as_millis()), ("PROPFIND", 207, 500));
        assert_eq!(page.content.filled(str::to_owned)[1..4], *b"PNG");
        for wrong in ["file a\n|= ???", "file a\n|~ moon 1 2", "file a\n| x\n|= AAEC", "file a\n|~ tone 1"] {
            assert!(script(&format!("{wrong}\n> start")).is_err(), "{wrong}");
        }
    }

    #[test]
    fn reads_letters() {
        let text = "mail rose@example.org Secret 1\nletter\n| Subject: One\nletter\n| Subject: Two\n|\n| Hello\n> start\n";
        let mailbox = script(text).unwrap().mailbox.unwrap();
        assert_eq!((&mailbox.address[..], &mailbox.password[..]), ("rose@example.org", "Secret 1"));
        assert_eq!(mailbox.letters, ["Subject: One\n", "Subject: Two\n\nHello\n"]);
    }

    #[test]
    fn names_the_line_of_a_mistake() {
        for (steps, part) in [
            ("tap a", "line 4: no line begins with `tap`"),
            ("| a", "line 4: `|` needs"),
            ("letter", "line 4: `letter` needs"),
            ("serve /a\nlate soon", "line 5: `late` needs"),
            ("song a.flac 440 x One", "line 4: `song` needs"),
            ("> swipe left", "takes its arguments as JSON"),
            ("> tap {a", "not JSON"),
            ("", "no steps"),
        ] {
            let error = script(steps).unwrap_err();
            assert!(error.contains(part), "{error}");
        }
        assert!(Script::parse("> tap a").unwrap_err().contains("sha256"));
    }
}
