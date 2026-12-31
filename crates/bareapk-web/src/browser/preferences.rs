//! Settings for which the browser has no order and no argument. They are in a file of its folder.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::setup::LINKS;

/// Kinds of links for which a browser lets a web page stand in for a program.
const PROGRAMS: [&str; 12] =
    ["mailto", "tel", "sms", "smsto", "mms", "geo", "sip", "xmpp", "irc", "magnet", "webcal", "news"];

/// Writes what differs from the wanted settings, before the browser starts.
pub(super) fn prepare(folder: &Path) -> std::io::Result<()> {
    let folder = folder.join("Default");
    let file = folder.join("Preferences");
    let old = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok());
    let mut all: Map<String, Value> = old.unwrap_or_default();
    let is_changed = [allow_cookies(&mut all), answer_links(&mut all)].contains(&true);
    if !is_changed {
        return Ok(());
    }
    std::fs::create_dir_all(&folder)?;
    std::fs::write(&file, Value::from(all).to_string())
}

/// Some browsers forbid cookies of other sites for all pages. Here each page has a rule of its own.
fn allow_cookies(all: &mut Map<String, Value>) -> bool {
    let wanted = [("cookie_controls_mode", json!(0)), ("block_third_party_cookies", json!(false))];
    let mut profile = all.get("profile").and_then(Value::as_object).cloned().unwrap_or_default();
    if wanted.iter().all(|(name, value)| profile.get(*name) == Some(value)) {
        return false;
    }
    profile.extend(wanted.map(|(name, value)| (name.to_owned(), value)));
    all.insert("profile".into(), profile.into());
    true
}

/// The browser never looks for a program for these links. They come as requests, and the embedder decides about them.
fn answer_links(all: &mut Map<String, Value>) -> bool {
    const LIST: &str = "registered_protocol_handlers";
    let url = format!("{LINKS}%s");
    let mut own = all.get("custom_handlers").and_then(Value::as_object).cloned().unwrap_or_default();
    let known = own.get(LIST).and_then(Value::as_array).cloned().unwrap_or_default();
    let is_known = |name: &&str| known.iter().any(|h| h["protocol"] == **name && h["url"] == *url);
    if PROGRAMS.iter().all(|name| is_known(name)) {
        return false;
    }
    let handler = |name: &str| json!({ "protocol": name, "url": url, "title": "BareAPK", "default": true });
    own.insert("enabled".into(), true.into());
    own.insert(LIST.into(), PROGRAMS.map(handler).to_vec().into());
    all.insert("custom_handlers".into(), own.into());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_settings_stay() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("Default/Preferences");
        let read = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
        prepare(folder.path()).unwrap();
        assert_eq!(read()["profile"]["cookie_controls_mode"], 0);
        std::fs::write(&file, r#"{"a":1,"profile":{"name":"x","cookie_controls_mode":1}}"#).unwrap();
        prepare(folder.path()).unwrap();
        let wanted = json!({ "name": "x", "cookie_controls_mode": 0, "block_third_party_cookies": false });
        assert_eq!((&read()["a"], &read()["profile"]), (&json!(1), &wanted));
        let handlers = read()["custom_handlers"]["registered_protocol_handlers"].clone();
        assert_eq!(handlers[0]["url"], format!("{LINKS}%s"));
        assert_eq!(handlers.as_array().unwrap().len(), PROGRAMS.len());
    }
}
