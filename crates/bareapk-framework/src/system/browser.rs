//! The programs of the host that open addresses. For apps they are one browser of the device, so an app that first asks
//! whether anything can open its link finds one.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui;
use crate::java;
use crate::services::activity::open_url;

pub(crate) const CLASS: &str = "com.bareapk.system.Browser";
const SEARCH: &str = "https://www.google.com/search?q=";

/// The address that a program of the host can open, if there is one. The store of a phone has the same pages on the web.
pub(super) fn for_host(url: &str) -> Option<String> {
    if let Some(page) = url.strip_prefix("market://") {
        let page = page.strip_prefix("details").map_or(page.to_owned(), |rest| format!("apps/details{rest}"));
        return Some(format!("https://play.google.com/store/{page}"));
    }
    ["http:", "https:", "mailto:"].iter().any(|scheme| url.starts_with(scheme)).then(|| url.to_owned())
}

/// The page with the results for some words, or the page itself when they are an address.
fn search(words: &str) -> String {
    if words.starts_with("http://") || words.starts_with("https://") {
        return words.to_owned();
    }
    let mut out = String::from(SEARCH);
    for byte in words.bytes() {
        match byte {
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'-' | b'.' | b'_' | b'~' => out.push(char::from(byte)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// What an intent wants a program of the host to open.
pub(crate) fn address(env: &Env, intent: Ref) -> Result<Option<String>, Thrown> {
    let action = java::text_field(env, intent, "mAction")?;
    match action.as_deref() {
        Some("android.intent.action.VIEW" | "android.intent.action.SENDTO") => {
            Ok(java::string(env, env.field(intent, "mData")?)?.as_deref().and_then(for_host))
        }
        Some("android.intent.action.WEB_SEARCH") => {
            let extras: Ref = env.call(intent, "getExtras", "()Landroid/os/Bundle;", ())?;
            if extras.is_null() {
                return Ok(None);
            }
            let types = "(Ljava/lang/String;)Ljava/lang/Object;";
            let words = java::string(env, env.call(extras, "get", types, (env.new_string("query")?,))?)?;
            Ok(words.as_deref().map(search))
        }
        _ => Ok(None),
    }
}

/// An app that names this screen itself comes here.
pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    if let Some(address) = address(env, ui::intent(env, activity)?)? {
        open_url(env, address)?;
    }
    ui::finish(env, activity, Ref::NULL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_for_the_host() {
        let store = "https://play.google.com/store/";
        assert_eq!(for_host("market://details?id=a.b"), Some(format!("{store}apps/details?id=a.b")));
        assert_eq!(for_host("market://search?q=a.b"), Some(format!("{store}search?q=a.b")));
        assert_eq!(for_host("mailto:a@b.example").as_deref(), Some("mailto:a@b.example"));
        assert_eq!(for_host("content://sms"), None);
    }

    #[test]
    fn searches_for_words() {
        assert_eq!(search("where am I?"), format!("{SEARCH}where+am+I%3F"));
        assert_eq!(search("https://bareapk.com/"), "https://bareapk.com/");
    }
}
