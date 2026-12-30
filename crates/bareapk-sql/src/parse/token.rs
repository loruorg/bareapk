//! Cuts SQL text into words, names, numbers and signs.

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A name or a keyword.
    Word,
    /// A name in `"`, `` ` `` or `[`.
    Quoted,
    /// Text in `'`.
    Text,
    /// `x'00'`
    Blob,
    Integer,
    Real,
    /// `?`, `?1`, `:a`, `@a`, `$a`
    Param,
    Sign,
    End,
}

/// A token and its place in the SQL text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

fn is_word_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn is_word(c: u8) -> bool {
    is_word_start(c) || c.is_ascii_digit() || c == b'$'
}

/// The next token from a place on.
pub(crate) fn next(sql: &str, mut at: usize) -> Result<Token> {
    let s = sql.as_bytes();
    let peek = |i: usize| s.get(i).copied().unwrap_or(0);
    loop {
        match peek(at) {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0c => at += 1,
            b'-' if peek(at + 1) == b'-' => {
                while at < s.len() && s[at] != b'\n' {
                    at += 1;
                }
            }
            b'/' if peek(at + 1) == b'*' => {
                at = sql[at + 2..].find("*/").map_or(s.len(), |i| at + i + 4);
            }
            _ => break,
        }
    }
    let start = at;
    let done = |kind, end| Ok(Token { kind, start, end });
    // Text after a zero byte does not count, as in C.
    if at >= s.len() || s[at] == 0 {
        return done(Kind::End, at);
    }
    let bad = |end: usize| {
        let mut end = end.min(s.len());
        while !sql.is_char_boundary(end) {
            end += 1;
        }
        Err(Error::sql(format!("unrecognized token: \"{}\"", &sql[start..end])))
    };
    match s[at] {
        quote @ (b'\'' | b'"' | b'`') => {
            at += 1;
            loop {
                match s.get(at) {
                    None => return bad(at),
                    Some(c) if *c == quote && peek(at + 1) == quote => at += 2,
                    Some(c) if *c == quote => break,
                    Some(_) => at += 1,
                }
            }
            done(if quote == b'\'' { Kind::Text } else { Kind::Quoted }, at + 1)
        }
        b'[' => match sql[at..].find(']') {
            Some(i) => done(Kind::Quoted, at + i + 1),
            None => bad(s.len()),
        },
        b'x' | b'X' if peek(at + 1) == b'\'' => {
            let digits = s[at + 2..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
            let end = at + 2 + digits;
            if peek(end) != b'\'' || digits % 2 == 1 {
                let rest = s[end..].iter().position(|c| *c == b'\'').map_or(s.len(), |i| end + i + 1);
                return bad(rest);
            }
            done(Kind::Blob, end + 1)
        }
        c if is_word_start(c) => {
            while at < s.len() && is_word(s[at]) {
                at += 1;
            }
            done(Kind::Word, at)
        }
        c if c.is_ascii_digit() || c == b'.' && peek(at + 1).is_ascii_digit() => {
            number(s, start).or_else(bad)
        }
        b'?' => {
            at += 1;
            while peek(at).is_ascii_digit() {
                at += 1;
            }
            done(Kind::Param, at)
        }
        b':' | b'@' | b'$' | b'#' => {
            at += 1;
            let mut len = 0;
            while at < s.len() {
                if is_word(s[at]) {
                    len += 1;
                } else if s[at] == b':' && peek(at + 1) == b':' && s[start] == b'$' {
                    at += 1;
                } else {
                    break;
                }
                at += 1;
            }
            if len == 0 || s[start] == b'#' { bad(at) } else { done(Kind::Param, at) }
        }
        _ => {
            let three = &s[at..s.len().min(at + 3)];
            let len = if three == b"->>" {
                3
            } else if three.len() > 1
                && matches!(
                    &three[..2],
                    b"||" | b"<=" | b">=" | b"<>" | b"!=" | b"==" | b"<<" | b">>" | b"->"
                )
            {
                2
            } else if b"+-*/%(),.;<>=&|~".contains(&s[at]) {
                1
            } else {
                return bad(at + 1);
            };
            done(Kind::Sign, at + len)
        }
    }
}

/// Reads a number. An error has the place where the wrong token ends.
fn number(s: &[u8], start: usize) -> std::result::Result<Token, usize> {
    let mut at = start;
    let mut kind = Kind::Integer;
    let digits = |at: &mut usize, ok: fn(&u8) -> bool| {
        while s.get(*at).is_some_and(ok) || s.get(*at) == Some(&b'_') && s.get(*at + 1).is_some_and(ok) {
            *at += 1;
        }
    };
    if s[at] == b'0'
        && matches!(s.get(at + 1), Some(b'x' | b'X'))
        && s.get(at + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        at += 2;
        digits(&mut at, u8::is_ascii_hexdigit);
    } else {
        digits(&mut at, u8::is_ascii_digit);
        if s.get(at) == Some(&b'.') {
            kind = Kind::Real;
            at += 1;
            digits(&mut at, u8::is_ascii_digit);
        }
        if matches!(s.get(at), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(s.get(at + 1), Some(b'+' | b'-')));
            if s.get(at + 1 + sign).is_some_and(u8::is_ascii_digit) {
                kind = Kind::Real;
                at += 1 + sign;
                digits(&mut at, u8::is_ascii_digit);
            }
        }
    }
    if s.get(at).is_some_and(|c| is_word(*c)) {
        while s.get(at).is_some_and(|c| is_word(*c)) {
            at += 1;
        }
        return Err(at);
    }
    Ok(Token { kind, start, end: at })
}

/// The content of a token in quotes.
pub(crate) fn unquote(text: &str) -> String {
    let mut chars = text.chars();
    let quote = match chars.next() {
        Some('[') => return text[1..text.len() - 1].to_owned(),
        Some(q @ ('\'' | '"' | '`')) => q,
        _ => return text.to_owned(),
    };
    let inner = &text[1..text.len() - 1];
    let double: String = [quote, quote].iter().collect();
    if inner.contains(&double) { inner.replace(&double, &quote.to_string()) } else { inner.to_owned() }
}

/// Keywords that cannot be names without quotes.
const RESERVED: [&str; 58] = [
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "AS",
    "AUTOINCREMENT",
    "BETWEEN",
    "CASE",
    "CHECK",
    "COLLATE",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "DEFAULT",
    "DEFERRABLE",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FOREIGN",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INDEX",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LIMIT",
    "NOT",
    "NOTHING",
    "NOTNULL",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "PRIMARY",
    "REFERENCES",
    "RETURNING",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "TO",
    "TRANSACTION",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
];

const JOIN_WORDS: [&str; 7] = ["CROSS", "FULL", "INNER", "LEFT", "NATURAL", "OUTER", "RIGHT"];

pub(crate) fn is_reserved(word: &str) -> bool {
    word.len() <= 13 && RESERVED.iter().any(|r| r.eq_ignore_ascii_case(word))
}

/// Words that start a join. They can be names, but no alias without `AS`.
pub(crate) fn is_join_word(word: &str) -> bool {
    word.len() <= 7 && JOIN_WORDS.iter().any(|r| r.eq_ignore_ascii_case(word))
}

/// Puts a name in quotes if SQL needs them.
pub(crate) fn quote_name(name: &str) -> String {
    let plain = name.bytes().next().is_some_and(is_word_start) && name.bytes().all(is_word);
    if plain && !is_reserved(name) && !is_join_word(name) {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}
