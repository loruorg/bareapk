//! The proxy of a session, as a browser takes it: the address without the name and the password in it, which would be
//! visible to everybody in the list of processes.

use crate::url::decode_percent;

#[derive(Debug, PartialEq)]
pub(super) struct Proxy {
    /// Such as `http://host:port`.
    pub address: String,
    pub login: Option<(String, String)>,
}

impl Proxy {
    pub fn read(text: &str) -> Proxy {
        let (kind, rest) = text.split_once("://").unwrap_or(("http", text));
        let (login, host) = match rest.rsplit_once('@') {
            Some((login, host)) => (Some(login), host),
            None => (None, rest),
        };
        let plain = |part: &str| {
            let decoded = decode_percent(part.as_bytes()).and_then(|bytes| String::from_utf8(bytes).ok());
            decoded.unwrap_or_else(|| part.to_owned())
        };
        let login = login.map(|login| {
            let (name, word) = login.split_once(':').unwrap_or((login, ""));
            (plain(name), plain(word))
        });
        Proxy { address: format!("{kind}://{}", host.trim_end_matches('/')), login }
    }

    /// Whether the browser can say who it is. It has no way to do that at a SOCKS proxy.
    pub fn takes_login(&self) -> bool {
        self.login.is_none() || self.address.starts_with("http")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_leave_the_address() {
        let me = |name: &str, word: &str| Some((name.to_owned(), word.to_owned()));
        for (text, address, login) in [
            ("http://host:3128", "http://host:3128", None),
            ("host:3128", "http://host:3128", None),
            ("http://me:a%40b@host:3128/", "http://host:3128", me("me", "a@b")),
            ("socks5://me@host:1080", "socks5://host:1080", me("me", "")),
        ] {
            assert_eq!(Proxy::read(text), Proxy { address: address.into(), login });
        }
        assert!(!Proxy::read("socks5://a:b@c:1").takes_login() && Proxy::read("socks5://c:1").takes_login());
    }
}
