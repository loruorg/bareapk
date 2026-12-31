//! Addresses of content, taken apart.

use bareapk_vm::{Env, Ref, Thrown};

/// Text for one value of an address.
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'-' | b'.' | b'_' | b'~' => out.push(char::from(byte)),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `content://authority/a/b?key=value`, with its parts decoded.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Uri {
    pub text: String,
    pub authority: String,
    pub path: Vec<String>,
    pub parameters: Vec<(String, String)>,
}

pub(crate) fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
        match (bytes[at], hex(bytes.get(at + 1)), hex(bytes.get(at + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Uri {
    pub fn parse(text: &str) -> Uri {
        let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
        let rest = rest.split('#').next().unwrap_or_default();
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        // `content://10@media/...` names a user of the device.
        let authority = authority.rsplit('@').next().unwrap_or_default();
        Uri {
            text: text.to_owned(),
            authority: decode(authority),
            path: path.split('/').filter(|p| !p.is_empty()).map(decode).collect(),
            parameters: query
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|p| p.split_once('=').unwrap_or((p, "")))
                .map(|(k, v)| (decode(k), decode(v)))
                .collect(),
        }
    }

    /// Reads an `android.net.Uri`.
    pub fn read(env: &Env, uri: Ref) -> Result<Uri, Thrown> {
        Ok(Uri::parse(&crate::java::string(env, uri)?.unwrap_or_default()))
    }

    /// Makes an `android.net.Uri`.
    pub fn object(env: &Env, text: &str) -> Result<Ref, Thrown> {
        let text = env.new_string(text)?;
        env.call_static("android/net/Uri", "parse", "(Ljava/lang/String;)Landroid/net/Uri;", (text,))
    }

    /// The parts of the path as text.
    pub fn parts(&self) -> Vec<&str> {
        self.path.iter().map(String::as_str).collect()
    }
}

impl std::fmt::Display for Uri {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// If a type such as `image/png` is one of a pattern such as `image/*`.
pub(crate) fn fits_mime(pattern: &str, mime: &str) -> bool {
    match pattern.split_once('/') {
        Some(("*", _)) => true,
        Some((kind, "*")) => mime.split('/').next().is_some_and(|k| k.eq_ignore_ascii_case(kind)),
        _ => pattern == "*" || pattern.eq_ignore_ascii_case(mime),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_addresses_apart() {
        let uri = Uri::parse("content://0@media/external/a%20b/7?limit=2&x=%2F#end");
        assert_eq!((uri.authority.as_str(), uri.parts()), ("media", vec!["external", "a b", "7"]));
        assert_eq!(uri.parameters, [("limit".into(), "2".into()), ("x".into(), "/".into())]);
        assert_eq!(Uri::parse("content://settings").parts(), Vec::<&str>::new());
        assert_eq!(decode("100%"), "100%");
        assert_eq!(encode("a b&ü"), "a%20b%26%C3%BC");
        assert_eq!(decode(&encode("a b&ü%")), "a b&ü%");
    }

    #[test]
    fn compares_types() {
        assert!(
            fits_mime("image/*", "image/png")
                && fits_mime("*/*", "a/b")
                && fits_mime("text/plain", "text/plain")
        );
        assert!(!fits_mime("image/*", "video/mp4") && !fits_mime("text/plain", "text/html"));
    }
}
