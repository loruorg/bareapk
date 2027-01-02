//! The tables of `docs/device.md`, from the schema of the option `device`.

use std::fmt::Write;

use serde_json::{Map, Value};

/// Where the written part of the page ends.
const MARK: &str = "-->\n";

/// The page with new tables behind its written part.
pub fn page(old: &str, schema: &Value) -> Result<String, String> {
    let end = old.find(MARK).ok_or("docs/device.md has no mark where the tables begin")? + MARK.len();
    let mut out = old[..end].to_owned();
    let live: Vec<&str> =
        schema["x-live"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    for (name, part) in fields(schema) {
        let _ = write!(out, "\n### {name}\n\n{}\n", help(part));
        let (inside, path) = if part["items"].is_object() {
            (&part["items"], format!("{name}[]"))
        } else {
            (part, name.clone())
        };
        let mut rows = Vec::new();
        table(inside, &path, "", &live, &mut rows);
        if rows.is_empty() {
            continue;
        }
        let what = if part["items"].is_object() { "Field of each entry" } else { "Field" };
        let _ = write!(out, "\n| {what} | Value | |\n|---|---|---|\n{}\n", rows.join("\n"));
    }
    Ok(out)
}

fn fields(schema: &Value) -> impl Iterator<Item = (&String, &Value)> {
    static NONE: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
    schema["properties"].as_object().unwrap_or(&NONE).iter()
}

fn help(field: &Value) -> String {
    field["description"].as_str().unwrap_or_default().replace('\n', " ").replace('|', "\\|")
}

/// What a field takes, in few words.
fn value(field: &Value) -> String {
    if let Some(values) = field["enum"].as_array() {
        return values
            .iter()
            .filter_map(Value::as_str)
            .map(|value| format!("`{value}`"))
            .collect::<Vec<_>>()
            .join(", ");
    }
    let (least, most) = (&field["minimum"], &field["maximum"]);
    let limits = match (least.is_number(), most.is_number()) {
        (true, true) => format!(" from {least} to {most}"),
        (true, false) if *least != 0 => format!(" from {least}"),
        _ => String::new(),
    };
    match field["type"].as_str() {
        Some("integer") => format!("whole number{limits}"),
        Some("number") => format!("number{limits}"),
        Some("boolean") => "true or false".into(),
        Some("array") if field["items"]["properties"].is_object() => "list".into(),
        Some("array") => format!("list of {}", several(&value(&field["items"]))),
        Some("object") => "names with values".into(),
        Some(_) => "text".into(),
        None => "true, false or a whole number".into(),
    }
}

fn several(one: &str) -> String {
    match one {
        "text" => "texts".into(),
        "number" => "numbers".into(),
        other => other.to_owned(),
    }
}

fn table(schema: &Value, path: &str, before: &str, live: &[&str], rows: &mut Vec<String>) {
    for (name, field) in fields(schema) {
        let (shown, path) = (format!("{before}{name}"), format!("{path}.{name}"));
        let inside = if field["items"]["properties"].is_object() { &field["items"] } else { field };
        let is_group = field["properties"].is_object();
        if !is_group {
            // The list names a field of an entry without a mark for the list.
            let plain = path.replace("[]", "");
            let is_live = live.iter().any(|live| {
                plain.starts_with(live)
                    && !plain[live.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
            });
            let help = [help(field), if is_live { "Live.".into() } else { String::new() }];
            let help =
                help.iter().filter(|text| !text.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" ");
            rows.push(format!("| `{shown}` | {} | {help} |", value(field)));
        }
        if inside["properties"].is_object() {
            let mark = if is_group { "." } else { "[]." };
            table(inside, &path, &format!("{shown}{mark}"), live, rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_tables_follow_the_written_part() {
        let schema = json!({
            "x-live": ["battery", "apps.names"],
            "properties": {
                "battery": { "type": "object", "description": "The battery.", "properties": {
                    "percent": { "type": "integer", "minimum": 0, "maximum": 100 },
                    "plugged": { "type": "string", "enum": ["none", "ac"], "description": "Its cable." } } },
                "apps": { "type": "array", "description": "Apps.", "items": { "type": "object", "properties": {
                    "size": { "type": "object", "properties": { "width": { "type": "number" } } },
                    "names": { "type": "array", "items": { "type": "string" } } } } }
            }
        });
        let text = page("Words.\n<!-- mark -->\nold", &schema).unwrap();
        assert_eq!(
            text,
            "Words.\n<!-- mark -->\n\n### apps\n\nApps.\n\n| Field of each entry | Value | |\n|---|---|---|\n| `names` | list of texts | Live. |\n\
             | `size.width` | number |  |\n\n### battery\n\nThe battery.\n\n| Field | Value | |\n|---|---|---|\n\
             | `percent` | whole number from 0 to 100 | Live. |\n| `plugged` | `none`, `ac` | Its cable. Live. |\n"
        );
        assert!(page("no mark", &schema).is_err());
    }
}
