//! Style sheets as lists of rules: the tokens of CSS, blocks, and the conditions of `@media`.

use std::rc::Rc;

use super::select::Selector;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    At(String),
    Hash(String),
    Str(String),
    Url(String),
    Num(f32),
    Percent(f32),
    Dim(f32, String),
    Delim(char),
    Colon,
    Semi,
    Comma,
    Space,
    Curly(Vec<Tok>),
    Square(Vec<Tok>),
    Round(Vec<Tok>),
    Func(String, Vec<Tok>),
}

impl Tok {
    /// The text of a name, in lower case.
    pub fn ident(&self) -> Option<String> {
        match self {
            Tok::Ident(name) => Some(name.to_ascii_lowercase()),
            _ => None,
        }
    }

    pub fn is(&self, name: &str) -> bool {
        matches!(self, Tok::Ident(own) if own.eq_ignore_ascii_case(name))
    }
}

struct Reader {
    text: Vec<char>,
    at: usize,
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()
}

/// Divides a style sheet or a part of one into tokens. Every text has some, so there is no error.
pub fn tokens(text: &str) -> Vec<Tok> {
    let mut reader = Reader { text: text.replace("\r\n", "\n").chars().collect(), at: 0 };
    reader.until(None, 0)
}

impl Reader {
    fn peek(&self, ahead: usize) -> char {
        self.text.get(self.at + ahead).copied().unwrap_or('\0')
    }

    fn starts(&self, text: &str) -> bool {
        text.chars().enumerate().all(|(i, c)| self.peek(i) == c)
    }

    /// Reads up to a closing bracket, which can be missing at the end. Deep nesting is only found in attacks.
    fn until(&mut self, close: Option<char>, depth: usize) -> Vec<Tok> {
        const DEEPEST: usize = 64;
        let mut out = Vec::new();
        while self.at < self.text.len() {
            let c = self.peek(0);
            if Some(c) == close {
                self.at += 1;
                break;
            }
            if self.starts("/*") {
                self.at += 2;
                while self.at < self.text.len() && !self.starts("*/") {
                    self.at += 1;
                }
                self.at += 2;
                continue;
            }
            if self.starts("<!--") || self.starts("-->") {
                self.at += if c == '<' { 4 } else { 3 };
                continue;
            }
            match c {
                c if c.is_ascii_whitespace() => {
                    self.at += 1;
                    if out.last() != Some(&Tok::Space) {
                        out.push(Tok::Space);
                    }
                }
                '"' | '\'' => {
                    self.at += 1;
                    let text = self.string(c);
                    out.push(Tok::Str(text));
                }
                '{' | '[' | '(' => {
                    self.at += 1;
                    if depth >= DEEPEST {
                        continue;
                    }
                    out.push(match c {
                        '{' => Tok::Curly(self.until(Some('}'), depth + 1)),
                        '[' => Tok::Square(self.until(Some(']'), depth + 1)),
                        _ => Tok::Round(self.until(Some(')'), depth + 1)),
                    });
                }
                ':' | ';' | ',' => {
                    self.at += 1;
                    out.push(match c {
                        ':' => Tok::Colon,
                        ';' => Tok::Semi,
                        _ => Tok::Comma,
                    });
                }
                '#' if is_name(self.peek(1)) || self.peek(1) == '\\' => {
                    self.at += 1;
                    let name = self.name();
                    out.push(Tok::Hash(name));
                }
                '@' if is_name(self.peek(1)) => {
                    self.at += 1;
                    let name = self.name();
                    out.push(Tok::At(name.to_ascii_lowercase()));
                }
                _ if self.is_number() => out.push(self.number()),
                _ if self.is_name_here() => {
                    let name = self.name();
                    if self.peek(0) != '(' {
                        out.push(Tok::Ident(name));
                        continue;
                    }
                    self.at += 1;
                    if name.eq_ignore_ascii_case("url")
                        && let Some(url) = self.url()
                    {
                        out.push(Tok::Url(url));
                    } else if depth < DEEPEST {
                        let inner = self.until(Some(')'), depth + 1);
                        out.push(match (name.eq_ignore_ascii_case("url"), trim(&inner)) {
                            (true, [Tok::Str(url), ..]) => Tok::Url(url.clone()),
                            _ => Tok::Func(name.to_ascii_lowercase(), inner),
                        });
                    }
                }
                c => {
                    self.at += 1;
                    out.push(Tok::Delim(c));
                }
            }
        }
        out
    }

    fn escape(&mut self) -> Option<char> {
        // After the backslash.
        let mut digits = String::new();
        while digits.len() < 6 && self.peek(0).is_ascii_hexdigit() {
            digits.push(self.peek(0));
            self.at += 1;
        }
        if digits.is_empty() {
            let c = self.peek(0);
            self.at += 1;
            return (c != '\n').then_some(c);
        }
        if self.peek(0).is_ascii_whitespace() {
            self.at += 1;
        }
        u32::from_str_radix(&digits, 16)
            .ok()
            .and_then(char::from_u32)
            .filter(|c| *c != '\0')
            .or(Some('\u{fffd}'))
    }

    fn name(&mut self) -> String {
        let mut out = String::new();
        loop {
            match self.peek(0) {
                '\\' if self.peek(1) != '\n' && self.at + 1 < self.text.len() => {
                    self.at += 1;
                    out.extend(self.escape());
                }
                c if is_name(c) && self.at < self.text.len() => {
                    out.push(c);
                    self.at += 1;
                }
                _ => return out,
            }
        }
    }

    fn string(&mut self, quote: char) -> String {
        let mut out = String::new();
        while self.at < self.text.len() {
            let c = self.peek(0);
            self.at += 1;
            match c {
                c if c == quote => break,
                '\n' => break,
                '\\' => out.extend(self.escape()),
                c => out.push(c),
            }
        }
        out
    }

    /// An address without quotes, after the bracket.
    fn url(&mut self) -> Option<String> {
        let start = self.at;
        while self.peek(0).is_ascii_whitespace() {
            self.at += 1;
        }
        if matches!(self.peek(0), '"' | '\'') {
            self.at = start;
            return None;
        }
        let mut out = String::new();
        while self.at < self.text.len() {
            let c = self.peek(0);
            self.at += 1;
            match c {
                ')' => break,
                '\\' => out.extend(self.escape()),
                c => out.push(c),
            }
        }
        Some(out.trim_end().to_owned())
    }

    /// Whether a name begins here. A sign alone is none.
    fn is_name_here(&self) -> bool {
        let escapes =
            |i: usize| self.peek(i) == '\\' && self.at + i + 1 < self.text.len() && self.peek(i + 1) != '\n';
        match self.peek(0) {
            '-' => is_name(self.peek(1)) || escapes(1),
            c => is_name(c) || escapes(0),
        }
    }

    fn is_number(&self) -> bool {
        let sign = usize::from(matches!(self.peek(0), '+' | '-'));
        let digit = |i: usize| self.peek(i).is_ascii_digit();
        digit(sign) || self.peek(sign) == '.' && digit(sign + 1)
    }

    fn number(&mut self) -> Tok {
        let start = self.at;
        self.at += usize::from(matches!(self.peek(0), '+' | '-'));
        let digits = |me: &mut Self| {
            while me.peek(0).is_ascii_digit() {
                me.at += 1;
            }
        };
        digits(self);
        if self.peek(0) == '.' && self.peek(1).is_ascii_digit() {
            self.at += 1;
            digits(self);
        }
        let sign = usize::from(matches!(self.peek(1), '+' | '-'));
        if matches!(self.peek(0), 'e' | 'E') && self.peek(1 + sign).is_ascii_digit() {
            self.at += 1 + sign;
            digits(self);
        }
        let text: String = self.text[start..self.at].iter().collect();
        let value = text.parse().unwrap_or(0.0);
        if self.peek(0) == '%' {
            self.at += 1;
            return Tok::Percent(value);
        }
        let begins = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
        if self.at < self.text.len() && (begins(self.peek(0)) || self.peek(0) == '-' && begins(self.peek(1)))
        {
            return Tok::Dim(value, self.name().to_ascii_lowercase());
        }
        Tok::Num(value)
    }
}

/// Without spaces at both ends.
pub fn trim(mut tokens: &[Tok]) -> &[Tok] {
    while let [Tok::Space, rest @ ..] = tokens {
        tokens = rest;
    }
    while let [rest @ .., Tok::Space] = tokens {
        tokens = rest;
    }
    tokens
}

/// The parts between commas.
pub fn commas(tokens: &[Tok]) -> impl Iterator<Item = &[Tok]> {
    tokens.split(|t| *t == Tok::Comma).map(trim)
}

/// The parts between spaces.
pub fn words(tokens: &[Tok]) -> Vec<&[Tok]> {
    tokens.split(|t| *t == Tok::Space).filter(|w| !w.is_empty()).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub value: Vec<Tok>,
    pub is_important: bool,
}

pub struct Rule {
    pub selector: Selector,
    pub declarations: Rc<Vec<Declaration>>,
}

/// What `@media` can ask about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Medium {
    /// In pixels of the page.
    pub width: f32,
    pub height: f32,
    pub density: f32,
    pub is_dark: bool,
}

#[derive(Default)]
pub struct Sheet {
    pub rules: Vec<Rule>,
    /// Addresses of other sheets that come before this one.
    pub imports: Vec<String>,
    /// The sheet brings fonts of its own.
    pub has_fonts: bool,
}

/// Reads the declarations of a block or of an attribute `style`.
pub fn declarations(tokens: &[Tok]) -> Vec<Declaration> {
    let mut out = Vec::new();
    for part in tokens.split(|t| *t == Tok::Semi) {
        let part = trim(part);
        let [Tok::Ident(name), rest @ ..] = part else { continue };
        let [Tok::Colon, value @ ..] = trim(rest) else { continue };
        let mut value = trim(value);
        let mut is_important = false;
        if let [before @ .., Tok::Ident(last)] = value
            && last.eq_ignore_ascii_case("important")
            && let [before @ .., Tok::Delim('!')] = trim(before)
        {
            value = trim(before);
            is_important = true;
        }
        // Names of custom properties keep their case.
        let name = if name.starts_with("--") { name.clone() } else { name.to_ascii_lowercase() };
        if !value.is_empty() || name.starts_with("--") {
            out.push(Declaration { name, value: value.to_vec(), is_important });
        }
    }
    out
}

impl Sheet {
    pub fn parse(text: &str, medium: &Medium) -> Sheet {
        let mut sheet = Sheet::default();
        sheet.add(&tokens(text), medium);
        sheet
    }

    fn add(&mut self, tokens: &[Tok], medium: &Medium) {
        let mut rest = tokens;
        while !rest.is_empty() {
            // Up to a block, or to a semicolon after an at-rule.
            let is_at = matches!(trim(rest), [Tok::At(_), ..]);
            let ends = |t: &Tok| matches!(t, Tok::Curly(_)) || is_at && *t == Tok::Semi;
            let Some(end) = rest.iter().position(ends) else {
                // An at-rule at the end of the file needs no semicolon.
                if is_at {
                    self.at_rule(trim(rest), &[], medium);
                }
                return;
            };
            let head = trim(&rest[..end]);
            let block: &[Tok] = if let Tok::Curly(block) = &rest[end] { block } else { &[] };
            rest = &rest[end + 1..];
            if is_at {
                self.at_rule(head, block, medium);
                continue;
            }
            let declarations = Rc::new(declarations(block));
            // One selector that is not understood takes the whole rule with it.
            let selectors: Option<Vec<Selector>> = commas(head).map(Selector::parse).collect();
            for selector in selectors.into_iter().flatten().filter(|_| !declarations.is_empty()) {
                self.rules.push(Rule { selector, declarations: declarations.clone() });
            }
        }
    }

    fn at_rule(&mut self, head: &[Tok], block: &[Tok], medium: &Medium) {
        let [Tok::At(name), condition @ ..] = head else { return };
        let condition = trim(condition);
        match name.as_str() {
            "media" if media_matches(condition, medium) => self.add(block, medium),
            "import" => {
                if let [Tok::Str(url) | Tok::Url(url), rest @ ..] = condition
                    && (trim(rest).is_empty() || media_matches(trim(rest), medium))
                {
                    self.imports.push(url.clone());
                }
            }
            "layer" | "container" if !block.is_empty() => self.add(block, medium),
            // Pages ask this for things that newer browsers have, and have something simpler beside it.
            "supports" => {}
            "font-face" => self.has_fonts = true,
            _ => {}
        }
    }
}

/// Whether a list of media queries fits.
pub fn media_matches(tokens: &[Tok], medium: &Medium) -> bool {
    trim(tokens).is_empty() || commas(tokens).any(|query| query_matches(query, medium))
}

fn query_matches(query: &[Tok], medium: &Medium) -> bool {
    let mut parts = words(query);
    let is_not = parts.first().is_some_and(|w| w[0].is("not"));
    if is_not || parts.first().is_some_and(|w| w[0].is("only")) {
        parts.remove(0);
    }
    let mut fits = true;
    for part in parts {
        fits &= match part {
            [t] if t.is("and") => continue,
            // As soon as one of the alternatives is there, the rest does not matter.
            [t] if t.is("or") => {
                if fits {
                    break;
                }
                fits = true;
                continue;
            }
            [t] if t.is("screen") || t.is("all") => true,
            [Tok::Ident(_)] => false,
            [Tok::Round(inner)] => feature_matches(trim(inner), medium),
            _ => false,
        };
    }
    fits != is_not
}

/// Pixels for a length in a media query, where sizes of letters are those of the browser.
fn media_length(tokens: &[Tok]) -> Option<f32> {
    match trim(tokens) {
        [Tok::Num(n)] => Some(*n),
        [Tok::Dim(n, unit)] => match unit.as_str() {
            "px" => Some(*n),
            "em" | "rem" => Some(n * 16.0),
            "cm" => Some(n * 96.0 / 2.54),
            "in" => Some(n * 96.0),
            "dppx" | "x" => Some(*n),
            "dpi" => Some(n / 96.0),
            _ => None,
        },
        _ => None,
    }
}

fn feature_matches(inner: &[Tok], medium: &Medium) -> bool {
    let value_of = |name: &str| match name {
        "width" | "device-width" => Some(medium.width),
        "height" | "device-height" => Some(medium.height),
        "resolution" | "-webkit-device-pixel-ratio" | "device-pixel-ratio" => Some(medium.density),
        "aspect-ratio" => Some(medium.width / medium.height.max(1.0)),
        _ => None,
    };
    if let Some(colon) = inner.iter().position(|t| *t == Tok::Colon) {
        let Some(name) = inner[0].ident() else { return false };
        let value = trim(&inner[colon + 1..]);
        let word = value.first().and_then(Tok::ident).unwrap_or_default();
        return match name.as_str() {
            "orientation" => (word == "portrait") == (medium.height >= medium.width),
            "prefers-color-scheme" => (word == "dark") == medium.is_dark,
            "prefers-reduced-motion" => word == "no-preference",
            "hover" | "any-hover" => word == "none",
            "pointer" | "any-pointer" => word == "coarse",
            "display-mode" => word == "browser",
            _ => {
                let (limit, name) = match name.strip_prefix("min-").or(name.strip_prefix("-webkit-min-")) {
                    Some(name) => (1, name),
                    None => match name.strip_prefix("max-").or(name.strip_prefix("-webkit-max-")) {
                        Some(name) => (-1, name),
                        None => (0, name.as_str()),
                    },
                };
                let (Some(own), Some(wanted)) = (value_of(name), media_length(value)) else { return false };
                match limit {
                    1 => own >= wanted,
                    -1 => own <= wanted,
                    _ => (own - wanted).abs() < 0.01,
                }
            }
        };
    }
    // `width >= 600px` and `400px < width < 700px`.
    let is_sign = |t: &Tok| matches!(t, Tok::Delim('<' | '>' | '='));
    if inner.iter().any(is_sign) {
        let mut values: Vec<f32> = Vec::new();
        let mut signs: Vec<String> = Vec::new();
        let mut rest = inner;
        loop {
            let end = rest.iter().position(is_sign).unwrap_or(rest.len());
            let part = trim(&rest[..end]);
            let value =
                part.first().and_then(Tok::ident).and_then(|n| value_of(&n)).or_else(|| media_length(part));
            let Some(value) = value else { return false };
            values.push(value);
            rest = &rest[end..];
            let mut sign = String::new();
            while let [Tok::Delim(c @ ('<' | '>' | '=')), after @ ..] = rest {
                sign.push(*c);
                rest = after;
            }
            if sign.is_empty() {
                break;
            }
            signs.push(sign);
        }
        return signs.iter().zip(values.windows(2)).all(|(sign, pair)| match sign.as_str() {
            "<" => pair[0] < pair[1],
            "<=" => pair[0] <= pair[1],
            ">" => pair[0] > pair[1],
            ">=" => pair[0] >= pair[1],
            _ => pair[0] == pair[1],
        });
    }
    match inner {
        [t] => t.ident().is_some_and(|n| n == "color" || value_of(&n).is_some()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: Medium = Medium { width: 412.0, height: 800.0, density: 2.6, is_dark: false };

    #[test]
    fn tokens_of_all_kinds() {
        assert_eq!(
            tokens("a:b #x 1.5em -2% +.5 url( a.png ) url('b') f(1,2)/**/'q\\41 z'"),
            [
                Tok::Ident("a".into()),
                Tok::Colon,
                Tok::Ident("b".into()),
                Tok::Space,
                Tok::Hash("x".into()),
                Tok::Space,
                Tok::Dim(1.5, "em".into()),
                Tok::Space,
                Tok::Percent(-2.0),
                Tok::Space,
                Tok::Num(0.5),
                Tok::Space,
                Tok::Url("a.png".into()),
                Tok::Space,
                Tok::Url("b".into()),
                Tok::Space,
                Tok::Func("f".into(), vec![Tok::Num(1.0), Tok::Comma, Tok::Num(2.0)]),
                Tok::Str("qAz".into()),
            ]
        );
        // What never ends does not hang and does not fail.
        tokens(&"(".repeat(100_000));
        tokens("'abc");
        tokens("url(x");
        tokens("\\");
    }

    #[test]
    fn declarations_and_important() {
        let all = declarations(&tokens("Color: red !important; ; --My-x: 1 ; bad; width : 5px"));
        let names: Vec<_> = all.iter().map(|d| (d.name.as_str(), d.is_important)).collect();
        assert_eq!(names, [("color", true), ("--My-x", false), ("width", false)]);
    }

    #[test]
    fn media_queries() {
        let fits = |text: &str| media_matches(&tokens(text), &PHONE);
        for yes in [
            "",
            "screen",
            "all and (max-width: 600px)",
            "print, (min-width:400px)",
            "(orientation: portrait) and (min-resolution: 2dppx)",
            "not print",
            "(width <= 500px)",
            "(300px < width < 500px)",
            "(prefers-color-scheme: light)",
        ] {
            assert!(fits(yes), "{yes}");
        }
        for no in ["print", "(min-width: 600px)", "(prefers-color-scheme: dark)", "not all", "(unknown: 1)"] {
            assert!(!fits(no), "{no}");
        }
    }

    #[test]
    fn rules_in_their_places() {
        let text = "@charset 'utf-8'; @import url(x.css); a, b > c { color: red } p:::x { a: b } \
                    @media print { d { color: red } } @media screen { e { color: red } } @font-face { src: x }";
        let sheet = Sheet::parse(text, &PHONE);
        assert_eq!(
            (sheet.rules.len(), sheet.imports.as_slice(), sheet.has_fonts),
            (3, &["x.css".to_owned()][..], true)
        );
    }
}
