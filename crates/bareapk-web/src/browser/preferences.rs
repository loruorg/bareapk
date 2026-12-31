//! Settings for which the browser has no order and no argument. They are in a file of its folder.

use std::path::Path;

use serde_json::{Map, Value, json};

/// Writes what differs from the wanted settings, before the browser starts.
pub(super) fn prepare(folder: &Path) -> std::io::Result<()> {
    let folder = folder.join("Default");
    let file = folder.join("Preferences");
    let old = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok());
    let mut all: Map<String, Value> = old.unwrap_or_default();
    let mut profile = all.get("profile").and_then(Value::as_object).cloned().unwrap_or_default();
    // Some browsers forbid cookies of other sites for all pages. Here each page has a rule of its own.
    let wanted = [("cookie_controls_mode", json!(0)), ("block_third_party_cookies", json!(false))];
    if wanted.iter().all(|(name, value)| profile.get(*name) == Some(value)) {
        return Ok(());
    }
    profile.extend(wanted.map(|(name, value)| (name.to_owned(), value)));
    all.insert("profile".into(), profile.into());
    std::fs::create_dir_all(&folder)?;
    std::fs::write(&file, Value::from(all).to_string())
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
        assert_eq!(read(), json!({ "a": 1, "profile": wanted }));
    }
}
