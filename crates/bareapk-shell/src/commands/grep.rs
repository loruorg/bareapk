//! `grep`, `egrep` and `fgrep`.

use regex::bytes::Regex;

use super::regular;
use crate::io::{Done, Lines, Stop};
use crate::options::Options;
use crate::run::Env;

pub(super) fn grep(env: &mut Env, arguments: &[String]) -> Done {
    run(env, arguments, 'G')
}

pub(super) fn extended(env: &mut Env, arguments: &[String]) -> Done {
    run(env, arguments, 'E')
}

pub(super) fn fixed(env: &mut Env, arguments: &[String]) -> Done {
    run(env, arguments, 'F')
}

struct Search {
    patterns: Vec<Regex>,
    options: Options,
    before: usize,
    after: usize,
    most: u64,
    /// If lines have the name of their file.
    names: bool,
}

const LONG: [(&str, char); 14] = [
    ("ignore-case", 'i'),
    ("invert-match", 'v'),
    ("count", 'c'),
    ("line-number", 'n'),
    ("files-with-matches", 'l'),
    ("quiet", 'q'),
    ("only-matching", 'o'),
    ("extended-regexp", 'E'),
    ("fixed-strings", 'F'),
    ("recursive", 'r'),
    ("max-count", 'm'),
    ("line-buffered", 'u'),
    ("color", 'Z'),
    ("text", 'a'),
];

fn run(env: &mut Env, arguments: &[String], kind: char) -> Done {
    let known = "GEFivwxclLnqsohHrRae:f:m:A:B:C:uZz";
    let mut options = Options::read(env, "grep", arguments, known, &LONG)?;
    let kind = options.last_of("GEF").unwrap_or(kind);
    let mut texts: Vec<String> = options.values('e').flat_map(|t| t.split('\n')).map(str::to_owned).collect();
    if let Some(file) = options.value('f') {
        match env.open(file).map(|input| input.all()) {
            Ok(Ok(data)) => texts.extend(String::from_utf8_lossy(&data).lines().map(str::to_owned)),
            _ => return env.fail(2, format!("grep: {file}: No such file or directory")),
        }
    } else if texts.is_empty() {
        if options.rest.is_empty() {
            return env.fail(2, "grep: Missing pattern");
        }
        texts = options.rest.remove(0).split('\n').map(str::to_owned).collect();
    }
    let mut patterns = Vec::new();
    for text in &texts {
        let made = match kind {
            'E' => regular::extended(text, options.has('i')),
            'F' => regular::fixed(text, options.has('i')),
            _ => regular::basic(text, options.has('i')),
        };
        match made {
            Ok(pattern) => patterns.push(pattern),
            Err(error) => return env.fail(2, format!("grep: {error}")),
        }
    }
    let context = options.number(env, "grep", 'C', 0)?;
    let before = options.number(env, "grep", 'B', context)?.max(0) as usize;
    let after = options.number(env, "grep", 'A', context)?.max(0) as usize;
    let most = options.number(env, "grep", 'm', i64::MAX)?.max(0) as u64;
    let deep = options.has('r') || options.has('R');
    let mut files = options.rest.clone();
    if files.is_empty() {
        files.push(if deep { "." } else { "-" }.into());
    }
    let names = options.has('H') || (!options.has('h') && (files.len() > 1 || deep));
    let mut search = Search { patterns, options, before, after, most, names };
    let (mut found, mut failed) = (false, false);
    let mut waiting: Vec<String> = files.into_iter().rev().collect();
    while let Some(file) = waiting.pop() {
        env.check()?;
        if deep && env.stat(&file).is_ok_and(|s| s.is_dir()) {
            let mut names = env.names_in(&file);
            names.sort();
            waiting.extend(names.into_iter().rev().map(|n| format!("{}/{n}", file.trim_end_matches('/'))));
            continue;
        }
        match env.open(&file) {
            Ok(input) => found |= search.file(env, &file, Lines::new(input))?,
            Err(e) => {
                failed = true;
                if !search.options.has('s') {
                    env.complain(format!("grep: {file}: {}", e.message()));
                }
            }
        }
        if found && search.options.has('q') {
            return Ok(0);
        }
    }
    Ok(if failed && !found { 2 } else { i32::from(!found) })
}

impl Search {
    /// The places in a line that fit.
    fn places(&self, line: &[u8]) -> Vec<(usize, usize)> {
        let is_word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
        let mut out = Vec::new();
        for pattern in &self.patterns {
            for found in pattern.find_iter(line) {
                let (from, to) = (found.start(), found.end());
                if self.options.has('x') && (from != 0 || to != line.len()) {
                    continue;
                }
                let inside = from > 0 && is_word(line.get(from - 1)) || is_word(line.get(to));
                if self.options.has('w') && (inside || from == to) {
                    continue;
                }
                out.push((from, to));
            }
        }
        out.sort_unstable();
        out
    }

    fn file(&mut self, env: &Env, name: &str, mut lines: Lines) -> Result<bool, Stop> {
        let o = &self.options;
        let shown = if name == "-" { "(standard input)" } else { name };
        let quiet = o.has('q') || o.has('l') || o.has('L') || o.has('c');
        let (mut count, mut number, mut follow) = (0u64, 0u64, 0usize);
        let mut before: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut last = 0u64;
        while count < self.most
            && let Some(mut line) = lines.next()
        {
            env.check()?;
            number += 1;
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            let places = self.places(&line);
            let fits = places.is_empty() == o.has('v');
            let head = |number: u64, sign: char| {
                let mut out = String::new();
                if self.names {
                    out += &format!("{shown}{sign}");
                }
                if o.has('n') {
                    out += &format!("{number}{sign}");
                }
                out.into_bytes()
            };
            let mut out = Vec::new();
            if fits {
                count += 1;
                if quiet {
                    if !o.has('c') {
                        break;
                    }
                    continue;
                }
                if o.has('o') {
                    for (from, to) in places.into_iter().filter(|(from, to)| from < to) {
                        out.extend(head(number, ':'));
                        out.extend_from_slice(&line[from..to]);
                        out.push(b'\n');
                    }
                } else {
                    let first = before.first().map_or(number, |(n, _)| *n);
                    if (self.before > 0 || self.after > 0) && last > 0 && first > last + 1 {
                        out.extend(b"--\n");
                    }
                    for (number, line) in before.drain(..) {
                        out.extend(head(number, '-'));
                        out.extend(line);
                        out.push(b'\n');
                    }
                    out.extend(head(number, ':'));
                    out.extend_from_slice(&line);
                    out.push(b'\n');
                }
                (follow, last) = (self.after, number);
            } else if quiet {
                continue;
            } else if follow > 0 {
                out.extend(head(number, '-'));
                out.extend_from_slice(&line);
                out.push(b'\n');
                (follow, last) = (follow - 1, number);
            } else if self.before > 0 {
                if before.len() == self.before {
                    before.remove(0);
                }
                before.push((number, line));
            }
            if !out.is_empty() {
                env.print(out)?;
            }
        }
        if o.has('q') {
        } else if (o.has('l') && count > 0) || (o.has('L') && count == 0) {
            env.print(format!("{shown}\n"))?;
        } else if o.has('c') {
            let head = if self.names { format!("{shown}:") } else { String::new() };
            env.print(format!("{head}{count}\n"))?;
        }
        Ok(count > 0)
    }
}
