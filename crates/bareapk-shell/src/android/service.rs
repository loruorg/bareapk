//! `service`: names the services of the system and calls them by number, as tests and scripts do.

use std::fmt::Write;

use crate::device::CallValue;
use crate::io::Done;
use crate::run::Env;

const USAGE: &str = "Usage: service [-h|-?]
       service list
       service check SERVICE
       service call SERVICE CODE [i32 N | i64 N | f N | d N | s16 STR | null ] ...
Options:
   i32: Write the 32-bit integer N into the send parcel.
   i64: Write the 64-bit integer N into the send parcel.
     f: Write the 32-bit single-precision number N into the send parcel.
     d: Write the 64-bit double-precision number N into the send parcel.
   s16: Write the UTF-16 string STR into the send parcel.
  null: Write a null binder into the send parcel.
";
const IN_LINE: usize = 16;

pub(super) fn service(env: &mut Env, arguments: &[String]) -> Done {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let wrong = |env: &Env, why: &str| {
        env.complain(format!("service: {why}"));
        env.print(USAGE).map(|()| 10)
    };
    match words[..] {
        [] | ["-h" | "-?", ..] => env.print(USAGE).map(|()| 0),
        ["list", ..] => {
            // Only the command line may see the list. An app can ask for one name.
            let all =
                if env.user.uid < bareapk_os::FIRST_APP { env.device.system_services() } else { Vec::new() };
            let mut out = format!("Found {} services:\n", all.len());
            for (at, (name, interface)) in all.iter().enumerate() {
                let _ = writeln!(out, "{at}\t{name}: [{interface}]");
            }
            env.print(out).map(|()| 0)
        }
        ["check", name, ..] => {
            let is_there = env.device.system_services().iter().any(|(known, _)| known == name);
            env.print(format!("Service {name}: {}\n", if is_there { "found" } else { "not found" }))
                .map(|()| 0)
        }
        ["check"] => wrong(env, "No service specified for check"),
        ["call"] => wrong(env, "No service specified for call"),
        ["call", _] => wrong(env, "No code specified for call"),
        ["call", name, code, ref rest @ ..] => {
            let values = match values(rest) {
                Ok(values) => values,
                Err(why) => return wrong(env, &why),
            };
            match env.device.call_service(name, whole(code) as i32, values) {
                Ok(Some(answer)) => env.print(format!("Result: Parcel({})\n", dump(&answer))).map(|()| 0),
                Ok(None) => env.fail(10, format!("service: Service {name} does not exist")),
                Err(why) => env.fail(1, format!("service: {why}")),
            }
        }
        [other, ..] => wrong(env, &format!("Unknown command {other}")),
    }
}

/// The number at the start of a text, as C reads it. A text without one is 0.
fn whole(text: &str) -> i64 {
    let text = text.trim_start();
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let value: i64 = digits[..end].parse().unwrap_or(0);
    if text.starts_with('-') { -value } else { value }
}

fn values(words: &[&str]) -> Result<Vec<CallValue>, String> {
    let (mut out, mut words) = (Vec::new(), words.iter().copied());
    while let Some(kind) = words.next() {
        let mut next = |what: &str| words.next().ok_or_else(|| format!("no {what} supplied for '{kind}'"));
        let number = |text: &str| text.parse::<f64>().unwrap_or(0.0);
        out.push(match kind {
            "i32" => CallValue::Int(whole(next("integer")?) as i32),
            "i64" => CallValue::Long(whole(next("integer")?)),
            "f" => CallValue::Float(number(next("number")?) as f32),
            "d" => CallValue::Double(number(next("number")?)),
            "s16" => CallValue::Text(next("string")?.to_owned()),
            "null" => CallValue::Null,
            "fd" | "afd" | "nfd" => {
                return Err(format!("this device takes no files, so '{kind}' does not work"));
            }
            _ => return Err(format!("unknown option {kind}")),
        });
    }
    Ok(out)
}

/// The bytes of a parcel in the form of Android: words of four bytes, and their letters.
fn dump(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "NULL".to_owned();
    }
    let is_one = bytes.len() <= IN_LINE;
    let mut out = String::from(if is_one { "\t" } else { "\t\n" });
    for (at, line) in bytes.chunks(IN_LINE).enumerate() {
        if !is_one {
            let _ = write!(out, "0x{:08x}: ", at * IN_LINE);
        }
        for place in 0..IN_LINE / 4 {
            let word = line.get(place * 4..).unwrap_or_default();
            let word = &word[..word.len().min(4)];
            out += if place > 0 { " " } else { "" };
            word.iter().rev().for_each(|byte| {
                let _ = write!(out, "{byte:02x}");
            });
            if !is_one {
                out += &"  ".repeat(4 - word.len());
            }
        }
        let letters: String = line
            .iter()
            .map(|byte| if (b' '..127).contains(byte) { char::from(*byte) } else { '.' })
            .collect();
        let _ = match is_one {
            true => write!(out, " '{letters}'"),
            false => write!(out, " '{letters:<IN_LINE$}'"),
        };
        if (at + 1) * IN_LINE < bytes.len() {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parcel_looks_as_on_a_phone() {
        assert_eq!(dump(&[]), "NULL");
        assert_eq!(dump(&[0, 0, 0, 0, 1, 0, 0, 0]), "\t00000000 00000001   '........'");
        let text = [0, 0, 0, 0, 3, 0, 0, 0, b'a', 0, b'b', 0, b'c', 0, 0, 0, 9, 0, 0, 0];
        let wanted = "\t\n0x00000000: 00000000 00000003 00620061 00000063 '........a.b.c...'\n\
                      0x00000010: 00000009                            '....            '";
        assert_eq!(dump(&text), wanted);
    }

    #[test]
    fn values_have_their_type_before_them() {
        let words = ["i32", "7x", "s16", "a b", "null", "f", "1.5", "i64", "-3"];
        let wanted = [
            CallValue::Int(7),
            CallValue::Text("a b".into()),
            CallValue::Null,
            CallValue::Float(1.5),
            CallValue::Long(-3),
        ];
        assert_eq!(values(&words).unwrap(), wanted);
        assert_eq!(values(&["i32"]).unwrap_err(), "no integer supplied for 'i32'");
        assert_eq!(values(&["i8", "1"]).unwrap_err(), "unknown option i8");
    }
}
