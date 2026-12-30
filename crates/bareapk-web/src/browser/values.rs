//! Values of scripts as JSON, in the forms that the browser, the injected scripts and Android have for them.

use serde_json::{Value, json};

use crate::page::ScriptValue;

/// Reads what `objects.js` has packed.
pub fn unpack(value: &Value) -> ScriptValue {
    match value[0].as_str() {
        Some("z") => ScriptValue::Null,
        Some("b") => ScriptValue::Bool(value[1].as_bool().unwrap_or_default()),
        Some("n") => ScriptValue::Number(match &value[1] {
            Value::String(text) if text == "Infinity" => f64::INFINITY,
            Value::String(text) if text == "-Infinity" => f64::NEG_INFINITY,
            Value::String(_) => f64::NAN,
            number => number.as_f64().unwrap_or_default(),
        }),
        Some("s") => ScriptValue::Text(value[1].as_str().unwrap_or_default().to_owned()),
        Some("a") => ScriptValue::List(value[1].as_array().into_iter().flatten().map(unpack).collect()),
        Some("j") => ScriptValue::Object { id: value[1].as_u64().unwrap_or_default(), methods: Vec::new() },
        Some("o") => ScriptValue::Other,
        _ => ScriptValue::Undefined,
    }
}

/// Makes what `objects.js` unpacks.
pub fn pack(value: &ScriptValue) -> Value {
    match value {
        ScriptValue::Undefined | ScriptValue::Other => json!(["u"]),
        ScriptValue::Null => json!(["z"]),
        ScriptValue::Bool(b) => json!(["b", b]),
        ScriptValue::Number(n) if n.is_nan() => json!(["n", "NaN"]),
        ScriptValue::Number(n) if n.is_infinite() => {
            json!(["n", if *n > 0.0 { "Infinity" } else { "-Infinity" }])
        }
        ScriptValue::Number(n) => json!(["n", n]),
        ScriptValue::Text(text) => json!(["s", text]),
        ScriptValue::List(list) => json!(["a", list.iter().map(pack).collect::<Vec<_>>()]),
        ScriptValue::Object { id, methods } => json!(["j", id, methods]),
    }
}

/// The JSON that `WebView.evaluateJavascript` gives: whole numbers without a point, and no `<` in texts.
pub fn as_result(value: &Value) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn write(value: &Value, out: &mut String) {
    match value {
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 2_147_483_648.0 => out.push_str(&(f as i64).to_string()),
            _ => out.push_str(&n.to_string()),
        },
        Value::String(text) => write_text(text, out),
        Value::Array(list) => {
            out.push('[');
            for (i, item) in list.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            // Android sorts the names.
            let mut names: Vec<&String> = map.keys().collect();
            names.sort();
            out.push('{');
            for (i, name) in names.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_text(name, out);
                out.push(':');
                write(&map[name], out);
            }
            out.push('}');
        }
        simple => out.push_str(&simple.to_string()),
    }
}

fn write_text(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '<' => out.push_str("\\u003C"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_look_as_on_a_phone() {
        let value = json!({ "b": [1, 2.0, 2.5, null, true], "a": "<html>\n\"\u{1}" });
        assert_eq!(as_result(&value), r#"{"a":"\u003Chtml>\n\"\u0001","b":[1,2,2.5,null,true]}"#);
    }

    #[test]
    fn values_come_back() {
        let all = [
            ScriptValue::Undefined,
            ScriptValue::Null,
            ScriptValue::Number(f64::NEG_INFINITY),
            ScriptValue::List(vec![ScriptValue::Text("a".into()), ScriptValue::Bool(true)]),
            ScriptValue::Object { id: 7, methods: Vec::new() },
        ];
        for value in all {
            assert_eq!(unpack(&pack(&value)), value);
        }
        assert!(matches!(unpack(&json!(["n", "NaN"])), ScriptValue::Number(n) if n.is_nan()));
    }
}
