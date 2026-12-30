//! The scripts in `tests/apps`. `tests/apps/README.md` describes their form.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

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
    /// Parts of log lines with exceptions that a phone logs too.
    pub allowed: Vec<String>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Default, PartialEq)]
pub struct File {
    pub name: String,
    pub content: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// The method that a request must have. None for all of them.
    pub method: Option<String>,
    pub path: String,
    pub mime_type: String,
    pub status: u16,
    pub content: Vec<u8>,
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
        | "swipe_up" | "swipe_down" | "clear" => "selector",
        "press_key" => "key",
        "type_text" | "set_clipboard" => "text",
        "open_url" => "url",
        "rotate" => "orientation",
        "set_locale" => "locale",
        "shell" => "command",
        "picture" | "read_file" => "name",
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

/// `[METHOD] PATH [TYPE] [STATUS]`.
fn page(text: &str) -> Result<Page, String> {
    let mut words = text.split_whitespace().peekable();
    let is_method = |word: &&str| word.bytes().all(|b| b.is_ascii_uppercase());
    let method = words.next_if(is_method).map(str::to_owned);
    let path = words.next().ok_or("`serve` needs a path")?.to_owned();
    let mime_type = words.next().unwrap_or("text/plain").to_owned();
    let status = words.next().map_or(Ok(200), |s| s.parse().map_err(|e| format!("the status `{s}`: {e}")))?;
    Ok(Page { method, path, mime_type, status, content: Vec::new() })
}

/// What a line with `|` adds: a line of text, bytes as Base64 after `|=`, or a sound after `|~`.
fn content_of(line: &str) -> Result<Vec<u8>, String> {
    if let Some(digits) = line.strip_prefix('=') {
        return STANDARD.decode(digits.trim()).map_err(|e| format!("this is no Base64: {e}"));
    }
    if let Some(sound) = line.strip_prefix('~') {
        let words: Vec<&str> = sound.split_whitespace().collect();
        let numbers = |a: &str, b: &str| Some((a.parse().ok()?, b.parse().ok()?));
        return match words[..] {
            ["wave", pitch, seconds] => numbers(pitch, seconds).map(|(p, s)| wave(p, s)),
            _ => None,
        }
        .ok_or_else(|| "a sound has the form `|~ wave HERTZ SECONDS`".into());
    }
    Ok(format!("{}\n", line.strip_prefix(' ').unwrap_or(line)).into_bytes())
}

/// A WAV file with one tone.
fn wave(pitch: f32, seconds: f32) -> Vec<u8> {
    const RATE: u32 = 8000;
    let samples: Vec<u8> = (0..(seconds * RATE as f32) as u32)
        .flat_map(|n| {
            let turn = n as f32 * pitch / RATE as f32 * std::f32::consts::TAU;
            ((turn.sin() * 20_000.0) as i16).to_le_bytes()
        })
        .collect();
    let size = samples.len() as u32;
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    // PCM, one channel, 16 bits.
    out.extend([1u16, 1].iter().flat_map(|v| v.to_le_bytes()));
    out.extend([RATE, RATE * 2].iter().flat_map(|v| v.to_le_bytes()));
    out.extend([2u16, 16].iter().flat_map(|v| v.to_le_bytes()));
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(samples);
    out
}

impl Script {
    /// Reads a script. An error names the line.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self::default();
        // Where lines with `| ` go.
        let mut block: Option<Block> = None;
        for (at, line) in text.lines().enumerate() {
            let fail = |why: String| format!("line {}: {why}", at + 1);
            if let Some(more) = line.strip_prefix('|') {
                let more = content_of(more).map_err(fail)?;
                let content = match block {
                    Some(Block::File) => out.files.last_mut().map(|f| &mut f.content),
                    Some(Block::Page) => out.pages.last_mut().map(|p| &mut p.content),
                    None => None,
                };
                let content = content
                    .ok_or_else(|| fail("`|` needs a line with `file` or `serve` before it".into()))?;
                content.extend(more);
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
                "file" => {
                    out.files.push(File { name: rest.into(), content: Vec::new() });
                    block = Some(Block::File);
                    continue;
                }
                "serve" => {
                    out.pages.push(page(rest).map_err(fail)?);
                    block = Some(Block::Page);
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
            "allow java.io.IOException\nfile a.txt\n| one\n|\n| two\nserve /x text/html\n| <p>\n\
             > start {\"dark\":true}\n> tap text=A & class=Button\n< \"checked\":true\n~ no\n! \"text\":\"Saved\"\n> set_theme dark\n",
        )
        .unwrap();
        assert_eq!((s.apk.as_str(), s.allowed.len()), ("a.apk", 1));
        assert_eq!(s.files, [File { name: "a.txt".into(), content: "one\n\ntwo\n".into() }]);
        assert_eq!((s.pages[0].mime_type.as_str(), &s.pages[0].content[..]), ("text/html", &b"<p>\n"[..]));
        let request = |name: &str, arguments| What::Do { name: name.into(), arguments };
        let steps: Vec<&What> = s.steps.iter().map(|s| &s.what).collect();
        assert_eq!(*steps[0], request("start", json!({ "dark": true })));
        assert_eq!(*steps[1], request("tap", json!({ "selector": "text=A & class=Button" })));
        assert_eq!(*steps[2], What::Answer { part: "\"checked\":true".into(), present: true });
        assert_eq!(*steps[3], What::Answer { part: "no".into(), present: false });
        assert_eq!(*steps[4], What::Event { part: "\"text\":\"Saved\"".into() });
        assert_eq!(*steps[5], request("set_theme", json!({ "dark": true })));
        assert_eq!(s.steps[0].line, 11);
    }

    #[test]
    fn content_can_be_bytes_and_sounds() {
        let s = script(
            "file a\n|= AAEC\nfile b.wav\n|~ wave 1000 0.5\nserve PROPFIND /a text/xml 207\n| a\n> start",
        )
        .unwrap();
        assert_eq!(s.files[0].content, [0, 1, 2]);
        assert_eq!((s.files[1].content.len(), &s.files[1].content[..4]), (44 + 8000, &b"RIFF"[..]));
        let page = &s.pages[0];
        assert_eq!((page.method.as_deref(), page.path.as_str(), page.status), (Some("PROPFIND"), "/a", 207));
    }

    #[test]
    fn names_the_line_of_a_mistake() {
        for (steps, part) in [
            ("tap a", "line 4: no line begins with `tap`"),
            ("| a", "line 4: `|` needs"),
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
