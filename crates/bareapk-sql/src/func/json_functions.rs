//! Functions for JSON.

use super::json::{Json, malformed, path};
use super::{Context, Functions};
use crate::error::{Error, Result};
use crate::value::Value;

fn text(value: &Value) -> String {
    value.to_text().text().into_owned()
}

/// The path of `->` and `->>`: a path, a key or a number.
fn short_path(value: &Value) -> Result<Vec<super::json::Step>> {
    let own = text(value);
    match value {
        _ if own.starts_with('$') => path(&own),
        Value::Int(i) if *i < 0 => path(&format!("$[#{i}]")),
        Value::Int(i) => path(&format!("$[{i}]")),
        _ => Ok(vec![super::json::Step::Key(own)]),
    }
}

fn arrow(args: &[Value], as_value: bool) -> Result<Value> {
    if args.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    let json = Json::of_argument(&args[0])?;
    let found = json.get(&short_path(&args[1])?);
    Ok(found.map_or(Value::Null, |f| if as_value { f.to_value() } else { f.to_text().into() }))
}

fn extract(args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    let json = Json::of_argument(&args[0])?;
    if let [_, one] = args {
        return Ok(json.get(&path(&text(one))?).map_or(Value::Null, Json::to_value));
    }
    let all: Result<Vec<Json>> =
        args[1..].iter().map(|p| Ok(json.get(&path(&text(p))?).cloned().unwrap_or(Json::Null))).collect();
    Ok(Json::Array(all?).to_text().into())
}

fn change(context: &Context<'_>, args: &[Value], name: &str, insert: bool, replace: bool) -> Result<Value> {
    if args.len() % 2 == 0 {
        return Err(Error::sql(format!("{name}() needs an odd number of arguments")));
    }
    if args[0].is_null() {
        return Ok(Value::Null);
    }
    let mut json = Json::of_argument(&args[0])?;
    for i in (1..args.len()).step_by(2) {
        if args[i].is_null() {
            return Ok(Value::Null);
        }
        let value = Json::of_value(&args[i + 1], is_json(context, i + 1))?;
        json.set(&path(&text(&args[i]))?, value, insert, replace);
    }
    Ok(json.to_text().into())
}

fn is_json(context: &Context<'_>, arg: usize) -> bool {
    arg < 32 && context.json & 1 << arg != 0
}

fn at_path<'j>(json: &'j Json, args: &[Value]) -> Result<Option<&'j Json>> {
    match args.get(1) {
        Some(own) => Ok(json.get(&path(&text(own))?)),
        None => Ok(Some(json)),
    }
}

pub(crate) fn register(f: &mut Functions) {
    const ANY: (usize, usize) = (0, usize::MAX);
    f.scalar("json", (1, 1), |_, a| {
        if a[0].is_null() { Ok(Value::Null) } else { Ok(Json::of_argument(&a[0])?.to_text().into()) }
    });
    f.scalar("json_array", ANY, |c, a| {
        let all =
            a.iter().enumerate().map(|(i, v)| Json::of_value(v, is_json(c, i))).collect::<Result<_>>()?;
        Ok(Json::Array(all).to_text().into())
    });
    f.scalar("json_object", ANY, |c, a| {
        if a.len() % 2 == 1 {
            return Err(Error::sql("json_object() requires an even number of arguments"));
        }
        let mut all = Vec::with_capacity(a.len() / 2);
        for i in (0..a.len()).step_by(2) {
            let Value::Text(key) = &a[i] else { return Err(Error::sql("json_object() labels must be TEXT")) };
            let key = super::json::escape(&key.text());
            all.push((key[1..key.len() - 1].to_owned(), Json::of_value(&a[i + 1], is_json(c, i + 1))?));
        }
        Ok(Json::Object(all).to_text().into())
    });
    f.scalar("json_array_length", (1, 2), |_, a| {
        if a.iter().any(Value::is_null) {
            return Ok(Value::Null);
        }
        Ok(match at_path(&Json::of_argument(&a[0])?, a)? {
            Some(Json::Array(all)) => Value::Int(all.len() as i64),
            Some(_) => Value::Int(0),
            None => Value::Null,
        })
    });
    f.scalar("json_type", (1, 2), |_, a| {
        if a.iter().any(Value::is_null) {
            return Ok(Value::Null);
        }
        Ok(at_path(&Json::of_argument(&a[0])?, a)?.map(Json::type_name).into())
    });
    f.scalar("json_valid", (1, 1), |_, a| {
        Ok(if a[0].is_null() { Value::Null } else { Json::of_argument(&a[0]).is_ok().into() })
    });
    f.scalar("json_error_position", (1, 1), |_, a| {
        if a[0].is_null() {
            return Ok(Value::Null);
        }
        let own = text(&a[0]);
        Ok(Value::Int(Json::parse(&own).err().map_or(0, |at| own[..at].chars().count() as i64 + 1)))
    });
    f.scalar("json_extract", ANY, |_, a| extract(a));
    f.scalar("->", (2, 2), |_, a| arrow(a, false));
    f.scalar("->>", (2, 2), |_, a| arrow(a, true));
    f.scalar("json_insert", ANY, |c, a| change(c, a, "json_insert", true, false));
    f.scalar("json_replace", ANY, |c, a| change(c, a, "json_replace", false, true));
    f.scalar("json_set", ANY, |c, a| change(c, a, "json_set", true, true));
    f.scalar("json_remove", (1, usize::MAX), |_, a| {
        if a.iter().any(Value::is_null) {
            return Ok(Value::Null);
        }
        let mut json = Json::of_argument(&a[0])?;
        for own in &a[1..] {
            let steps = path(&text(own))?;
            if steps.is_empty() {
                return Ok(Value::Null);
            }
            json.remove(&steps);
        }
        Ok(json.to_text().into())
    });
    f.scalar("json_patch", (2, 2), |_, a| {
        if a.iter().any(Value::is_null) {
            return Ok(Value::Null);
        }
        Ok(Json::of_argument(&a[0])?.patch(Json::of_argument(&a[1])?).to_text().into())
    });
    f.scalar("json_quote", (1, 1), |c, a| Ok(Json::of_value(&a[0], is_json(c, 0))?.to_text().into()));
    f.scalar("json_pretty", (1, 2), |_, a| {
        if a[0].is_null() {
            return Ok(Value::Null);
        }
        let json = Json::parse(&text(&a[0])).map_err(|_| malformed())?;
        let indent = a.get(1).filter(|i| !i.is_null()).map_or("    ".to_owned(), text);
        let mut out = String::new();
        json.pretty(&indent, 0, &mut out);
        Ok(out.into())
    });
    f.make_json(&[
        "json",
        "json_array",
        "json_object",
        "json_extract",
        "->",
        "json_insert",
        "json_replace",
        "json_set",
        "json_remove",
        "json_patch",
        "json_quote",
    ]);
}
