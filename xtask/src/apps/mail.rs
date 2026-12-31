//! The mail server of a script: a mailbox over POP3, and SMTP that keeps what the app sends.

use std::io::{BufRead, BufReader, Read, Result, Write};

use base64::{Engine as _, engine::general_purpose::STANDARD};

/// A mailbox with its letters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mailbox {
    pub address: String,
    pub password: String,
    /// Whole messages with their heads, as a file would have them.
    pub letters: Vec<String>,
}

/// What a port of a mail server speaks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Protocol {
    Pop3,
    Smtp,
}

/// The protocol of a port, and if it is encrypted from its first byte.
pub fn protocol(port: &str) -> Option<(Protocol, bool)> {
    Some(match port {
        "110" => (Protocol::Pop3, false),
        "995" => (Protocol::Pop3, true),
        "25" | "587" => (Protocol::Smtp, false),
        "465" => (Protocol::Smtp, true),
        _ => return None,
    })
}

/// A connection that speaks in lines.
struct Lines<S>(BufReader<S>);

impl<S: Read + Write> Lines<S> {
    /// The next line without its end. None when the client has left.
    fn read(&mut self) -> Result<Option<String>> {
        let mut bytes = Vec::new();
        if self.0.read_until(b'\n', &mut bytes)? == 0 {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']).to_owned()))
    }

    fn say(&mut self, line: &str) -> Result<()> {
        self.0.get_mut().write_all(format!("{line}\r\n").as_bytes())?;
        self.0.get_mut().flush()
    }

    /// Lines up to one with a single point.
    fn say_all<'a>(&mut self, first: &str, lines: impl Iterator<Item = &'a str>) -> Result<()> {
        let mut out = format!("{first}\r\n");
        for line in lines {
            // A point at the start of a line gets another one, because a single one ends the answer.
            let point = if line.starts_with('.') { "." } else { "" };
            out += &format!("{point}{line}\r\n");
        }
        self.say(&format!("{out}."))
    }
}

impl Mailbox {
    /// Speaks with one client until it leaves. `keep` gets each letter that it sends.
    pub fn serve(
        &self,
        protocol: Protocol,
        stream: impl Read + Write,
        keep: impl FnMut(String),
    ) -> Result<()> {
        let lines = Lines(BufReader::new(stream));
        match protocol {
            Protocol::Pop3 => self.pop3(lines),
            Protocol::Smtp => self.smtp(lines, keep),
        }
    }

    /// `PLAIN` is a zero, the name, a zero and the password.
    fn is_plain(&self, text: &str) -> bool {
        let bytes = STANDARD.decode(text).unwrap_or_default();
        let mut parts = bytes.split(|b| *b == 0).skip(1);
        self.has_name(parts.next().unwrap_or_default())
            && parts.next().unwrap_or_default() == self.password.as_bytes()
    }

    /// Some servers want the address as the name, others the part before the `@`.
    fn has_name(&self, name: &[u8]) -> bool {
        let short = self.address.split('@').next().unwrap_or_default();
        name == self.address.as_bytes() || name == short.as_bytes()
    }

    fn pop3(&self, mut lines: Lines<impl Read + Write>) -> Result<()> {
        lines.say("+OK ready")?;
        let (mut has_name, mut is_in) = (false, false);
        while let Some(line) = lines.read()? {
            let mut words = line.split(' ');
            let command = words.next().unwrap_or_default().to_ascii_uppercase();
            let argument = words.next();
            let number = argument.and_then(|n| n.parse::<usize>().ok());
            let letter = number.and_then(|n| self.letters.get(n.checked_sub(1)?));
            let sizes = || self.letters.iter().enumerate().map(|(i, l)| format!("{} {}", i + 1, l.len()));
            match (command.as_str(), letter) {
                ("CAPA", _) => lines.say_all("+OK", ["USER", "UIDL", "TOP", "SASL PLAIN"].into_iter())?,
                ("USER", _) => {
                    has_name = self.has_name(argument.unwrap_or_default().as_bytes());
                    lines.say("+OK")?;
                }
                ("PASS", _) => {
                    is_in = has_name && argument == Some(self.password.as_str());
                    lines.say(if is_in { "+OK" } else { "-ERR wrong name or password" })?;
                }
                ("AUTH", _) => {
                    let text = match words.next() {
                        Some(text) => text.to_owned(),
                        None => {
                            lines.say("+ ")?;
                            lines.read()?.unwrap_or_default()
                        }
                    };
                    is_in = self.is_plain(&text);
                    lines.say(if is_in { "+OK" } else { "-ERR wrong name or password" })?;
                }
                ("QUIT", _) => return lines.say("+OK bye"),
                (_, _) if !is_in => lines.say("-ERR sign in first")?,
                ("STAT", _) => {
                    let size: usize = self.letters.iter().map(String::len).sum();
                    lines.say(&format!("+OK {} {size}", self.letters.len()))?;
                }
                ("LIST", Some(letter)) => {
                    lines.say(&format!("+OK {} {}", number.unwrap_or_default(), letter.len()))?;
                }
                ("LIST", None) => {
                    lines.say_all("+OK", sizes().collect::<Vec<_>>().iter().map(String::as_str))?
                }
                ("UIDL", Some(_)) => {
                    let number = number.unwrap_or_default();
                    lines.say(&format!("+OK {number} letter-{number}"))?;
                }
                ("UIDL", None) => {
                    let all: Vec<String> =
                        (1..=self.letters.len()).map(|n| format!("{n} letter-{n}")).collect();
                    lines.say_all("+OK", all.iter().map(String::as_str))?;
                }
                ("RETR", Some(letter)) => lines.say_all("+OK", letter.lines())?,
                ("TOP", Some(letter)) => {
                    let count = words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                    let head = letter.lines().position(str::is_empty).map_or(usize::MAX, |at| at + 1);
                    lines.say_all("+OK", letter.lines().take(head.saturating_add(count)))?;
                }
                ("DELE" | "NOOP" | "RSET", _) => lines.say("+OK")?,
                _ => lines.say("-ERR unknown")?,
            }
        }
        Ok(())
    }

    fn smtp(&self, mut lines: Lines<impl Read + Write>, mut keep: impl FnMut(String)) -> Result<()> {
        lines.say("220 mail server")?;
        let (mut is_in, mut readers) = (false, Vec::new());
        while let Some(line) = lines.read()? {
            let (command, rest) = line.split_once(' ').unwrap_or((line.as_str(), ""));
            match command.to_ascii_uppercase().as_str() {
                "EHLO" | "HELO" => lines.say("250-mail server\r\n250-8BITMIME\r\n250 AUTH PLAIN")?,
                "AUTH" => {
                    let text = match rest.split_once(' ') {
                        Some((_, text)) => text.to_owned(),
                        None => {
                            lines.say("334 ")?;
                            lines.read()?.unwrap_or_default()
                        }
                    };
                    is_in = self.is_plain(&text);
                    lines.say(if is_in { "235 welcome" } else { "535 wrong name or password" })?;
                }
                "QUIT" => return lines.say("221 bye"),
                "NOOP" => lines.say("250 fine")?,
                "RSET" => {
                    readers.clear();
                    lines.say("250 fine")?;
                }
                _ if !is_in => lines.say("530 sign in first")?,
                "MAIL" => lines.say("250 fine")?,
                "RCPT" => {
                    readers.push(rest.trim_start_matches("TO:").to_owned());
                    lines.say("250 fine")?;
                }
                "DATA" => {
                    lines.say("354 go on")?;
                    let mut letter = format!("MAIL to {}", readers.join(" "));
                    while let Some(line) = lines.read()?.filter(|line| line != ".") {
                        letter += "\n";
                        letter += line.strip_prefix('.').unwrap_or(&line);
                    }
                    readers.clear();
                    keep(letter);
                    lines.say("250 sent")?;
                }
                _ => lines.say("502 unknown")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client that has said everything already, and the answers.
    struct Client(std::io::Cursor<Vec<u8>>, Vec<u8>);

    impl Read for &mut Client {
        fn read(&mut self, out: &mut [u8]) -> Result<usize> {
            self.0.read(out)
        }
    }

    impl Write for &mut Client {
        fn write(&mut self, data: &[u8]) -> Result<usize> {
            self.1.write(data)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn talk(protocol: Protocol, says: &str) -> (String, Vec<String>) {
        let mailbox = Mailbox {
            address: "rose@example.org".into(),
            password: "Secret-1".into(),
            letters: vec!["Subject: Bulbs\n\nTwo hundred.\n.hidden".into()],
        };
        let mut client = Client(std::io::Cursor::new(says.replace('\n', "\r\n").into_bytes()), Vec::new());
        let mut kept = Vec::new();
        mailbox.serve(protocol, &mut client, |letter| kept.push(letter)).unwrap();
        (String::from_utf8(client.1).unwrap().replace("\r\n", "\n"), kept)
    }

    #[test]
    fn gives_its_letters() {
        let (out, _) = talk(
            Protocol::Pop3,
            "LIST\nUSER rose\nPASS wrong\nPASS Secret-1\nSTAT\nUIDL\nLIST 1\nTOP 1 0\nRETR 1\nQUIT\n",
        );
        let wanted = "+OK ready\n-ERR sign in first\n+OK\n-ERR wrong name or password\n+OK\n+OK 1 36\n+OK\n1 letter-1\n.\n\
            +OK 1 36\n+OK\nSubject: Bulbs\n\n.\n+OK\nSubject: Bulbs\n\nTwo hundred.\n..hidden\n.\n+OK bye\n";
        assert_eq!(out, wanted);
    }

    #[test]
    fn keeps_what_an_app_sends() {
        let sign_in = STANDARD.encode("\0rose@example.org\0Secret-1");
        let says = format!(
            "EHLO x\nMAIL FROM:<a>\nAUTH PLAIN {sign_in}\nMAIL FROM:<a>\nRCPT TO:<b>\nDATA\nSubject: Hi\n\n..dot\n.\nQUIT\n"
        );
        let (out, kept) = talk(Protocol::Smtp, &says);
        assert!(
            out.contains(
                "530 sign in first\n235 welcome\n250 fine\n250 fine\n354 go on\n250 sent\n221 bye\n"
            ),
            "{out}"
        );
        assert_eq!(kept, ["MAIL to <b>\nSubject: Hi\n\n.dot"]);
    }
}
