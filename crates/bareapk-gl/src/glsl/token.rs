//! Splits GLSL text into tokens.

use std::sync::Arc;

use super::Failure;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Name(Arc<str>),
    Int(i32),
    Uint(u32),
    Float(f32),
    /// An operator or a bracket.
    Op(&'static str),
    /// A byte that no shader may contain, or a malformed number. It is an error only when it is used.
    Bad(Arc<str>),
    End,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    pub line: u32,
    /// There is a space or a comment before it. A macro has arguments only without one.
    pub spaced: bool,
    /// Names of macros that this token came from. They do not expand again.
    pub hidden: Vec<Arc<str>>,
}

impl Token {
    pub fn new(kind: Kind, line: u32) -> Self {
        Self { kind, line, spaced: true, hidden: Vec::new() }
    }

    pub fn is(&self, op: &str) -> bool {
        matches!(&self.kind, Kind::Op(own) if *own == op)
    }

    pub fn name(&self) -> Option<&Arc<str>> {
        if let Kind::Name(name) = &self.kind { Some(name) } else { None }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name(name) => write!(f, "'{name}'"),
            Self::Int(v) => write!(f, "'{v}'"),
            Self::Uint(v) => write!(f, "'{v}u'"),
            Self::Float(v) => write!(f, "'{v:?}'"),
            Self::Op(op) => write!(f, "'{op}'"),
            Self::Bad(text) => write!(f, "'{text}'"),
            Self::End => f.write_str("the end of the text"),
        }
    }
}

/// The longest first.
const OPERATORS: [&str; 38] = [
    "<<=", ">>=", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=", "/=",
    "%=", "&=", "^=", "|=", "##", "=", "!", "-", "~", "+", "*", "/", "%", "<", ">", "|", "^", "&", "?", "#",
    "\\",
];

/// Lines with their tokens. Comments are gone, and a backslash at the end joins two lines.
pub fn lines(text: &str) -> Result<Vec<(u32, Vec<Token>)>, Failure> {
    if text.contains('\\') {
        // A word can go on in the next line, so the lines are put together first.
        let clean = without_comments(text)?;
        return Ok(clean.into_iter().map(|(line, text)| (line, tokens(&text, line))).collect());
    }
    let bytes = text.as_bytes();
    let (mut out, mut own) = (Vec::new(), Vec::new());
    // The line of this place, and the one where the text of `own` started. A comment can lie between them.
    let (mut line, mut start, mut at, mut spaced) = (1, 1, 0, true);
    while at < bytes.len() {
        match (bytes[at], bytes.get(at + 1)) {
            (b'\n' | b'\r', next) => {
                at += if bytes[at] == b'\r' && next == Some(&b'\n') { 2 } else { 1 };
                line += 1;
                out.push((start, std::mem::take(&mut own)));
                (start, spaced) = (line, true);
            }
            (b'/', Some(b'/')) => at += to_line_end(&bytes[at..]),
            (b'/', Some(b'*')) => {
                let inside = &bytes[at + 2..];
                let Some(len) = inside.windows(2).position(|w| w == b"*/") else {
                    return Err(Failure::new(line, "a comment has no end"));
                };
                line += inside[..len].iter().filter(|b| **b == b'\n').count() as u32;
                (at, spaced) = (at + len + 4, true);
            }
            (b, _) if is_space(b) => (at, spaced) = (at + 1, true),
            _ => {
                let (kind, len) = token(text, at);
                own.push(Token { kind, line: start, spaced, hidden: Vec::new() });
                (at, spaced) = (at + len, false);
            }
        }
    }
    out.push((start, own));
    Ok(out)
}

fn to_line_end(bytes: &[u8]) -> usize {
    bytes.iter().position(|b| matches!(b, b'\n' | b'\r')).unwrap_or(bytes.len())
}

fn is_space(b: u8) -> bool {
    b.is_ascii_whitespace() || b == 0x0b
}

fn without_comments(text: &str) -> Result<Vec<(u32, String)>, Failure> {
    let bytes = text.as_bytes();
    let (mut out, mut current) = (Vec::new(), Vec::new());
    let (mut line, mut start, mut at) = (1, 1, 0);
    let mut end_line = |current: &mut Vec<u8>, start: u32| {
        out.push((start, String::from_utf8_lossy(&std::mem::take(current)).into_owned()));
    };
    while at < bytes.len() {
        let rest = &bytes[at..];
        let new_line = |b: &[u8]| match b {
            [b'\r', b'\n', ..] => 2,
            [b'\n' | b'\r', ..] => 1,
            _ => 0,
        };
        if rest.starts_with(b"//") {
            while at < bytes.len() && new_line(&bytes[at..]) == 0 {
                let joined = if bytes[at] == b'\\' { new_line(&bytes[at + 1..]) } else { 0 };
                line += u32::from(joined > 0);
                at += 1 + joined;
            }
            current.push(b' ');
        } else if rest.starts_with(b"/*") {
            let Some(len) = rest[2..].windows(2).position(|w| w == b"*/") else {
                return Err(Failure::new(line, "a comment has no end"));
            };
            line += rest[..len + 2].iter().filter(|b| **b == b'\n').count() as u32;
            at += len + 4;
            current.push(b' ');
        } else if rest[0] == b'\\' && new_line(&rest[1..]) > 0 {
            at += 1 + new_line(&rest[1..]);
            line += 1;
        } else if new_line(rest) > 0 {
            at += new_line(rest);
            line += 1;
            end_line(&mut current, start);
            start = line;
        } else {
            current.push(rest[0]);
            at += 1;
        }
    }
    end_line(&mut current, start);
    Ok(out)
}

fn tokens(text: &str, line: u32) -> Vec<Token> {
    let (mut out, mut at, mut spaced) = (Vec::new(), 0, true);
    while let Some(b) = text.as_bytes().get(at) {
        if is_space(*b) {
            (at, spaced) = (at + 1, true);
            continue;
        }
        let (kind, len) = token(text, at);
        out.push(Token { kind, line, spaced, hidden: Vec::new() });
        (at, spaced) = (at + len, false);
    }
    out
}

/// The token that starts at a byte, and its length.
fn token(text: &str, at: usize) -> (Kind, usize) {
    let bytes = &text.as_bytes()[at..];
    let b = bytes[0];
    if b.is_ascii_alphabetic() || b == b'_' {
        let len = word(bytes);
        return (Kind::Name(text[at..at + len].into()), len);
    }
    if b.is_ascii_digit() || (b == b'.' && bytes.get(1).is_some_and(u8::is_ascii_digit)) {
        let len = number_length(bytes);
        return (number(&text[at..at + len]), len);
    }
    if let Some(op) = operator(bytes) {
        return (Kind::Op(op), op.len());
    }
    let len = text[at..].chars().next().map_or(1, char::len_utf8);
    (Kind::Bad(text[at..at + len].into()), len)
}

fn operator(bytes: &[u8]) -> Option<&'static str> {
    // Most of them have one letter, and no longer one starts with it.
    Some(match bytes[0] {
        b'(' => "(",
        b')' => ")",
        b'[' => "[",
        b']' => "]",
        b'{' => "{",
        b'}' => "}",
        b'.' => ".",
        b',' => ",",
        b';' => ";",
        b':' => ":",
        _ => return OPERATORS.into_iter().find(|op| bytes.starts_with(op.as_bytes())),
    })
}

fn word(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count()
}

/// Digits, letters, points and the sign of an exponent.
fn number_length(bytes: &[u8]) -> usize {
    let hex = bytes.starts_with(b"0x") || bytes.starts_with(b"0X");
    let mut at = 0;
    while let Some(b) = bytes.get(at) {
        let sign = matches!(b, b'+' | b'-') && !hex && at > 0 && matches!(bytes[at - 1], b'e' | b'E');
        if !(b.is_ascii_alphanumeric() || *b == b'.' || *b == b'_' || sign) {
            break;
        }
        at += 1;
    }
    at
}

fn number(text: &str) -> Kind {
    let bad = || Kind::Bad(text.into());
    let lower = text.to_ascii_lowercase();
    let hex = lower.strip_prefix("0x");
    if hex.is_none() && (lower.contains(['.', 'e']) || lower.ends_with('f')) {
        let digits = lower.strip_suffix('f').unwrap_or(&lower);
        // `1f` is no number: a float has a point or an exponent.
        if !digits.contains(['.', 'e']) || !digits.bytes().all(|b| b"0123456789.e+-".contains(&b)) {
            return bad();
        }
        return digits.parse().map_or_else(|_| bad(), Kind::Float);
    }
    let (digits, unsigned) = match lower.strip_suffix('u') {
        Some(rest) => (rest, true),
        None => (lower.as_str(), false),
    };
    let (digits, radix) = match digits.strip_prefix("0x") {
        Some(rest) => (rest, 16),
        None if digits.len() > 1 && digits.starts_with('0') => (&digits[1..], 8),
        None => (digits, 10),
    };
    match u32::from_str_radix(digits, radix) {
        Ok(v) if unsigned => Kind::Uint(v),
        Ok(v) => Kind::Int(v as i32),
        Err(_) => bad(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<Kind> {
        lines(text).unwrap().into_iter().flat_map(|(_, t)| t).map(|t| t.kind).collect()
    }

    #[test]
    fn numbers_have_types() {
        let wanted = [
            Kind::Float(1.0),
            Kind::Float(0.5),
            Kind::Float(200.0),
            Kind::Int(10),
            Kind::Int(8),
            Kind::Uint(255),
            Kind::Int(-1),
            Kind::Float(1.5),
        ];
        assert_eq!(kinds("1. .5 2e+2 10 010 0xffu 0xFFFFFFFF 1.5f"), wanted);
        assert!(matches!(kinds("1f")[0], Kind::Bad(_)));
        assert!(matches!(kinds("09")[0], Kind::Bad(_)));
    }

    #[test]
    fn comments_and_joined_lines_keep_line_numbers() {
        let all = lines("a /* x\ny */ b\n// c \\\nd\ne\\\nf\ng").unwrap();
        let names: Vec<_> = all.iter().flat_map(|(_, t)| t).map(|t| (t.kind.to_string(), t.line)).collect();
        let wanted = [("'a'", 1), ("'b'", 1), ("'ef'", 5), ("'g'", 7)];
        assert_eq!(names, wanted.map(|(n, l)| (n.to_owned(), l)));
        assert!(lines("/* x").is_err());
        assert!(lines("\\\n/* x").is_err());
    }

    #[test]
    fn both_ways_to_read_lines_agree() {
        for text in [
            "",
            "a",
            "a // b\n\n c/**/d /* x\n\ny */ e\r\n#if 1\rf\t+= .5;",
            "é a\n/// \n1.x",
            "//\n/*/ */ a/b",
        ] {
            let quick: Vec<_> =
                lines(text).unwrap().into_iter().map(|(n, t)| (n, format!("{t:?}"))).collect();
            // The place of the backslash has no other text, so it changes nothing.
            let slow = without_comments(text).unwrap();
            let slow: Vec<_> = slow.iter().map(|(n, t)| (*n, format!("{:?}", tokens(t, *n)))).collect();
            assert_eq!(quick, slow, "{text:?}");
        }
    }

    #[test]
    fn long_operators_win() {
        assert_eq!(kinds("a<<=b^^c"), kinds("a <<= b ^^ c"));
        assert_eq!(kinds("a.xyz")[1], Kind::Op("."));
    }
}
