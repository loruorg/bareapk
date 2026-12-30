//! Options of commands: `-l`, `-la`, `-n 5`, `-n5`, `--color=auto`.

use crate::io::Stop;
use crate::run::Env;

/// The options and other arguments of a call.
#[derive(Debug, Default)]
pub(crate) struct Options {
    found: Vec<(char, String)>,
    pub rest: Vec<String>,
}

impl Options {
    /// Takes the arguments of `command` apart. `known` has the letters of the options, with a `:` after one that has a value.
    /// Long options in `long` stand for a letter. An unknown option is reported, and ends the command with 1.
    pub fn read(
        env: &Env,
        command: &str,
        arguments: &[String],
        known: &str,
        long: &[(&str, char)],
    ) -> Result<Options, Stop> {
        Self::parse(arguments, known, long, true).map_err(|what| {
            env.complain(format!("{command}: {what}"));
            Stop::Exit(1)
        })
    }

    /// Like `read`, but options end at the first other argument.
    pub fn read_first(env: &Env, command: &str, arguments: &[String], known: &str) -> Result<Options, Stop> {
        Self::parse(arguments, known, &[], false).map_err(|what| {
            env.complain(format!("{command}: {what}"));
            Stop::Exit(1)
        })
    }

    fn parse(
        arguments: &[String],
        known: &str,
        long: &[(&str, char)],
        mixed: bool,
    ) -> Result<Options, String> {
        let mut out = Options::default();
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            if argument == "--" {
                break;
            }
            let has_value = |letter: char| known.contains(&format!("{letter}:"));
            if let Some(name) = argument.strip_prefix("--") {
                let (name, value) = name.split_once('=').map_or((name, None), |(n, v)| (n, Some(v)));
                let Some((_, letter)) = long.iter().find(|(n, _)| *n == name) else {
                    return Err(format!("Unknown option '--{name}'"));
                };
                let value = match value {
                    Some(value) => value.to_owned(),
                    None if has_value(*letter) => {
                        arguments.next().ok_or(format!("Missing argument to --{name}"))?.clone()
                    }
                    None => String::new(),
                };
                out.found.push((*letter, value));
                continue;
            }
            let Some(letters) = argument.strip_prefix('-').filter(|l| !l.is_empty()) else {
                out.rest.push(argument.clone());
                if mixed {
                    continue;
                }
                break;
            };
            for (at, letter) in letters.char_indices() {
                if letter == ':' || !known.contains(letter) {
                    return Err(format!("Unknown option '{letter}'"));
                }
                if !has_value(letter) {
                    out.found.push((letter, String::new()));
                    continue;
                }
                let rest = &letters[at + letter.len_utf8()..];
                let value = if rest.is_empty() {
                    arguments.next().ok_or(format!("Missing argument to -{letter}"))?.clone()
                } else {
                    rest.to_owned()
                };
                out.found.push((letter, value));
                break;
            }
        }
        out.rest.extend(arguments.cloned());
        Ok(out)
    }

    pub fn has(&self, letter: char) -> bool {
        self.found.iter().any(|(l, _)| *l == letter)
    }

    /// The value of an option, the last one if it is there more than once.
    pub fn value(&self, letter: char) -> Option<&str> {
        self.found.iter().rev().find(|(l, _)| *l == letter).map(|(_, v)| v.as_str())
    }

    pub fn values(&self, letter: char) -> impl Iterator<Item = &str> {
        self.found.iter().filter(move |(l, _)| *l == letter).map(|(_, v)| v.as_str())
    }

    /// The letter among `letters` that came last.
    pub fn last_of(&self, letters: &str) -> Option<char> {
        self.found.iter().rev().map(|(l, _)| *l).find(|l| letters.contains(*l))
    }

    /// A number with an ending such as `k` or `m`.
    pub fn number(&self, env: &Env, command: &str, letter: char, default: i64) -> Result<i64, Stop> {
        let Some(text) = self.value(letter) else { return Ok(default) };
        read_number(text).ok_or_else(|| {
            env.complain(format!("{command}: not integer: {text}"));
            Stop::Exit(1)
        })
    }
}

/// `12`, `4k`, `1M`.
pub(crate) fn read_number(text: &str) -> Option<i64> {
    let split = text.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(text.len());
    let (digits, end) = text.split_at(split);
    let unit: i64 = match end.to_ascii_lowercase().as_str() {
        "" | "c" => 1,
        "b" => 512,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        _ => return None,
    };
    digits.parse::<i64>().ok()?.checked_mul(unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Options, String> {
        let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        Options::parse(&words, "aln:", &[("lines", 'n'), ("all", 'a')], true)
    }

    #[test]
    fn takes_arguments_apart() {
        let options = parse("-la x -n5 --lines=7 y -- -z").unwrap();
        assert!(options.has('l') && options.has('a') && options.value('n') == Some("7"));
        assert_eq!(options.rest, ["x", "y", "-z"]);
        assert_eq!(parse("-n 3 -").unwrap().rest, ["-"]);
        assert!(parse("-q").is_err() && parse("-n").is_err() && parse("--none").is_err());
        assert_eq!([read_number("4k"), read_number("-3"), read_number("x")], [Some(4096), Some(-3), None]);
    }
}
