//! The programs of the host that open addresses. For apps they are one browser of the device, so an app that first asks
//! whether anything can open its link finds one.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui;
use crate::java;
use crate::services::activity::open_url;
use crate::services::provider::{decode, encode};

pub(crate) const CLASS: &str = "com.android.internal.app.Browser";
const SEARCH: &str = "https://www.google.com/search?q=";

/// The page of the map for a place such as `geo:52.5,13.4?q=Alexanderplatz`, or for the way to it.
fn map(url: &str) -> Option<String> {
    let (page, name, rest) = match url.split_once(':')? {
        ("geo", rest) => ("search", "query", rest),
        ("google.navigation", rest) => ("dir", "destination", rest),
        _ => return None,
    };
    let (place, query) = rest.split_once('?').unwrap_or(("", rest));
    let wanted = query.split('&').find_map(|part| part.strip_prefix("q=")).filter(|q| !q.is_empty());
    // Without words the place itself is meant. It can have a height, which a map does not show.
    let place = if place.is_empty() { rest } else { place };
    let numbers: Vec<&str> = place.split([',', ';']).take(2).collect();
    let words = wanted.map_or_else(|| numbers.join(","), |q| decode(&q.replace('+', " ")));
    Some(format!("https://www.google.com/maps/{page}/?api=1&{name}={}", encode(&words)))
}

/// The address that a program of the host can open, if there is one. The store and the map of a phone have the same pages on the
/// web.
pub(super) fn for_host(url: &str) -> Option<String> {
    if let Some(page) = map(url) {
        return Some(page);
    }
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
    format!("{SEARCH}{}", encode(words))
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
        let map = "https://www.google.com/maps/";
        assert_eq!(for_host("geo:52.5,13.4"), Some(format!("{map}search/?api=1&query=52.5%2C13.4")));
        assert_eq!(for_host("geo:52.5,13.4,35?z=11"), Some(format!("{map}search/?api=1&query=52.5%2C13.4")));
        assert_eq!(
            for_host("geo:0,0?q=Main+Street%201"),
            Some(format!("{map}search/?api=1&query=Main%20Street%201"))
        );
        assert_eq!(
            for_host("google.navigation:q=Rome&mode=w"),
            Some(format!("{map}dir/?api=1&destination=Rome"))
        );
    }

    #[test]
    fn searches_for_words() {
        assert_eq!(search("where am I?"), format!("{SEARCH}where%20am%20I%3F"));
        assert_eq!(search("https://bareapk.com/"), "https://bareapk.com/");
    }
}
