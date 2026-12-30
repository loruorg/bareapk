//! Numbers of the shell: `$((1 + a * 2))`.

use crate::run::Env;

/// Deeper brackets are refused, because each level needs stack.
const MOST_DEPTH: usize = 100;

struct Reader<'a> {
    env: &'a mut Env,
    text: Vec<char>,
    at: usize,
    depth: usize,
    /// False in the part of `a && b` or `a ? b : c` that does not count. Nothing is set there.
    counts: bool,
}

type Value = Result<i64, String>;

/// Signs with two sides, those that bind least first.
const LEVELS: [&[&str]; 10] = [
    &["||"],
    &["&&"],
    &["|"],
    &["^"],
    &["&"],
    &["==", "!="],
    &["<=", ">=", "<", ">"],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

pub(crate) fn evaluate(env: &mut Env, text: &str) -> Value {
    let mut reader = Reader { env, text: text.chars().collect(), at: 0, depth: 0, counts: true };
    reader.blanks();
    if reader.at == reader.text.len() {
        return Ok(0);
    }
    let value = reader.list()?;
    if reader.at < reader.text.len() { Err(reader.unexpected()) } else { Ok(value) }
}

impl Reader<'_> {
    fn unexpected(&self) -> String {
        let rest: String = self.text[self.at.min(self.text.len())..].iter().take(20).collect();
        if rest.is_empty() { "unexpected end of the number".into() } else { format!("unexpected '{rest}'") }
    }

    fn blanks(&mut self) {
        while self.text.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn starts(&self, sign: &str) -> bool {
        sign.chars().enumerate().all(|(i, c)| self.text.get(self.at + i) == Some(&c))
    }

    fn take(&mut self, sign: &str) -> bool {
        let found = self.starts(sign);
        if found {
            self.at += sign.len();
            self.blanks();
        }
        found
    }

    fn list(&mut self) -> Value {
        let mut value = self.choice()?;
        while self.take(",") {
            value = self.choice()?;
        }
        Ok(value)
    }

    fn name(&mut self) -> Option<String> {
        let start = self.at;
        if self.text.get(self.at).is_some_and(|c| c.is_ascii_alphabetic() || *c == '_') {
            while self.text.get(self.at).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
                self.at += 1;
            }
        }
        (self.at > start).then(|| self.text[start..self.at].iter().collect())
    }

    fn choice(&mut self) -> Value {
        self.depth += 1;
        if self.depth > MOST_DEPTH {
            return Err("the number is nested too deeply".into());
        }
        let value = self.set_or_choice();
        self.depth -= 1;
        value
    }

    fn set_or_choice(&mut self) -> Value {
        let start = self.at;
        if let Some(name) = self.name() {
            self.blanks();
            let signs = ["=", "+=", "-=", "*=", "/=", "%=", "<<=", ">>=", "&=", "|=", "^="];
            let sign = signs.into_iter().find(|s| self.starts(s) && !(*s == "=" && self.starts("==")));
            if let Some(sign) = sign {
                self.take(sign);
                let right = self.choice()?;
                let left = self.value_of(&name)?;
                let value = match sign.trim_end_matches('=') {
                    "" => right,
                    sign => self.apply(sign, left, right)?,
                };
                self.store(&name, value);
                return Ok(value);
            }
            self.at = start;
        }
        let value = self.level(0)?;
        if !self.take("?") {
            return Ok(value);
        }
        let counts = self.counts;
        self.counts = counts && value != 0;
        let yes = self.choice()?;
        if !self.take(":") {
            return Err(self.unexpected());
        }
        self.counts = counts && value == 0;
        let no = self.choice()?;
        self.counts = counts;
        Ok(if value != 0 { yes } else { no })
    }

    fn level(&mut self, level: usize) -> Value {
        let Some(signs) = LEVELS.get(level) else { return self.single() };
        let mut left = self.level(level + 1)?;
        loop {
            let next = |s: &str, more: &str| self.starts(&format!("{s}{more}"));
            let sign = signs.iter().find(|s| {
                // `a & b` is not the start of `a && b`, and `a < b` not that of `a << b`.
                self.starts(s) && !(s.len() == 1 && "|&<>".contains(**s) && next(s, s)) && !next(s, "=") || {
                    s.len() == 2 && s.ends_with('=') && self.starts(s)
                }
            });
            let Some(sign) = sign else { return Ok(left) };
            self.take(sign);
            let counts = self.counts;
            match *sign {
                "&&" => self.counts = counts && left != 0,
                "||" => self.counts = counts && left == 0,
                _ => {}
            }
            let right = self.level(level + 1)?;
            self.counts = counts;
            left = self.apply(sign, left, right)?;
        }
    }

    fn apply(&self, sign: &str, a: i64, b: i64) -> Value {
        Ok(match sign {
            "||" => i64::from(a != 0 || b != 0),
            "&&" => i64::from(a != 0 && b != 0),
            "|" => a | b,
            "^" => a ^ b,
            "&" => a & b,
            "==" => i64::from(a == b),
            "!=" => i64::from(a != b),
            "<=" => i64::from(a <= b),
            ">=" => i64::from(a >= b),
            "<" => i64::from(a < b),
            ">" => i64::from(a > b),
            "<<" => a.wrapping_shl(b as u32),
            ">>" => a.wrapping_shr(b as u32),
            "+" => a.wrapping_add(b),
            "-" => a.wrapping_sub(b),
            "*" => a.wrapping_mul(b),
            _ if b == 0 && self.counts => return Err("division by zero".into()),
            _ if b == 0 => 0,
            "/" => a.wrapping_div(b),
            _ => a.wrapping_rem(b),
        })
    }

    fn single(&mut self) -> Value {
        self.blanks();
        for sign in ["++", "--"] {
            if self.starts(sign) && self.text.get(self.at + 2).is_some_and(|c| c.is_alphabetic() || *c == '_')
            {
                self.take(sign);
                let name = self.name().ok_or_else(|| self.unexpected())?;
                self.blanks();
                let value = self.value_of(&name)?.wrapping_add(if sign == "++" { 1 } else { -1 });
                self.store(&name, value);
                return Ok(value);
            }
        }
        for sign in ["!", "~", "-", "+"] {
            if self.take(sign) {
                self.depth += 1;
                if self.depth > MOST_DEPTH {
                    return Err("the number is nested too deeply".into());
                }
                let value = self.single();
                self.depth -= 1;
                let value = value?;
                return Ok(match sign {
                    "!" => i64::from(value == 0),
                    "~" => !value,
                    "-" => value.wrapping_neg(),
                    _ => value,
                });
            }
        }
        if self.take("(") {
            let value = self.list()?;
            return if self.take(")") { Ok(value) } else { Err(self.unexpected()) };
        }
        if let Some(name) = self.name() {
            self.blanks();
            let value = self.value_of(&name)?;
            for (sign, step) in [("++", 1), ("--", -1)] {
                if self.take(sign) {
                    self.store(&name, value.wrapping_add(step));
                }
            }
            return Ok(value);
        }
        let start = self.at;
        while self.text.get(self.at).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '#') {
            self.at += 1;
        }
        let text: String = self.text[start..self.at].iter().collect();
        if text.is_empty() {
            return Err(self.unexpected());
        }
        self.blanks();
        read(&text).ok_or_else(|| format!("'{text}' is not a number"))
    }

    fn value_of(&mut self, name: &str) -> Value {
        let text = self.env.look(name).unwrap_or_default();
        let text = text.trim();
        if text.is_empty() {
            return Ok(0);
        }
        let (sign, digits) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
        read(digits).map(|n| n.wrapping_mul(sign)).ok_or_else(|| format!("{name}: '{text}' is not a number"))
    }

    fn store(&mut self, name: &str, value: i64) {
        if self.counts {
            self.env.set(name, &value.to_string());
        }
    }
}

/// `12`, `0x1f`, `017` or `2#101`.
pub(crate) fn read(text: &str) -> Option<i64> {
    if let Some((base, digits)) = text.split_once('#') {
        let base = base.parse().ok().filter(|b| (2..=36).contains(b))?;
        return i64::from_str_radix(digits, base).ok();
    }
    if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(digits, 16).ok().map(|n| n as i64);
    }
    match text.strip_prefix('0') {
        Some(digits) if !digits.is_empty() => i64::from_str_radix(digits, 8).ok(),
        _ => text.parse().ok(),
    }
}
