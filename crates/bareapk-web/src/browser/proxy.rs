//! The proxy of a device, as the embedder names it.

use crate::url::{decode_percent, host_and_port};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Http,
    Socks5,
}

#[derive(Clone, PartialEq)]
pub(super) struct Proxy {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    /// Name and password.
    pub login: Option<(String, String)>,
}

impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let login = if self.login.is_some() { " with login" } else { "" };
        write!(f, "{:?} {}:{}{login}", self.kind, self.host, self.port)
    }
}

impl Proxy {
    /// Reads `http://name:password@host:port` or `socks5://host:port`.
    pub fn read(text: &str) -> Result<Proxy, String> {
        let (kind, rest) = text.split_once("://").unwrap_or(("http", text));
        let (login, address) = match rest.rsplit_once('@') {
            Some((login, address)) => (Some(login), address),
            None => (None, rest),
        };
        // The address can have a password, so the message has only its host.
        let bad = || format!("the proxy {address} is not of the form http://host:port or socks5://host:port");
        let kind = match kind.to_ascii_lowercase().as_str() {
            "http" => Kind::Http,
            "socks5" | "socks5h" | "socks" => Kind::Socks5,
            _ => return Err(bad()),
        };
        let plain = |part: &str| {
            let decoded = decode_percent(part.as_bytes()).and_then(|bytes| String::from_utf8(bytes).ok());
            decoded.unwrap_or_else(|| part.to_owned())
        };
        let login = login.map(|login| {
            let (name, word) = login.split_once(':').unwrap_or((login, ""));
            (plain(name), plain(word))
        });
        let url = format!("http://{}", address.trim_end_matches('/'));
        let (host, port) = host_and_port(&url).filter(|(host, _)| !host.is_empty()).ok_or_else(bad)?;
        Ok(Proxy { kind, host: host.trim_matches(['[', ']']).to_owned(), port, login })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_all_forms() {
        let me = |name: &str, word: &str| Some((name.to_owned(), word.to_owned()));
        for (text, kind, host, port, login) in [
            ("http://host:3128", Kind::Http, "host", 3128, None),
            ("host:3128", Kind::Http, "host", 3128, None),
            ("http://me:a%40b@host:3128/", Kind::Http, "host", 3128, me("me", "a@b")),
            ("socks5://me@[::1]:1080", Kind::Socks5, "::1", 1080, me("me", "")),
            ("socks5h://127.0.0.1:9050", Kind::Socks5, "127.0.0.1", 9050, None),
        ] {
            assert_eq!(Proxy::read(text), Ok(Proxy { kind, host: host.into(), port, login }), "{text}");
        }
        let error = Proxy::read("ftp://me:secret@host:1").unwrap_err();
        assert!(error.contains("host:1") && !error.contains("secret"), "{error}");
        assert!(Proxy::read("http://").is_err());
        assert!(!format!("{:?}", Proxy::read("http://me:secret@host:1")).contains("secret"));
    }
}
