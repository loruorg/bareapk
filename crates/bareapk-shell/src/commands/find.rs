//! `find`: files by name, kind, size and time.

use bareapk_os::Stat;

use crate::io::{Done, Stop};
use crate::options::read_number;
use crate::pattern::Pattern;
use crate::run::Env;

enum Test {
    Name(Pattern),
    /// Without regard to case.
    AnyName(Pattern),
    Path(Pattern),
    Kind(Vec<char>),
    /// Sign and size in units of so many bytes, rounded up.
    Size(char, i64, i64),
    /// Sign and age in units of so many seconds.
    Age(char, i64, i64),
    Newer(i64),
    Mode(u32, bool),
    Empty,
    User(u32),
    True(bool),
    Prune,
    Print(char),
    Delete,
    /// Command with `{}`, and if it gets all files at once.
    Run(Vec<String>, bool),
    Quit,
    Not(Box<Test>),
    And(Vec<Test>),
    Or(Vec<Test>),
}

struct Reader<'a> {
    env: &'a Env,
    words: &'a [String],
    at: usize,
    depth: usize,
    /// If something says what happens to the files that fit.
    acts: bool,
    most: usize,
    least: usize,
}

type Read<T> = Result<T, String>;

impl Reader<'_> {
    fn next(&mut self) -> Read<&str> {
        self.at += 1;
        self.words.get(self.at - 1).map(String::as_str).ok_or_else(|| "missing argument".to_owned())
    }

    fn or(&mut self) -> Read<Test> {
        self.depth += 1;
        if self.depth > 50 {
            return Err("too many brackets".into());
        }
        let mut all = vec![self.and()?];
        while matches!(self.words.get(self.at).map(String::as_str), Some("-o" | "-or")) {
            self.at += 1;
            all.push(self.and()?);
        }
        self.depth -= 1;
        Ok(Test::Or(all))
    }

    fn and(&mut self) -> Read<Test> {
        let mut all = Vec::new();
        loop {
            match self.words.get(self.at).map(String::as_str) {
                None | Some("-o" | "-or" | ")") => return Ok(Test::And(all)),
                Some("-a" | "-and") => self.at += 1,
                Some(_) => all.push(self.single()?),
            }
        }
    }

    /// `+5`, `-5` or `5` with a unit.
    fn sized(text: &str) -> (char, &str) {
        match text.strip_prefix(['+', '-']) {
            Some(rest) => (text.chars().next().unwrap_or('='), rest),
            None => ('=', text),
        }
    }

    fn age(&mut self, unit: i64) -> Read<Test> {
        let text = self.next()?.to_owned();
        let (sign, number) = Self::sized(&text);
        Ok(Test::Age(sign, number.parse().map_err(|_| format!("bad number '{text}'"))?, unit))
    }

    fn single(&mut self) -> Read<Test> {
        let word = self.next()?.to_owned();
        Ok(match word.as_str() {
            "(" => {
                let inner = self.or()?;
                if self.next() != Ok(")") {
                    return Err("missing )".into());
                }
                inner
            }
            "!" | "-not" => {
                self.depth += 1;
                if self.depth > 50 {
                    return Err("too many brackets".into());
                }
                let inner = self.single()?;
                self.depth -= 1;
                Test::Not(Box::new(inner))
            }
            "-name" => Test::Name(Pattern::new(self.next()?)),
            "-iname" => Test::AnyName(Pattern::new(&self.next()?.to_lowercase())),
            "-path" | "-wholename" => Test::Path(Pattern::new(self.next()?)),
            "-type" => Test::Kind(self.next()?.chars().filter(|c| *c != ',').collect()),
            "-size" => {
                let text = self.next()?.to_owned();
                let (sign, number) = Self::sized(&text);
                let digits = number.trim_end_matches(|c: char| c.is_ascii_alphabetic());
                let unit = if digits.len() == number.len() {
                    512
                } else {
                    read_number(&format!("1{}", &number[digits.len()..])).unwrap_or(0)
                };
                let count = digits.parse().map_err(|_| format!("bad size '{text}'"))?;
                if unit == 0 {
                    return Err(format!("bad size '{text}'"));
                }
                Test::Size(sign, count, unit)
            }
            "-mtime" | "-atime" | "-ctime" => self.age(86_400)?,
            "-mmin" | "-amin" | "-cmin" => self.age(60)?,
            "-newer" => {
                let file = self.next()?.to_owned();
                let stat = self.env.stat(&file).map_err(|e| format!("'{file}': {}", e.message()))?;
                Test::Newer(stat.mtime.sec)
            }
            "-perm" => {
                let text = self.next()?.to_owned();
                let digits = text.trim_start_matches(['-', '/']);
                let mode = super::files::new_mode(digits, 0, false).ok_or(format!("bad mode '{text}'"))?;
                Test::Mode(mode, text.starts_with('-'))
            }
            "-empty" => Test::Empty,
            "-user" | "-group" | "-uid" | "-gid" => {
                let name = self.next()?.to_owned();
                let known =
                    name.parse().ok().or_else(|| (0..20_000).find(|id| super::list::user_name(*id) == name));
                Test::User(known.ok_or(format!("unknown user '{name}'"))?)
            }
            "-true" => Test::True(true),
            "-false" => Test::True(false),
            "-prune" => Test::Prune,
            "-print" => self.act(Test::Print('\n')),
            "-print0" => self.act(Test::Print('\0')),
            "-delete" => self.act(Test::Delete),
            "-quit" => self.act(Test::Quit),
            "-exec" | "-ok" => {
                let mut words = Vec::new();
                let all = loop {
                    match self.next().map_err(|_| "-exec needs a ';'".to_owned())? {
                        ";" => break false,
                        "+" if words.last().is_some_and(|w| w == "{}") => break true,
                        word => words.push(word.to_owned()),
                    }
                };
                self.act(Test::Run(words, all))
            }
            "-maxdepth" => {
                self.most = self.next()?.parse().map_err(|_| "bad depth".to_owned())?;
                Test::True(true)
            }
            "-mindepth" => {
                self.least = self.next()?.parse().map_err(|_| "bad depth".to_owned())?;
                Test::True(true)
            }
            "-depth" | "-xdev" | "-mount" | "-follow" | "-noleaf" => Test::True(true),
            other => return Err(format!("bad arg '{other}'")),
        })
    }

    fn act(&mut self, test: Test) -> Test {
        self.acts = true;
        test
    }
}

fn deletes(test: &Test) -> bool {
    match test {
        Test::Delete => true,
        Test::Not(inner) => deletes(inner),
        Test::And(all) | Test::Or(all) => all.iter().any(deletes),
        _ => false,
    }
}

struct Walk<'a> {
    env: &'a mut Env,
    now: i64,
    prune: bool,
    quit: bool,
    code: i32,
    /// Files for `-exec ... +`.
    kept: Vec<String>,
}

fn compare(sign: char, value: i64, wanted: i64) -> bool {
    match sign {
        '+' => value > wanted,
        '-' => value < wanted,
        _ => value == wanted,
    }
}

impl Walk<'_> {
    fn run(&mut self, words: &[String], files: &[String]) -> Result<bool, Stop> {
        let mut command = Vec::new();
        for word in words {
            if word == "{}" {
                command.extend_from_slice(files);
            } else {
                command.push(word.replace("{}", files.first().map_or("", String::as_str)));
            }
        }
        match self.env.run_words(&command) {
            Err(Stop::Closed) => Err(Stop::Closed),
            done => Ok(crate::start::code(done) == 0),
        }
    }

    fn fits(&mut self, test: &Test, path: &str, stat: &Stat) -> Result<bool, Stop> {
        let name = || path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_owned();
        Ok(match test {
            Test::Name(pattern) => pattern.matches(&name()),
            Test::AnyName(pattern) => pattern.matches(&name().to_lowercase()),
            Test::Path(pattern) => pattern.matches(path),
            Test::Kind(kinds) => {
                let kind = match stat.mode & 0o170_000 {
                    0o040_000 => 'd',
                    0o120_000 => 'l',
                    0o020_000 => 'c',
                    0o060_000 => 'b',
                    0o010_000 => 'p',
                    0o140_000 => 's',
                    _ => 'f',
                };
                kinds.contains(&kind)
            }
            Test::Size(sign, count, unit) => compare(*sign, (stat.size + unit - 1) / unit, *count),
            Test::Age(sign, count, unit) => compare(*sign, (self.now - stat.mtime.sec).max(0) / unit, *count),
            Test::Newer(time) => stat.mtime.sec > *time,
            Test::Mode(mode, all) => {
                if *all {
                    stat.mode & mode == *mode
                } else {
                    stat.mode & 0o7777 == *mode
                }
            }
            Test::Empty => {
                if stat.is_dir() {
                    self.env.names_in(path).is_empty()
                } else {
                    stat.size == 0
                }
            }
            Test::User(id) => stat.uid == *id,
            Test::True(value) => *value,
            Test::Prune => {
                self.prune = true;
                true
            }
            Test::Print(end) => {
                self.env.print(format!("{path}{end}"))?;
                true
            }
            Test::Delete => match super::files::remove(self.env, path) {
                Ok(()) => true,
                Err(e) => {
                    self.code = self.env.fail(1, format!("find: {path}: {}", e.message()))?;
                    false
                }
            },
            Test::Run(words, false) => self.run(words, &[path.to_owned()])?,
            Test::Run(_, true) => {
                self.kept.push(path.to_owned());
                true
            }
            Test::Quit => {
                self.quit = true;
                true
            }
            Test::Not(inner) => !self.fits(inner, path, stat)?,
            Test::And(all) => {
                for test in all {
                    if !self.fits(test, path, stat)? {
                        return Ok(false);
                    }
                }
                true
            }
            Test::Or(all) => {
                for test in all {
                    if self.fits(test, path, stat)? {
                        return Ok(true);
                    }
                }
                false
            }
        })
    }

    /// The commands that wait for all files.
    fn finish(&mut self, test: &Test) -> Result<(), Stop> {
        match test {
            Test::Run(words, true) if !self.kept.is_empty() => {
                let files = std::mem::take(&mut self.kept);
                self.run(words, &files).map(|_| ())
            }
            Test::Not(inner) => self.finish(inner),
            Test::And(all) | Test::Or(all) => all.iter().try_for_each(|t| self.finish(t)),
            _ => Ok(()),
        }
    }
}

pub(super) fn find(env: &mut Env, arguments: &[String]) -> Done {
    let skip = arguments.iter().take_while(|a| ["-H", "-L", "-P"].contains(&a.as_str())).count();
    let follow = arguments[..skip].iter().any(|a| a == "-L");
    let arguments = &arguments[skip..];
    let is_test = |a: &String| a.starts_with('-') && a.len() > 1 || a == "(" || a == "!";
    let split = arguments.iter().position(is_test).unwrap_or(arguments.len());
    let (places, tests) = arguments.split_at(split);
    let places = if places.is_empty() { vec![".".to_owned()] } else { places.to_vec() };
    let mut reader = Reader { env, words: tests, at: 0, depth: 0, acts: false, most: usize::MAX, least: 0 };
    let test = reader.or();
    let (acts, most, least, over) = (reader.acts, reader.most, reader.least, reader.at >= tests.len());
    let mut test = match test {
        Ok(test) if over => test,
        Ok(_) => return env.fail(1, "find: unexpected )"),
        Err(error) => return env.fail(1, format!("find: {error}")),
    };
    if !acts {
        test = Test::And(vec![test, Test::Print('\n')]);
    }
    let now = super::system::now(env).sec;
    let deep_first = deletes(&test) || tests.iter().any(|t| t == "-depth");
    let mut walk = Walk { env, now, prune: false, quit: false, code: 0, kept: Vec::new() };
    let mut waiting: Vec<(String, usize, bool)> = places.into_iter().rev().map(|p| (p, 0, false)).collect();
    while let Some((path, depth, is_done)) = waiting.pop() {
        walk.env.check()?;
        let stat = if follow { walk.env.stat(&path) } else { walk.env.lstat(&path) };
        let stat = match stat {
            Ok(stat) => stat,
            Err(e) => {
                walk.code = walk.env.fail(1, format!("find: '{path}': {}", e.message()))?;
                continue;
            }
        };
        let is_open = stat.is_dir() && depth < most && !is_done;
        walk.prune = false;
        if depth >= least && (is_done || !deep_first || !is_open) {
            walk.fits(&test, &path, &stat)?;
        }
        if walk.quit {
            break;
        }
        if is_open && !walk.prune {
            if deep_first {
                waiting.push((path.clone(), depth, true));
            }
            let mut names = walk.env.names_in(&path);
            names.sort();
            let folder = path.trim_end_matches('/');
            waiting.extend(names.into_iter().rev().map(|n| (format!("{folder}/{n}"), depth + 1, false)));
        }
    }
    walk.finish(&test)?;
    Ok(walk.code)
}
