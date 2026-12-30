//! `test`, `[` and `[[`: questions about files, texts and numbers.

use crate::expand::Fault;
use crate::io::Done;
use crate::parse::{Part, Word};
use crate::run::Env;

/// Deeper brackets are refused, because each level needs stack.
const MOST_DEPTH: usize = 50;

fn is_file(env: &Env, sign: char, path: &str) -> bool {
    let kind = |bits: u32| env.stat(path).is_ok_and(|s| s.mode & 0o170_000 == bits);
    let may = |bit: i32| env.os().access(env.path(path), bit).is_ok();
    match sign {
        'e' | 'a' => env.stat(path).is_ok(),
        'f' => kind(0o100_000),
        'd' => kind(0o040_000),
        'b' => kind(0o060_000),
        'c' => kind(0o020_000),
        'p' => kind(0o010_000),
        'S' => kind(0o140_000),
        'h' | 'L' => env.lstat(path).is_ok_and(|s| s.mode & 0o170_000 == 0o120_000),
        's' => env.stat(path).is_ok_and(|s| s.size > 0),
        'r' => may(4),
        'w' => may(2),
        'x' => may(1),
        _ => false,
    }
}

/// A question with one text. None if there is no such question.
fn one(env: &Env, sign: &str, text: &str) -> Option<bool> {
    Some(match sign {
        "-n" => !text.is_empty(),
        "-z" => text.is_empty(),
        "-t" => false,
        "-v" => env.get(text).is_some(),
        _ => {
            let letter = sign.strip_prefix('-')?;
            if letter.len() != 1 || !"abcdefhLprSsx".contains(letter) && letter != "w" {
                return None;
            }
            is_file(env, letter.chars().next()?, text)
        }
    })
}

fn is_two(sign: &str) -> bool {
    let signs =
        ["=", "==", "!=", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef", "=~"];
    signs.contains(&sign)
}

/// A question with two texts.
fn two(env: &mut Env, left: &str, sign: &str, right: &str) -> Result<bool, String> {
    let time = |path: &str| env.stat(path).map(|s| (s.mtime.sec, s.mtime.nsec)).ok();
    match sign {
        "=" | "==" => return Ok(left == right),
        "!=" => return Ok(left != right),
        "<" => return Ok(left < right),
        ">" => return Ok(left > right),
        "-nt" => return Ok(time(left) > time(right)),
        "-ot" => return Ok(time(left) < time(right)),
        "-ef" => {
            let of = |path: &str| env.stat(path).map(|s| (s.dev, s.ino)).ok();
            return Ok(of(left).is_some() && of(left) == of(right));
        }
        _ => {}
    }
    let mut number =
        |text: &str| crate::number::evaluate(env, text.trim()).map_err(|_| format!("{text}: bad number"));
    let (left, right) = (number(left)?, number(right)?);
    Ok(match sign {
        "-eq" => left == right,
        "-ne" => left != right,
        "-lt" => left < right,
        "-le" => left <= right,
        "-gt" => left > right,
        _ => left >= right,
    })
}

struct Single<'a> {
    words: &'a [String],
    at: usize,
    depth: usize,
}

type Answer = Result<bool, String>;

impl Single<'_> {
    fn peek(&self) -> Option<&str> {
        self.words.get(self.at).map(String::as_str)
    }

    fn or(&mut self, env: &mut Env) -> Answer {
        self.depth += 1;
        if self.depth > MOST_DEPTH {
            return Err("too many brackets".into());
        }
        let mut value = self.and(env)?;
        while self.peek() == Some("-o") {
            self.at += 1;
            value |= self.and(env)?;
        }
        self.depth -= 1;
        Ok(value)
    }

    fn and(&mut self, env: &mut Env) -> Answer {
        let mut value = self.not(env)?;
        while self.peek() == Some("-a") {
            self.at += 1;
            value &= self.not(env)?;
        }
        Ok(value)
    }

    fn not(&mut self, env: &mut Env) -> Answer {
        let left = self.words.len() - self.at;
        let mut is_not = false;
        // `[ ! ]` and `[ ! = a ]` ask about the text `!`.
        while self.peek() == Some("!")
            && self.words.len() - self.at > 1
            && !(left == 3 && is_two(&self.words[self.at + 1]))
        {
            self.at += 1;
            is_not = !is_not;
        }
        Ok(self.single(env)? != is_not)
    }

    fn single(&mut self, env: &mut Env) -> Answer {
        let Some(first) = self.peek().map(str::to_owned) else { return Ok(false) };
        if let Some(sign) = self.words.get(self.at + 1).filter(|s| is_two(s)).cloned()
            && let Some(right) = self.words.get(self.at + 2).cloned()
        {
            self.at += 3;
            return two(env, &first, &sign, &right);
        }
        if first == "(" {
            self.at += 1;
            let value = self.or(env)?;
            if self.peek() != Some(")") {
                return Err("missing )".into());
            }
            self.at += 1;
            return Ok(value);
        }
        if first.starts_with('-')
            && let Some(text) = self.words.get(self.at + 1)
            && let Some(value) = one(env, &first, text)
        {
            self.at += 2;
            return Ok(value);
        }
        self.at += 1;
        Ok(!first.is_empty())
    }
}

/// `test` and `[`.
pub(crate) fn test(env: &mut Env, arguments: &[String]) -> Done {
    let mut reader = Single { words: arguments, at: 0, depth: 0 };
    match reader.or(env) {
        Ok(value) if reader.at == arguments.len() => Ok(i32::from(!value)),
        Ok(_) => env.fail(2, format!("test: {}: unexpected operator/operand", arguments[reader.at])),
        Err(error) => env.fail(2, format!("test: {error}")),
    }
}

pub(crate) fn bracket(env: &mut Env, arguments: &[String]) -> Done {
    match arguments.split_last() {
        Some((last, arguments)) if last == "]" => test(env, arguments),
        _ => env.fail(2, "[: missing ]"),
    }
}

/// `[[ ... ]]`. Values are not split, and the right side of `==` is a pattern.
pub(crate) fn double(env: &mut Env, words: &[Word]) -> Result<bool, Fault> {
    let mut at = 0;
    let value = double_or(env, words, &mut at, 0)?;
    if at < words.len() { Err(Fault::Text("syntax error in [[ ]]".into())) } else { Ok(value) }
}

/// A word that was written as it is, such as a sign.
fn sign_of(words: &[Word], at: usize) -> Option<&str> {
    match words.get(at).map(|w| &w[..]) {
        Some([Part::Text { text, .. }]) => Some(text),
        _ => None,
    }
}

fn double_or(env: &mut Env, words: &[Word], at: &mut usize, depth: usize) -> Result<bool, Fault> {
    if depth > MOST_DEPTH {
        return Err(Fault::Text("too many brackets".into()));
    }
    let mut value = double_and(env, words, at, depth)?;
    while sign_of(words, *at) == Some("||") {
        *at += 1;
        value |= double_and(env, words, at, depth)?;
    }
    Ok(value)
}

fn double_and(env: &mut Env, words: &[Word], at: &mut usize, depth: usize) -> Result<bool, Fault> {
    let mut value = double_single(env, words, at, depth)?;
    while sign_of(words, *at) == Some("&&") {
        *at += 1;
        value &= double_single(env, words, at, depth)?;
    }
    Ok(value)
}

fn double_single(env: &mut Env, words: &[Word], at: &mut usize, depth: usize) -> Result<bool, Fault> {
    let mut is_not = false;
    while sign_of(words, *at) == Some("!") {
        *at += 1;
        is_not = !is_not;
    }
    let value = if sign_of(words, *at) == Some("(") {
        *at += 1;
        let value = double_or(env, words, at, depth + 1)?;
        if sign_of(words, *at) != Some(")") {
            return Err(Fault::Text("missing ) in [[ ]]".into()));
        }
        *at += 1;
        value
    } else if let (Some(sign), Some(right)) =
        (sign_of(words, *at + 1).filter(|s| is_two(s)), words.get(*at + 2))
    {
        let left = env.text(&words[*at])?;
        *at += 3;
        match sign {
            "=" | "==" => env.pattern(right)?.matches(&left),
            "!=" => !env.pattern(right)?.matches(&left),
            "=~" => {
                let pattern = env.text(right)?;
                let pattern = crate::commands::regular::extended(&pattern, false).map_err(Fault::Text)?;
                pattern.is_match(left.as_bytes())
            }
            _ => {
                let right = env.text(right)?;
                two(env, &left, sign, &right).map_err(Fault::Text)?
            }
        }
    } else if let (Some(sign), Some(word)) = (sign_of(words, *at).map(str::to_owned), words.get(*at + 1))
        && sign.starts_with('-')
        && sign_of(words, *at + 1).is_none_or(|s| !["&&", "||", ")"].contains(&s))
    {
        let text = env.text(word)?;
        *at += 2;
        one(env, &sign, &text).ok_or_else(|| Fault::Text(format!("{sign}: unknown test")))?
    } else if let Some(word) = words.get(*at) {
        *at += 1;
        !env.text(word)?.is_empty()
    } else {
        return Err(Fault::Text("syntax error in [[ ]]".into()));
    };
    Ok(value != is_not)
}
