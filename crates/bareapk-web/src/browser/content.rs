//! Documents from content providers. The browser takes `content:` for the address of another program, so it gets that of a
//! file in place of it. Pictures and other parts of a page need this not.

use std::borrow::Cow;

const SCHEME: &str = "content://";
/// No file of an app is here.
const PLACE: &str = "file:///.content/";

/// The address for an order to the browser.
pub(super) fn to_browser(url: &str) -> Cow<'_, str> {
    match url.get(..SCHEME.len()) {
        Some(start) if start.eq_ignore_ascii_case(SCHEME) => {
            Cow::Owned(format!("{PLACE}{}", &url[SCHEME.len()..]))
        }
        _ => Cow::Borrowed(url),
    }
}

/// The addresses in something that the browser tells, as the embedder knows them.
pub(super) fn from_browser(text: &str) -> Cow<'_, str> {
    if text.contains(PLACE) { Cow::Owned(text.replace(PLACE, SCHEME)) } else { Cow::Borrowed(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_go_both_ways() {
        let url = "content://com.test.pages/a?b=c#d";
        let own = to_browser(url);
        assert_eq!(own, "file:///.content/com.test.pages/a?b=c#d");
        assert_eq!(from_browser(&format!("{{\"url\":\"{own}\"}}")), format!("{{\"url\":\"{url}\"}}"));
        assert_eq!(to_browser("https://a.test/ü"), "https://a.test/ü");
        assert_eq!(from_browser("file:///android_asset/a.html"), "file:///android_asset/a.html");
    }
}
