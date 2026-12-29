//! Words of the shader language.

use super::CompileError;

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Name(String),
    Float(f32),
    Int(i32),
    /// An operator or a bracket.
    Mark(&'static str),
    End,
}

/// Longest first, so that `<=` is not read as `<`.
const MARKS: [&str; 41] = [
    "<<=", ">>=", "&&=", "||=", "^^=", "++", "--", "+=", "-=", "*=", "/=", "%=", "==", "!=", "<=", ">=",
    "&&", "||", "^^", "(", ")", "{", "}", "[", "]", "+", "-", "*", "/", "%", "<", ">", "=", "!", "?", ":",
    ";", ",", ".", "~", "&",
];

/// The tokens of a text, each with its line.
pub fn tokens(text: &str) -> Result<Vec<(Token, u32)>, CompileError> {
    let s = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    let mut line_start = true;
    while i < s.len() {
        let c = s[i];
        if c == b'\n' {
            line += 1;
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'#' && line_start {
            while i < s.len() && s[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        line_start = false;
        if s[i..].starts_with(b"//") {
            while i < s.len() && s[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if s[i..].starts_with(b"/*") {
            let end = s[i + 2..].windows(2).position(|w| w == b"*/");
            let Some(end) = end else { return Err(CompileError::new(line, "comment without an end")) };
            line += s[i..i + 2 + end].iter().filter(|c| **c == b'\n').count() as u32;
            i += end + 4;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < s.len() && (s[i].is_ascii_alphanumeric() || s[i] == b'_') {
                i += 1;
            }
            out.push((Token::Name(text[start..i].to_owned()), line));
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && s.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let (token, n) = number(&text[i..]);
            let token = token.ok_or_else(|| CompileError::new(line, "number that cannot be read"))?;
            // A swizzle such as `.xy01` or `.1` after a value is handled by the parser from the text.
            out.push((token, line));
            i += n;
            continue;
        }
        let Some(m) = MARKS.iter().find(|m| s[i..].starts_with(m.as_bytes())) else {
            let c = text[i..].chars().next().unwrap_or(' ');
            return Err(CompileError::new(line, format!("unexpected character '{c}'")));
        };
        out.push((Token::Mark(m), line));
        i += m.len();
        if *m == "."
            && let Some(n) = swizzle_with_digits(&s[i..])
        {
            out.push((Token::Name(text[i..i + n].to_owned()), line));
            i += n;
        }
    }
    out.push((Token::End, line));
    Ok(out)
}

/// `color.rgb1` and `p.0y` name constants with digits. Letters alone are read as a name.
fn swizzle_with_digits(s: &[u8]) -> Option<usize> {
    let n = s.iter().take_while(|c| c.is_ascii_alphanumeric()).count();
    let word = &s[..n];
    let ok = (1..=4).contains(&n)
        && word.iter().any(|c| matches!(c, b'0' | b'1'))
        && word.iter().all(|c| b"xyzwrgbastpqLTRB01".contains(c));
    ok.then_some(n)
}

fn number(text: &str) -> (Option<Token>, usize) {
    let s = text.as_bytes();
    if s.starts_with(b"0x") || s.starts_with(b"0X") {
        let n = s[2..].iter().take_while(|c| c.is_ascii_hexdigit()).count() + 2;
        let v = u32::from_str_radix(&text[2..n], 16).ok();
        return (v.map(|v| Token::Int(v as i32)), n);
    }
    let mut i = 0;
    let digits = |i: &mut usize| {
        while s.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
    };
    digits(&mut i);
    let mut float = false;
    if s.get(i) == Some(&b'.') {
        float = true;
        i += 1;
        digits(&mut i);
    }
    if matches!(s.get(i), Some(b'e' | b'E')) {
        float = true;
        i += 1;
        if matches!(s.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        digits(&mut i);
    }
    let word = &text[..i];
    let mut n = i;
    if matches!(s.get(i), Some(b'f' | b'F' | b'h' | b'H')) {
        n += 1;
        float = true;
    } else if matches!(s.get(i), Some(b'u' | b'U')) {
        n += 1;
    }
    let token = if float {
        word.parse().ok().map(Token::Float)
    } else {
        // An integer that is too large is a float in practice.
        word.parse().map(Token::Int).or_else(|_| word.parse().map(Token::Float)).ok()
    };
    (token, n)
}
