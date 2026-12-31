//! Finds people by what somebody types: words of names and of all that is known of a person, and numbers.

use bareapk_sql::{Value, words};

use super::super::rows::Condition;

/// Stands before a line with a phone number, which a result shows as a whole.
pub(super) const NUMBER: char = '\u{1}';

/// So many words of a text stand in a result.
const SHOWN: usize = 5;

/// Digits of a phone number as a phone dials them: `1-800-FLOWERS` has eleven.
pub(super) fn digits(number: &str) -> String {
    let digit = |c: char| match c.to_ascii_lowercase() {
        c @ '0'..='9' => Some(c),
        'a'..='c' => Some('2'),
        'd'..='f' => Some('3'),
        'g'..='i' => Some('4'),
        'j'..='l' => Some('5'),
        'm'..='o' => Some('6'),
        'p'..='s' => Some('7'),
        't'..='v' => Some('8'),
        'w'..='z' => Some('9'),
        c => c.to_digit(10).and_then(|d| char::from_digit(d, 10)),
    };
    // What comes after these signs is dialled later.
    number.chars().take_while(|c| !matches!(c, ',' | ';')).filter_map(digit).collect()
}

/// If a text can only be a phone number or its start.
pub(super) fn is_number(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+' | '/'))
}

/// The end of a number that has its last digits, by which the table can be asked.
pub(super) fn tail(digits: &str) -> Option<&str> {
    const COMPARED: usize = 7;
    digits.get(digits.len().checked_sub(COMPARED)?..)
}

/// If two numbers reach the same phone. One can have the code of its country, and the other the zero in its place.
pub(super) fn is_same(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let short = |n: &str| tail(n).is_none();
    if short(a) || short(b) {
        // Short numbers are special ones.
        return false;
    }
    let own = |n: &str| -> String {
        // In some countries the zero is an eight.
        let n = if n.len() == 11 { n.strip_prefix('8').unwrap_or(n) } else { n };
        n.trim_start_matches('0').to_owned()
    };
    let (a, b) = (own(a), own(b));
    a.ends_with(&b) || b.ends_with(&a)
}

/// Words with a blank before and after each, as the tables have them.
pub(super) fn as_words(text: &str) -> String {
    let mut out = String::from(" ");
    for word in words(text) {
        out += &word.text;
        out.push(' ');
    }
    out
}

/// People with words that begin with those of `text`. `column` has them as [`as_words`] writes them. None when there is
/// nothing to look for.
pub(super) fn people(column: &str, text: &str) -> Option<Condition> {
    let mut values: Vec<Value> =
        words(text).iter().map(|w| Value::from(format!("% {}%", w.text).as_str())).collect();
    if values.is_empty() {
        return None;
    }
    let like = format!("{column} LIKE ?");
    let mut sql = vec![like.as_str(); values.len()].join(" AND ");
    if is_number(text) {
        // The number can be written in groups of other sizes.
        sql = format!("({sql}) OR {like}");
        values.push(Value::from(format!("% {}%", digits(text)).as_str()));
    }
    Some(Condition::new(sql, values))
}

/// If each word of `asked` begins a word of a name.
fn is_in_name(name: &str, asked: &[String]) -> bool {
    let name = words(name);
    asked.iter().all(|a| name.iter().any(|w| w.text.starts_with(a.as_str())))
}

/// The part of what is known of a person that shows why a search has found it, with the found words in brackets. None when
/// the name shows it. The caller marks one word itself if it `is_plain`.
pub(super) fn snippet(name: &str, content: &str, text: &str, is_plain: bool) -> Option<String> {
    let asked: Vec<String> = words(text).into_iter().map(|w| w.text).collect();
    if asked.is_empty() || is_in_name(name, &asked) {
        return None;
    }
    let is_plain = is_plain && asked.len() == 1;
    let lines: Vec<&str> = content.lines().collect();
    if is_number(text) {
        let start = digits(text);
        let fits = |line: &&&str| line.starts_with(NUMBER) && has_digits(line, &start);
        if let Some(line) = lines.iter().find(fits) {
            let line = line.trim_start_matches(NUMBER);
            return Some(if is_plain { line.to_owned() } else { format!("[{line}]") });
        }
    }
    let all: Vec<_> = lines
        .iter()
        .enumerate()
        .flat_map(|(at, line)| words(line).into_iter().map(move |word| (at, word)))
        .map(|(at, word)| {
            let is_found = asked.iter().any(|a| word.text.starts_with(a.as_str()));
            (at, word, is_found)
        })
        .collect();
    // The part with most of the words that were found.
    let ends_at = |from: usize| (from + SHOWN).min(all.len());
    let count = |from: usize| all[from..ends_at(from)].iter().filter(|w| w.2).count();
    let first =
        (0..all.len()).filter(|at| all[*at].2).max_by_key(|at| (count(*at), std::cmp::Reverse(*at)))?;
    let last = (first..ends_at(first)).rev().find(|at| all[*at].2)?;
    // They stand in its middle.
    let before = (SHOWN - (last - first + 1)).div_ceil(2);
    let from = first.saturating_sub(before).min(all.len().saturating_sub(SHOWN));
    let to = ends_at(from);
    let at = all[first].0;
    let line = lines[at].trim_start_matches(NUMBER);
    if is_plain {
        return Some(line.to_owned());
    }
    let shift = lines[at].len() - line.len();
    let here: Vec<usize> = (from..to).filter(|i| all[*i].0 == at).collect();
    let (start, end) = (*here.first()?, *here.last()?);
    let mut out = String::new();
    if start > 0 && start == from {
        out.push('…');
    }
    let mut done =
        if start == from && start > 0 && all[start - 1].0 == at { all[start].1.start } else { shift };
    for i in start..=end {
        let (_, word, is_found) = &all[i];
        out += &lines[at][done..word.start];
        let text = &lines[at][word.start..word.end];
        out += &if *is_found { format!("[{text}]") } else { text.to_owned() };
        done = word.end;
    }
    if end + 1 < all.len() && end + 1 == to {
        out.push('…');
    } else {
        out += &lines[at][done..];
    }
    Some(out)
}

/// If a number, or one of its groups, begins with some digits.
fn has_digits(line: &str, start: &str) -> bool {
    digits(line).starts_with(start) || words(line).iter().any(|w| w.text.starts_with(start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_numbers() {
        assert_eq!(digits("+49 (30) 123-4567"), "49301234567");
        assert_eq!((digits("1-800-GOOG-411").as_str(), digits("030 1,,5").as_str()), ("18004664411", "0301"));
        let same = |a: &str, b: &str| is_same(&digits(a), &digits(b));
        assert!(same("+49 30 1234567", "030 1234567") && same("0049 30 1234567", "+49 30 1234567"));
        assert!(same("+7 912 345 67 89", "8 912 345 67 89") && same("110", "110"));
        assert!(!same("1111222333444", "2111222333444") && !same("110", "0110"));
        assert!(is_number("(030) 12") && !is_number("ada 1") && !is_number("+"));
    }

    #[test]
    fn asks_for_words() {
        let one = people("words", "Zoë K").unwrap();
        assert_eq!(one.sql, "words LIKE ? AND words LIKE ?");
        assert_eq!(one.values, ["% zoe%", "% k%"].map(Value::from));
        let number = people("words", "(030) 1").unwrap();
        assert_eq!(number.sql, "(words LIKE ? AND words LIKE ?) OR words LIKE ?");
        assert_eq!(number.values[2], Value::from("% 0301%"));
        assert!(people("words", " -%").is_none());
        assert_eq!(as_words("Kay, Zoë"), " kay zoe ");
    }

    #[test]
    fn shows_why_somebody_was_found() {
        let farmer = "eggs@farmers.org\n\u{1}123-456-7890";
        let john = "123 Main Street Unit 3113\nThe lazy dog jumps over the quick brown fox.";
        let of = |content: &str, text: &str| snippet("John Doe", content, text, false).unwrap_or_default();
        assert_eq!(of(farmer, "farm"), "eggs@[farmers].org");
        assert_eq!(of(farmer, "123"), "[123-456-7890]");
        assert_eq!(of(farmer, "1234"), "[123-456-7890]");
        assert_eq!(of(john, "street"), "123 Main [Street] Unit 3113…");
        assert_eq!(of(john, "123"), "[123] Main Street Unit 3113…");
        assert_eq!(of(john, "over"), "…dog jumps [over] the quick…");
        assert_eq!(of(john, "jumps over"), "…lazy dog [jumps] [over] the…");
        assert_eq!(of(john, "fox"), "…over the quick brown [fox].");
        assert_eq!(of(john, "doe"), "");
        assert_eq!(snippet("", farmer, "farm", true).as_deref(), Some("eggs@farmers.org"));
        assert_eq!(snippet("", john, "jumps over", true).as_deref(), Some("…lazy dog [jumps] [over] the…"));
    }
}
