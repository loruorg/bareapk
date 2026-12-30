//! The scripts in `tests/apps`. `tests/apps/README.md` describes their form.

use serde_json::{Value, json};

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
    fn text(&mut self) -> Option<&mut String> {
        match self {
            Self::Text(text) => Some(text),
            Self::Bytes(_) => None,
        }
    }

    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Bytes(bytes) => bytes,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub method: String,
    pub is_secure: bool,
    /// A WebSocket, which sends each line of the content as a message.
    pub is_socket: bool,
    pub host: String,
    /// With the question, when the page answers only this one.
    pub path: String,
    pub mime_type: String,
    pub status: u16,
    /// `Name: value`.
    pub headers: Vec<String>,
    pub content: Content,
}

impl Page {
    /// Reads `[METHOD] ADDRESS [TYPE] [STATUS]`. An address can be only a path.
    fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace().peekable();
        let is_method = |w: &&str| w.bytes().all(|b| b.is_ascii_uppercase());
        let method = words.next_if(is_method).unwrap_or("GET").to_owned();
        let address = words.next()?;
        let (scheme, rest) = address.split_once("://").unwrap_or(("http", address));
        let at = rest.find('/')?;
        let host = if at == 0 { HOST } else { &rest[..at] };
        Some(Self {
            method,
            is_secure: matches!(scheme, "https" | "wss"),
            is_socket: matches!(scheme, "ws" | "wss"),
            host: host.to_owned(),
            path: rest[at..].to_owned(),
            mime_type: words.next().unwrap_or("text/plain").to_owned(),
            status: words.next().map_or(Some(200), |s| s.parse().ok())?,
            headers: Vec::new(),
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
        "picture" | "read_file" => "name",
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
                let more = more.strip_prefix(' ').unwrap_or(more);
                let content = match block {
                    Some(Block::File) => out.files.last_mut().and_then(|f| f.content.text()),
                    Some(Block::Page) => out.pages.last_mut().and_then(|p| p.content.text()),
                    Some(Block::Letter) => out.mailbox.as_mut().and_then(|m| m.letters.last_mut()),
                    None => None,
                };
                let content = content.ok_or_else(|| {
                    fail("`|` needs a line with `file`, `serve` or `letter` before it".into())
                })?;
                content.push_str(more);
                content.push('\n');
                continue;
            }
            let before = block.take();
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
                "file" => {
                    out.files.push(File { name: rest.into(), content: Content::Text(String::new()) });
                    block = Some(Block::File);
                    continue;
                }
                "tone" | "image" | "film" => {
                    let count = if word == "film" { 3 } else { 2 };
                    let wrong = || fail(format!("`{word}` needs a name and {count} numbers"));
                    // The name can have spaces, so the numbers are taken from the end.
                    let mut parts = rest.rsplitn(count + 1, ' ');
                    let mut numbers = Vec::new();
                    for text in parts.by_ref().take(count) {
                        numbers.push(text.parse::<u32>().map_err(|_| wrong())?);
                    }
                    numbers.reverse();
                    let name = parts.next();
                    let content = match (word, &numbers[..]) {
                        ("tone", &[hertz, millis]) => make::tone(hertz, millis),
                        ("image", &[width, height]) => make::image(width, height)?,
                        (_, &[width, height, millis]) => make::film(width, height, millis)?,
                        _ => return Err(wrong()),
                    };
                    // Without a name it is the content of a page.
                    match (name, out.pages.last_mut()) {
                        (Some(name), _) => {
                            out.files.push(File { name: name.into(), content: Content::Bytes(content) });
                        }
                        (None, Some(page)) if matches!(before, Some(Block::Page)) => {
                            page.content = Content::Bytes(content);
                        }
                        _ => return Err(wrong()),
                    }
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
            "allow java.io.IOException\nfile a.txt\n| one\n|\n| two\ntone my tone.wav 440 10\nserve /x text/html\n| <p>\n\
             > start {\"dark\":true}\n> tap text=A & class=Button\n< \"checked\":true\n~ no\n! \"text\":\"Saved\"\n> set_theme dark\n",
        )
        .unwrap();
        assert_eq!((s.apk.as_str(), s.allowed.len()), ("a.apk", 1));
        assert_eq!(s.files[0], File { name: "a.txt".into(), content: Content::Text("one\n\ntwo\n".into()) });
        assert!(s.files[1].name == "my tone.wav" && matches!(s.files[1].content, Content::Bytes(_)));
        assert_eq!((s.pages[0].mime_type.as_str(), s.pages[0].content.bytes()), ("text/html", &b"<p>\n"[..]));
        let page = Page::parse("POST https://a.example/b?c=1 application/json 201").unwrap();
        assert_eq!((page.method.as_str(), page.is_secure, page.host.as_str()), ("POST", true, "a.example"));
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
        assert_eq!(s.steps[0].line, 12);
    }

    #[test]
    fn reads_what_servers_have() {
        let s = script(
            "serve /a.wav audio/wav\ntone 440 10\nmail rose@example.org Secret 1\nletter\n| Subject: One\nletter\n| Subject: Two\n\
             |\n| Hello\n> start\n",
        )
        .unwrap();
        assert!(s.pages[0].content.bytes().starts_with(b"RIFF") && s.files.is_empty());
        let mailbox = s.mailbox.unwrap();
        assert_eq!((&mailbox.address[..], &mailbox.password[..]), ("rose@example.org", "Secret 1"));
        assert_eq!(mailbox.letters, ["Subject: One\n", "Subject: Two\n\nHello\n"]);
    }

    #[test]
    fn names_the_line_of_a_mistake() {
        for (steps, part) in [
            ("tap a", "line 4: no line begins with `tap`"),
            ("| a", "line 4: `|` needs"),
            ("tone 440 10", "line 4: `tone` needs a name"),
            ("letter", "line 4: `letter` needs"),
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
