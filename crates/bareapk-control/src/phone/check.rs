//! Compares JSON with a schema, and says in words what does not fit.

use regex_lite::Regex;
use serde_json::Value;

use crate::{Failure, FailureKind};

/// The longest value that a message repeats.
const MOST_SHOWN: usize = 60;

/// Takes away what the types of Rust add: defaults, formats, and `null` as one more type.
pub(super) fn tidy(schema: &mut Value) {
    match schema {
        Value::Object(fields) => {
            for name in ["default", "format", "title"] {
                // A field of the phone can have such a name, and then it is an object.
                if fields.get(name).is_some_and(|value| !value.is_object()) || name == "default" {
                    fields.remove(name);
                }
            }
            if let Some(Value::Array(types)) = fields.get_mut("type") {
                types.retain(|name| name != "null");
                if let [one] = &types[..] {
                    let one = one.clone();
                    fields.insert("type".into(), one);
                }
            }
            if let Some(Value::Array(values)) = fields.get_mut("enum") {
                values.retain(|value| !value.is_null());
            }
            if let Some(Value::String(text)) = fields.get_mut("description") {
                *text = text.replace('\n', " ");
            }
            fields.values_mut().for_each(tidy);
        }
        Value::Array(all) => all.iter_mut().for_each(tidy),
        _ => {}
    }
}

pub(super) fn shown(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() <= MOST_SHOWN {
        return text;
    }
    text.chars().take(MOST_SHOWN).chain("...".chars()).collect()
}

fn refuse(text: String) -> Result<(), Failure> {
    Err(Failure::new(FailureKind::InvalidRequest, text))
}

/// `a, b or c`.
fn one_of(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [all @ .., last] => format!("{} or {last}", all.join(", ")),
    }
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// The types of a schema, and how a person says them.
fn types(schema: &Value) -> Vec<(&str, &str)> {
    let one = schema["type"].as_str();
    let all = one.into_iter().chain(names(&schema["type"]));
    let said = |name| match name {
        "string" => "a text",
        "boolean" => "true or false",
        "integer" => "a whole number",
        "number" => "a number",
        "array" => "a list",
        _ => "an object",
    };
    all.map(|name| (name, said(name))).collect()
}

fn is_a(value: &Value, name: &str) -> bool {
    match name {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

/// Compares a value with its schema. `null` fits everywhere but in a list: it is a field that is absent, or that goes.
pub(super) fn check(schema: &Value, value: &Value, path: &str) -> Result<(), Failure> {
    if value.is_null() {
        return Ok(());
    }
    let types = types(schema);
    if !types.iter().any(|(name, _)| is_a(value, name)) {
        let said: Vec<&str> = types.iter().map(|(_, said)| *said).collect();
        return refuse(format!("{path} is {}. It must be {}.", shown(value), one_of(&said)));
    }
    match value {
        Value::Number(_) => check_number(schema, value, path),
        Value::String(text) => check_text(schema, text, value, path),
        Value::Array(items) => check_list(schema, items, path),
        Value::Object(_) => check_object(schema, value, path),
        _ => Ok(()),
    }
}

fn check_number(schema: &Value, value: &Value, path: &str) -> Result<(), Failure> {
    let limit = |name: &str| schema[name].as_f64();
    let (least, most) = (limit("minimum"), limit("maximum"));
    let number = value.as_f64().unwrap_or(f64::NAN);
    if least.is_none_or(|least| number >= least) && most.is_none_or(|most| number <= most) {
        return Ok(());
    }
    let must = match (least, most) {
        (Some(least), Some(most)) => format!("{least} to {most}"),
        (Some(least), None) => format!("{least} or more"),
        (_, most) => format!("{} or less", most.unwrap_or(f64::INFINITY)),
    };
    refuse(format!("{path} is {value}. It must be {must}."))
}

fn check_text(schema: &Value, text: &str, value: &Value, path: &str) -> Result<(), Failure> {
    let values = names(&schema["enum"]);
    if !values.is_empty() && !values.contains(&text) {
        return refuse(format!("{path} is {}. It must be {}.", shown(value), one_of(&values)));
    }
    let Some(pattern) = schema["pattern"].as_str() else { return Ok(()) };
    let fits = Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(text));
    if fits {
        return Ok(());
    }
    let help = schema["description"].as_str().map(|help| format!(" {help}")).unwrap_or_default();
    refuse(format!("{path} is {}. It must fit {pattern}.{help}", shown(value)))
}

fn check_list(schema: &Value, items: &[Value], path: &str) -> Result<(), Failure> {
    let limit = |name: &str| schema[name].as_u64();
    let count = items.len() as u64;
    if let Some(least) = limit("minItems").filter(|least| count < *least) {
        return refuse(format!("{path} has {count} entries. It must have {least} or more."));
    }
    if let Some(most) = limit("maxItems").filter(|most| count > *most) {
        return refuse(format!("{path} has {count} entries. It must have {most} or fewer."));
    }
    for (at, item) in items.iter().enumerate() {
        let path = format!("{path}[{at}]");
        if item.is_null() {
            return refuse(format!("{path} is null. Leave the entry out."));
        }
        check(&schema["items"], item, &path)?;
    }
    Ok(())
}

fn check_object(schema: &Value, value: &Value, path: &str) -> Result<(), Failure> {
    let Some(fields) = value.as_object() else { return Ok(()) };
    let known = schema["properties"].as_object();
    for (name, value) in fields {
        if let Some(of_field) = known.and_then(|known| known.get(name)) {
            check(of_field, value, &format!("{path}.{name}"))?;
        } else if schema["additionalProperties"].is_object() {
            check(&schema["additionalProperties"], value, &format!("{path}[{name:?}]"))?;
        } else {
            let known: Vec<&str> =
                known.into_iter().flat_map(|known| known.keys().map(String::as_str)).collect();
            return refuse(format!(
                "{path}.{name} is not known. {path} has {}.",
                one_of(&known).replace(" or ", " and ")
            ));
        }
    }
    let has = |name: &&str| fields.get(*name).is_some_and(|value| !value.is_null());
    if let Some(missing) = names(&schema["required"]).iter().find(|name| !has(name)) {
        return refuse(format!("{path}.{missing} is missing."));
    }
    let ways: Vec<Vec<&str>> =
        schema["oneOf"].as_array().into_iter().flatten().map(|way| names(&way["required"])).collect();
    if !ways.is_empty() && ways.iter().filter(|way| way.iter().all(has)).count() != 1 {
        let all: Vec<&str> = ways.into_iter().flatten().collect();
        return refuse(format!("{path} must have one of {}, and only one.", one_of(&all)));
    }
    Ok(())
}
