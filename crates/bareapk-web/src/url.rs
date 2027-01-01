//! Addresses: the parts that the engines need, by the rules of the URL standard for the schemes of Android.

/// The scheme in lower case, if the text begins with one.
pub fn scheme(url: &str) -> Option<String> {
    let (name, _) = url.trim_start().split_once(':')?;
    let is_name = name.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    (is_name && name.starts_with(|c: char| c.is_ascii_alphabetic())).then(|| name.to_ascii_lowercase())
}

/// Scheme, host and port, as `location.origin` has them. `null` for addresses without a host.
pub fn origin(url: &str) -> String {
    let Some((name, rest)) = url.split_once("://") else { return "null".into() };
    if name.eq_ignore_ascii_case("file") {
        return "null".into();
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default().to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    let usual = if name == "https" { ":443" } else { ":80" };
    format!("{name}://{}", host.strip_suffix(usual).unwrap_or(&host))
}

/// The host and the port of an address of the network.
pub fn host_and_port(url: &str) -> Option<(&str, u16)> {
    let usual = match scheme(url)?.as_str() {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        _ => return None,
    };
    let rest = url.split_once("://")?.1.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    match rest.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => Some((host, port.parse().ok()?)),
        _ => Some((rest, usual)),
    }
}

/// Whether a host is the device itself.
pub fn is_loopback(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost" || host.ends_with(".localhost") || host == "[::1]" || host == "127.0.0.1"
}

/// The address without its fragment, and the fragment without `#`.
pub fn split_fragment(url: &str) -> (&str, Option<&str>) {
    url.split_once('#').map_or((url, None), |(rest, fragment)| (rest, Some(fragment)))
}

/// The address that a link in a document means.
pub fn resolve(base: &str, link: &str) -> String {
    let link = link.trim_matches(|c: char| c.is_ascii_whitespace() || c.is_ascii_control());
    let link: String = link.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    if scheme(&link).is_some() {
        return link;
    }
    let (base, _) = split_fragment(base);
    if link.is_empty() {
        return base.to_owned();
    }
    if link.starts_with('#') {
        return format!("{base}{link}");
    }
    let Some(kind) = scheme(base) else { return link };
    let after = &base[kind.len() + 1..];
    let Some(rest) = after.strip_prefix("//") else { return link };
    if let Some(rest) = link.strip_prefix("//") {
        return format!("{kind}://{rest}");
    }
    let path_at = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(path_at);
    let path = path.split('?').next().unwrap_or_default();
    if link.starts_with('?') {
        return format!("{kind}://{host}{path}{link}");
    }
    let (link_path, query) = link.find('?').map_or((link.as_str(), ""), |at| link.split_at(at));
    let whole = if link_path.starts_with('/') {
        link_path.to_owned()
    } else {
        let folder = path.rfind('/').map_or("/", |at| &path[..=at]);
        format!("{folder}{link_path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    let pieces: Vec<&str> = whole.split('/').skip(1).collect();
    for (i, piece) in pieces.iter().enumerate() {
        let is_last = i + 1 == pieces.len();
        match *piece {
            "." | ".." => {
                if *piece == ".." {
                    parts.pop();
                }
                if is_last {
                    parts.push("");
                }
            }
            piece => parts.push(piece),
        }
    }
    format!("{kind}://{host}/{}{query}", parts.join("/"))
}

/// Replaces `%41` by its byte. None if a sign for that has no two digits after it.
pub fn decode_percent(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'%' {
            let digits = text.get(i + 1..i + 3)?;
            let digit = |b: u8| (b as char).to_digit(16);
            out.push((digit(digits[0])? * 16 + digit(digits[1])?) as u8);
            i += 3;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    Some(out)
}

/// Like `decode_percent`, but a sign without two digits after it stands for itself.
fn decode_what_is(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((&first, after)) = rest.split_first() {
        let byte = rest.get(..3).filter(|_| first == b'%').and_then(decode_percent);
        rest = if byte.is_some() { &rest[3..] } else { after };
        out.push(byte.map_or(first, |byte| byte[0]));
    }
    out
}

/// Type and content of a `data:` address.
pub fn read_data(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine;
    let rest = url.get(5..).filter(|_| scheme(url).as_deref() == Some("data"))?;
    let (head, body) = rest.split_once(',')?;
    let bytes = decode_what_is(body.as_bytes());
    let (head, is_packed) = match head.trim_end().strip_suffix("base64") {
        Some(head) => (head.trim_end().trim_end_matches(';'), true),
        None => (head, false),
    };
    let bytes = if is_packed {
        let clean: Vec<u8> = bytes.into_iter().filter(|b| !b.is_ascii_whitespace() && *b != b'=').collect();
        let engine = base64::engine::general_purpose::STANDARD_NO_PAD;
        engine.decode(clean).ok()?
    } else {
        bytes
    };
    Some((if head.is_empty() { "text/plain;charset=US-ASCII".into() } else { head.to_owned() }, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_resolved() {
        let base = "https://a.b/c/d.html?x=1#top";
        for (link, wanted) in [
            ("e.html", "https://a.b/c/e.html"),
            ("../e/", "https://a.b/e/"),
            ("/f?y", "https://a.b/f?y"),
            ("//g.h/i", "https://g.h/i"),
            ("?z=2", "https://a.b/c/d.html?z=2"),
            ("#end", "https://a.b/c/d.html?x=1#end"),
            ("mailto:x@y.z", "mailto:x@y.z"),
            ("", "https://a.b/c/d.html?x=1"),
            ("..", "https://a.b/"),
            ("./a/./b/../c", "https://a.b/c/a/c"),
        ] {
            assert_eq!(resolve(base, link), wanted, "{link}");
        }
        assert_eq!(resolve("file:///android_asset/a/b.html", "../s.css"), "file:///android_asset/s.css");
        assert_eq!(resolve("https://a.b", "c"), "https://a.b/c");
    }

    #[test]
    fn origins() {
        assert_eq!(origin("https://User@A.b:443/x"), "https://a.b");
        assert_eq!(origin("http://a.b:8080"), "http://a.b:8080");
        assert_eq!(origin("file:///x"), "null");
    }

    #[test]
    fn data_addresses() {
        assert_eq!(read_data("data:text/html,a%20b"), Some(("text/html".into(), b"a b".to_vec())));
        assert_eq!(
            read_data("data:text/html;charset=utf-8;base64,YWI="),
            Some(("text/html;charset=utf-8".into(), b"ab".to_vec()))
        );
        assert_eq!(read_data("data:,x%").map(|d| d.1), Some(b"x%".to_vec()));
        assert_eq!(read_data("data:,100% sure %26 %2").map(|d| d.1), Some(b"100% sure & %2".to_vec()));
        assert_eq!(read_data("http://x"), None);
    }

    #[test]
    fn hosts_and_ports() {
        assert_eq!(host_and_port("https://own.test/a:b"), Some(("own.test", 443)));
        assert_eq!(host_and_port("https://me:word@own.test:8443?x"), Some(("own.test", 8443)));
        assert_eq!(host_and_port("ws://[::1]:99/"), Some(("[::1]", 99)));
        assert_eq!(host_and_port("http://[::1]"), Some(("[::1]", 80)));
        assert_eq!(host_and_port("file:///a"), None);
        assert!(is_loopback("LocalHost") && is_loopback("a.localhost") && !is_loopback("localhost.own.test"));
    }
}
