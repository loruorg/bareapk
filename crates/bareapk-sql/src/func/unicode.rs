//! `LIKE`, `upper` and `lower` that know the letters of all languages.

use super::{Context, Functions};
use crate::error::{Error, Result};
use crate::value::Value;

/// One form for all cases of a letter.
fn fold(c: char) -> char {
    let single = |mut all: std::char::ToUppercase| all.next().filter(|_| all.next().is_none());
    let upper = if c.is_ascii() { c.to_ascii_uppercase() } else { single(c.to_uppercase()).unwrap_or(c) };
    let mut lower = upper.to_lowercase();
    lower.next().filter(|_| lower.next().is_none()).unwrap_or(c)
}

fn like(pattern: &[char], text: &[char], escape: Option<char>) -> bool {
    let (mut p, mut t) = (0, 0);
    // Where the last `%` was, and the first character that it does not cover yet.
    let mut any: Option<(usize, usize)> = None;
    loop {
        let sign = pattern.get(p).copied();
        let (fits, width) = match sign {
            Some(c) if Some(c) == escape => {
                let literal = pattern.get(p + 1);
                (t < text.len() && literal.is_some_and(|l| fold(*l) == fold(text[t])), 2)
            }
            Some('%') => {
                p += 1;
                any = Some((p, t));
                continue;
            }
            Some('_') => (t < text.len(), 1),
            Some(c) => (t < text.len() && fold(c) == fold(text[t]), 1),
            None if t == text.len() => return true,
            None => (false, 0),
        };
        if fits {
            (p, t) = (p + width, t + 1);
            continue;
        }
        let Some((after, start)) = any.filter(|(_, start)| *start < text.len()) else { return false };
        any = Some((after, start + 1));
        (p, t) = (after, start + 1);
    }
}

fn like_call(_: &mut Context<'_>, args: &[Value]) -> Result<Value> {
    if args.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    let chars = |v: &Value| v.to_text().text().chars().collect::<Vec<char>>();
    let escape = match args.get(2).map(chars).as_deref() {
        None => None,
        Some([one]) => Some(*one),
        Some(_) => return Err(Error::sql("ESCAPE expression must be a single character")),
    };
    let pattern = chars(&args[0]);
    if pattern.len() > 50_000 {
        return Err(Error::sql("LIKE or GLOB pattern too complex"));
    }
    Ok(like(&pattern, &chars(&args[1]), escape).into())
}

/// Puts the functions in the place of those that know only ASCII. An index cannot be used for `LIKE` any more.
pub(crate) fn register(f: &mut Functions) {
    f.scalar("like", (2, 3), like_call);
    f.without_index("like");
    f.scalar("upper", (1, 1), |_, a| {
        Ok(if a[0].is_null() { Value::Null } else { a[0].to_text().text().to_uppercase().into() })
    });
    f.scalar("lower", (1, 1), |_, a| {
        Ok(if a[0].is_null() { Value::Null } else { a[0].to_text().text().to_lowercase().into() })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_of_all_languages_are_equal_in_both_cases() {
        let like = |p: &str, t: &str| {
            let chars = |s: &str| s.chars().collect::<Vec<_>>();
            like(&chars(p), &chars(t), Some('\\'))
        };
        assert!(like("%ПРИВЕТ%", "ну привет, мир") && like("ä_Ü", "ÄXü") && like("σ", "ς") && like("", ""));
        assert!(
            like("%a%b%", "xxaxxbxx")
                && like("100\\%", "100%")
                && !like("100\\%", "1000")
                && !like("a_", "a")
        );
        assert!(!like("%a%b", "ab c") && like("%%", "x") && like("straße", "STRAßE"));
    }
}
