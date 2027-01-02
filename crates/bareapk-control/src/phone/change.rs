//! What a change of the phone does to its values.

use serde_json::{Map, Value};

use super::Phone;

/// A change of an open app that was checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// The phone before it.
    pub before: Phone,
    /// The phone after it.
    pub phone: Phone,
    /// The fields that have another value now, such as `battery.percent`. A list is one field.
    pub paths: Vec<String>,
}

impl Change {
    /// If a field has changed, or one inside of it: `battery`, `network.wifi`, `battery.percent`.
    pub fn has(&self, path: &str) -> bool {
        self.paths.iter().any(|changed| is_in(changed, path) || is_in(path, changed))
    }
}

/// If a path is this one or inside of it.
pub(super) fn is_in(path: &str, of: &str) -> bool {
    path.strip_prefix(of).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// If two lists differ only in these fields of their entries.
pub(super) fn is_same_without(old: &Value, new: &Value, fields: &[&str]) -> bool {
    let (Some(old), Some(new)) = (old.as_array(), new.as_array()) else { return false };
    let rest = |entry: &Value| {
        let mut entry = entry.clone();
        if let Some(all) = entry.as_object_mut() {
            all.retain(|name, _| !fields.contains(&name.as_str()));
        }
        entry
    };
    old.len() == new.len() && old.iter().zip(new).all(|(old, new)| rest(old) == rest(new))
}

/// Puts a change into a value: objects field by field, all others as a whole. `null` takes a field away.
pub(super) fn merge(old: Value, change: &Value) -> Value {
    let Value::Object(change) = change else { return change.clone() };
    let mut all = if let Value::Object(old) = old { old } else { Map::new() };
    for (name, value) in change {
        let before = all.remove(name).unwrap_or_default();
        if !value.is_null() {
            all.insert(name.clone(), merge(before, value));
        }
    }
    Value::Object(all)
}

/// The fields in which two values differ, each with its path.
pub(super) fn paths(old: &Value, new: &Value) -> Vec<String> {
    let mut out = Vec::new();
    compare(old, new, String::new(), &mut out);
    out
}

/// The fields of an object. One that comes or goes counts with its fields, so nothing is an object without any.
fn fields<'a>(value: &'a Value, none: &'a Map<String, Value>) -> Option<&'a Map<String, Value>> {
    if value.is_null() { Some(none) } else { value.as_object() }
}

fn compare(old: &Value, new: &Value, path: String, out: &mut Vec<String>) {
    if old == new {
        return;
    }
    let none = Map::new();
    let (Some(before), Some(after)) = (fields(old, &none), fields(new, &none)) else { return out.push(path) };
    let added = after.keys().filter(|name| !before.contains_key(*name));
    for name in before.keys().chain(added) {
        let value = |fields: &Map<String, Value>| fields.get(name).cloned().unwrap_or_default();
        let path = if path.is_empty() { name.clone() } else { format!("{path}.{name}") };
        compare(&value(before), &value(after), path, out);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn objects_are_merged_and_lists_are_replaced() {
        let old = json!({ "a": { "b": 1, "c": [1, 2] }, "d": "x" });
        let new = merge(old.clone(), &json!({ "a": { "c": [3], "e": 5 }, "d": null, "f": { "g": null } }));
        assert_eq!(new, json!({ "a": { "b": 1, "c": [3], "e": 5 }, "f": {} }));
        assert_eq!(paths(&old, &new), ["a.c", "a.e", "d"]);
        assert_eq!(paths(&new, &new), [""; 0]);
    }

    #[test]
    fn a_change_knows_what_is_inside() {
        let change = Change {
            before: Phone::default(),
            phone: Phone::default(),
            paths: vec!["network.wifi.ssid".into(), "sensors".into()],
        };
        for path in ["network", "network.wifi", "network.wifi.ssid", "sensors"] {
            assert!(change.has(path), "{path}");
        }
        for path in ["net", "network.mobile", "network.wifi.s", "battery"] {
            assert!(!change.has(path), "{path}");
        }
    }
}
