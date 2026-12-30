//! `sed`: edits lines by a program.

use std::collections::HashMap;

use regex::bytes::Regex;

use super::regular;
use crate::io::{Done, Input, Lines, Output, Stop};
use crate::options::Options;
use crate::run::Env;

enum Place {
    Line(u64),
    /// `first~step`
    Step(u64, u64),
    Last,
    /// None stands for the pattern that was used last.
    Fits(Option<Regex>),
}

enum Action {
    Block(usize),
    End,
    Replace {
        pattern: Option<Regex>,
        with: Vec<Piece>,
        all: bool,
        which: usize,
        print: bool,
        file: Option<String>,
    },
    Delete,
    DeleteFirst,
    Print,
    PrintFirst,
    Next,
    NextAppend,
    Quit {
        print: bool,
        code: i32,
    },
    Append(String),
    Insert(String),
    Change(String),
    Letters(HashMap<char, char>),
    Number,
    Hold {
        append: bool,
    },
    Get {
        append: bool,
    },
    Swap,
    Label,
    /// Goes to a command if the condition holds: always, after a replacement (`t`) or without one (`T`).
    Go {
        to: Option<usize>,
        when: char,
        name: String,
    },
    Read(String),
    Write(String),
}

/// A part of the text that replaces something.
enum Piece {
    Text(Vec<u8>),
    Group(usize),
    /// `\U`, `\L` and `\E`.
    Case(char),
}

struct Command {
    from: Option<Place>,
    to: Option<Place>,
    not: bool,
    action: Action,
    /// The range has begun, and the number of the line that ends it if that is known.
    open: bool,
}

struct Reader {
    letters: Vec<char>,
    at: usize,
    extended: bool,
    commands: Vec<Command>,
    blocks: Vec<usize>,
    labels: HashMap<String, usize>,
}

type Read<T> = Result<T, String>;

impl Reader {
    fn peek(&self) -> Option<char> {
        self.letters.get(self.at).copied()
    }

    fn blanks(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    fn number(&mut self) -> Option<u64> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        self.letters[start..self.at].iter().collect::<String>().parse().ok()
    }

    /// The text up to an unquoted `end`. In front of `end` a backslash goes away.
    fn until(&mut self, end: char) -> Read<String> {
        let (mut out, mut in_set) = (String::new(), false);
        loop {
            let letter = self.peek().ok_or("no end of the pattern")?;
            self.at += 1;
            match letter {
                '\\' => {
                    let next = self.peek().ok_or("no end of the pattern")?;
                    self.at += 1;
                    if next != end {
                        out.push('\\');
                    }
                    out.push(next);
                }
                _ if letter == end && !in_set => return Ok(out),
                _ => {
                    in_set = (letter == '[' && !in_set) || (in_set && letter != ']');
                    out.push(letter);
                }
            }
        }
    }

    fn pattern(&self, text: &str, any_case: bool) -> Read<Option<Regex>> {
        if text.is_empty() {
            return Ok(None);
        }
        let make = if self.extended { regular::extended } else { regular::basic };
        make(text, any_case).map(Some)
    }

    fn place(&mut self) -> Read<Option<Place>> {
        Ok(match self.peek() {
            Some('0'..='9') => {
                let first = self.number().ok_or("bad line number")?;
                if self.peek() == Some('~') {
                    self.at += 1;
                    return Ok(Some(Place::Step(first, self.number().unwrap_or(0))));
                }
                Some(Place::Line(first))
            }
            Some('$') => {
                self.at += 1;
                Some(Place::Last)
            }
            Some(sign @ ('/' | '\\')) => {
                self.at += 1;
                let end = if sign == '\\' {
                    let end = self.peek().ok_or("no end of the pattern")?;
                    self.at += 1;
                    end
                } else {
                    '/'
                };
                let text = self.until(end)?;
                let any_case = self.peek() == Some('I');
                self.at += usize::from(any_case);
                Some(Place::Fits(self.pattern(&text, any_case)?))
            }
            _ => None,
        })
    }

    /// The rest of the line, for names of files and labels.
    fn rest(&mut self, ends: &str) -> String {
        while self.peek().is_some_and(|c| c == ' ' || c == '\t') {
            self.at += 1;
        }
        let start = self.at;
        while self.peek().is_some_and(|c| c != '\n' && !ends.contains(c)) {
            self.at += 1;
        }
        self.letters[start..self.at].iter().collect::<String>().trim_end().to_owned()
    }

    /// The text of `a`, `i` and `c`. A backslash at the end of a line goes on to the next one.
    fn text(&mut self) -> String {
        while self.peek().is_some_and(|c| c == ' ' || c == '\t') {
            self.at += 1;
        }
        if self.peek() == Some('\\') {
            self.at += 1;
            while self.peek().is_some_and(|c| c == ' ' || c == '\t') {
                self.at += 1;
            }
            if self.peek() == Some('\n') {
                self.at += 1;
            }
        }
        let mut out = String::new();
        while let Some(letter) = self.peek() {
            self.at += 1;
            match letter {
                '\\' => {
                    out.extend(self.peek());
                    self.at += 1;
                }
                '\n' => break,
                _ => out.push(letter),
            }
        }
        out.push('\n');
        out
    }

    fn replace(&mut self) -> Read<Action> {
        let end = self.peek().filter(|c| *c != '\n' && *c != '\\').ok_or("bad 's'")?;
        self.at += 1;
        let text = self.until(end)?;
        let mut with = Vec::new();
        let mut plain = Vec::new();
        let mut buffer = [0; 4];
        loop {
            let letter = self.peek().ok_or("no end of 's'")?;
            self.at += 1;
            let piece = match letter {
                _ if letter == end => break,
                '&' => Piece::Group(0),
                '\\' => {
                    let next = self.peek().ok_or("no end of 's'")?;
                    self.at += 1;
                    match next {
                        '0'..='9' => Piece::Group(next as usize - '0' as usize),
                        'U' | 'L' | 'E' | 'u' | 'l' => Piece::Case(next),
                        'n' => {
                            plain.push(b'\n');
                            continue;
                        }
                        't' => {
                            plain.push(b'\t');
                            continue;
                        }
                        _ => {
                            plain.extend_from_slice(next.encode_utf8(&mut buffer).as_bytes());
                            continue;
                        }
                    }
                }
                _ => {
                    plain.extend_from_slice(letter.encode_utf8(&mut buffer).as_bytes());
                    continue;
                }
            };
            if !plain.is_empty() {
                with.push(Piece::Text(std::mem::take(&mut plain)));
            }
            with.push(piece);
        }
        if !plain.is_empty() {
            with.push(Piece::Text(plain));
        }
        let (mut all, mut which, mut print, mut any_case, mut file) = (false, 1, false, false, None);
        loop {
            match self.peek() {
                Some('g') => all = true,
                Some('p') => print = true,
                Some('i' | 'I') => any_case = true,
                Some('0'..='9') => {
                    which = self.number().filter(|n| *n > 0).ok_or("bad number after 's'")? as usize;
                    continue;
                }
                Some('w') => {
                    self.at += 1;
                    file = Some(self.rest(""));
                    break;
                }
                _ => break,
            }
            self.at += 1;
        }
        Ok(Action::Replace { pattern: self.pattern(&text, any_case)?, with, all, which, print, file })
    }

    fn letters(&mut self) -> Read<Action> {
        let end = self.peek().ok_or("bad 'y'")?;
        self.at += 1;
        let (from, to) = (self.until(end)?, self.until(end)?);
        let (from, to): (Vec<char>, Vec<char>) = (
            crate::expand::unescape(&from).0.chars().collect(),
            crate::expand::unescape(&to).0.chars().collect(),
        );
        if from.len() != to.len() {
            return Err("the texts of 'y' have different lengths".into());
        }
        Ok(Action::Letters(from.into_iter().zip(to).collect()))
    }

    fn read(mut self) -> Read<Vec<Command>> {
        loop {
            while self.peek().is_some_and(|c| c.is_whitespace() || c == ';') {
                self.at += 1;
            }
            let Some(first) = self.peek() else { break };
            if first == '#' {
                self.rest("");
                continue;
            }
            let from = self.place()?;
            self.blanks();
            let mut to = None;
            if from.is_some() && self.peek() == Some(',') {
                self.at += 1;
                self.blanks();
                to = Some(match self.peek() {
                    Some('+') => {
                        self.at += 1;
                        // As many lines more. The end is known when the range begins.
                        Place::Step(self.number().ok_or("bad number after '+'")?, u64::MAX)
                    }
                    _ => self.place()?.ok_or("no place after ','")?,
                });
            }
            self.blanks();
            let mut not = false;
            while self.peek() == Some('!') {
                not = true;
                self.at += 1;
                self.blanks();
            }
            let letter = self.peek().ok_or("no command")?;
            self.at += 1;
            let index = self.commands.len();
            let action = match letter {
                '{' => {
                    self.blocks.push(index);
                    Action::Block(0)
                }
                '}' => {
                    let start = self.blocks.pop().ok_or("unexpected '}'")?;
                    self.commands[start].action = Action::Block(index);
                    Action::End
                }
                's' => self.replace()?,
                'y' => self.letters()?,
                'd' => Action::Delete,
                'D' => Action::DeleteFirst,
                'p' => Action::Print,
                'P' => Action::PrintFirst,
                'n' => Action::Next,
                'N' => Action::NextAppend,
                'q' | 'Q' => {
                    self.rest("0123456789;}");
                    let code = self.number().unwrap_or(0) as i32;
                    Action::Quit { print: letter == 'q', code }
                }
                'a' => Action::Append(self.text()),
                'i' => Action::Insert(self.text()),
                'c' => Action::Change(self.text()),
                '=' => Action::Number,
                'h' | 'H' => Action::Hold { append: letter == 'H' },
                'g' | 'G' => Action::Get { append: letter == 'G' },
                'x' => Action::Swap,
                ':' => {
                    let name = self.rest(";");
                    self.labels.insert(name, index);
                    Action::Label
                }
                'b' | 't' | 'T' => Action::Go { to: None, when: letter, name: self.rest(";}") },
                'r' => Action::Read(self.rest("")),
                'w' => Action::Write(self.rest("")),
                other => return Err(format!("unknown command '{other}'")),
            };
            self.commands.push(Command { from, to, not, action, open: false });
        }
        if !self.blocks.is_empty() {
            return Err("no '}'".into());
        }
        for command in &mut self.commands {
            if let Action::Go { to, name, .. } = &mut command.action
                && !name.is_empty()
            {
                *to = Some(*self.labels.get(name).ok_or_else(|| format!("no label '{name}'"))?);
            }
        }
        Ok(self.commands)
    }
}

/// Lines of several files, with one known before it is used, because `$` asks for the last one.
struct Source {
    waiting: Vec<Input>,
    lines: Option<Lines>,
    next: Option<Vec<u8>>,
    number: u64,
}

impl Source {
    fn new(mut inputs: Vec<Input>) -> Source {
        inputs.reverse();
        let mut source = Source { waiting: inputs, lines: None, next: None, number: 0 };
        source.next = source.read();
        source
    }

    fn read(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some(line) = self.lines.as_mut().and_then(Lines::next) {
                return Some(line);
            }
            self.lines = Some(Lines::new(self.waiting.pop()?));
        }
    }

    /// The next line, and if it had an end.
    fn take(&mut self) -> Option<(Vec<u8>, bool)> {
        let mut line = self.next.take()?;
        self.next = self.read();
        self.number += 1;
        let ended = line.last() == Some(&b'\n');
        if ended {
            line.pop();
        }
        Some((line, ended))
    }
}

struct Editor<'a> {
    env: &'a Env,
    commands: Vec<Command>,
    quiet: bool,
    output: Output,
    hold: Vec<u8>,
    /// The pattern that was used last.
    pattern: Option<Regex>,
    files: HashMap<String, Output>,
    /// Numbers of the lines that end ranges with `+`.
    ends: HashMap<usize, u64>,
}

impl Editor<'_> {
    fn fits(&mut self, index: usize, line: &[u8], number: u64, is_last: bool) -> bool {
        let command = &self.commands[index];
        let mut last_pattern = None;
        let mut at = |place: &Place, known: &Option<Regex>| match place {
            Place::Line(n) => number == *n,
            Place::Step(first, step) => {
                number >= *first
                    && (*step == 0 && number == *first || *step > 0 && (number - first).is_multiple_of(*step))
            }
            Place::Last => is_last,
            Place::Fits(Some(pattern)) => {
                last_pattern = Some(pattern.clone());
                pattern.is_match(line)
            }
            Place::Fits(None) => known.as_ref().is_some_and(|p| p.is_match(line)),
        };
        let mut open = command.open;
        let mut end = None;
        let fits = match (&command.from, &command.to) {
            (None, _) => true,
            (Some(from), None) => at(from, &self.pattern),
            (Some(_), Some(to)) if open => {
                let over = match to {
                    Place::Line(n) => number >= *n,
                    Place::Step(_, u64::MAX) => self.ends.get(&index).is_none_or(|end| number >= *end),
                    to => at(to, &self.pattern),
                };
                open = !over;
                // A range whose end lies before this line is over already.
                !matches!(to, Place::Line(n) if number > *n)
            }
            (Some(from), Some(to)) => {
                let fits = at(from, &self.pattern);
                if fits {
                    open = match to {
                        Place::Line(n) => *n > number,
                        Place::Step(more, u64::MAX) => {
                            end = Some(number + more);
                            *more > 0
                        }
                        Place::Last => !is_last,
                        _ => true,
                    };
                }
                fits
            }
        };
        let not = command.not;
        self.commands[index].open = open;
        if let Some(end) = end {
            self.ends.insert(index, end);
        }
        if last_pattern.is_some() {
            self.pattern = last_pattern;
        }
        fits != not
    }

    fn write_to(&mut self, file: &str, data: &[u8]) -> Result<(), Stop> {
        if file == "/dev/stdout" {
            return self.output.write(data);
        }
        if !self.files.contains_key(file) {
            match self.env.create(file, false) {
                Ok(output) => drop(self.files.insert(file.to_owned(), output)),
                Err(e) => {
                    self.env.complain(format!("sed: {file}: {}", e.message()));
                    return Err(Stop::Exit(1));
                }
            }
        }
        self.files[file].write(data)
    }

    fn run(&mut self, source: &mut Source) -> Done {
        let mut appended: Vec<u8> = Vec::new();
        let mut kept: Option<Vec<u8>> = None;
        loop {
            self.env.check()?;
            let (mut line, mut ended) = match kept.take() {
                Some(line) => (line, true),
                None => match source.take() {
                    Some(next) => next,
                    None => return Ok(0),
                },
            };
            let (mut at, mut replaced, mut print) = (0, false, !self.quiet);
            let mut quit = None;
            while at < self.commands.len() {
                self.env.check()?;
                let index = at;
                at += 1;
                if matches!(self.commands[index].action, Action::End | Action::Label) {
                    continue;
                }
                let fits = self.fits(index, &line, source.number, source.next.is_none());
                if !fits {
                    if let Action::Block(end) = self.commands[index].action {
                        at = end + 1;
                    }
                    continue;
                }
                let command = &self.commands[index];
                match &command.action {
                    Action::Block(_) | Action::End | Action::Label => {}
                    Action::Delete => {
                        print = false;
                        break;
                    }
                    Action::DeleteFirst => {
                        print = false;
                        if let Some(end) = line.iter().position(|b| *b == b'\n') {
                            kept = Some(line[end + 1..].to_vec());
                        }
                        break;
                    }
                    Action::Print => self.output.write(&[&line[..], b"\n"].concat())?,
                    Action::PrintFirst => {
                        let first = line.split(|b| *b == b'\n').next().unwrap_or_default();
                        self.output.write(&[first, b"\n"].concat())?;
                    }
                    Action::Number => self.output.write(format!("{}\n", source.number).as_bytes())?,
                    Action::Next | Action::NextAppend => {
                        let append = matches!(command.action, Action::NextAppend);
                        if !append && print {
                            self.output.write(&[&line[..], b"\n"].concat())?;
                        }
                        self.output.write(&std::mem::take(&mut appended))?;
                        match source.take() {
                            Some((next, end)) => {
                                ended = end;
                                if append {
                                    line.push(b'\n');
                                    line.extend(next);
                                } else {
                                    line = next;
                                }
                            }
                            None => {
                                print &= append;
                                quit = Some(0);
                                break;
                            }
                        }
                    }
                    Action::Quit { print: shows, code } => {
                        print &= *shows;
                        quit = Some(*code);
                        break;
                    }
                    Action::Append(text) => appended.extend_from_slice(text.as_bytes()),
                    Action::Insert(text) => self.output.write(text.as_bytes())?,
                    Action::Change(text) => {
                        print = false;
                        if command.to.is_none() || !command.open || command.not {
                            self.output.write(text.as_bytes())?;
                        }
                        break;
                    }
                    Action::Letters(table) => {
                        let text = String::from_utf8_lossy(&line);
                        line = text
                            .chars()
                            .map(|c| *table.get(&c).unwrap_or(&c))
                            .collect::<String>()
                            .into_bytes();
                    }
                    Action::Hold { append: false } => self.hold.clone_from(&line),
                    Action::Hold { append: true } => {
                        self.hold.push(b'\n');
                        self.hold.extend_from_slice(&line);
                    }
                    Action::Get { append: false } => line.clone_from(&self.hold),
                    Action::Get { append: true } => {
                        line.push(b'\n');
                        line.extend_from_slice(&self.hold);
                    }
                    Action::Swap => std::mem::swap(&mut line, &mut self.hold),
                    Action::Go { to, when, .. } => {
                        let goes = match when {
                            't' => std::mem::take(&mut replaced),
                            'T' => !std::mem::take(&mut replaced),
                            _ => true,
                        };
                        if goes {
                            at = to.unwrap_or(self.commands.len());
                        }
                    }
                    Action::Read(file) => {
                        // A file that is not there gives nothing.
                        if let Ok(Ok(data)) = self.env.open(file).map(|input| input.all()) {
                            appended.extend(data);
                        }
                    }
                    Action::Write(file) => {
                        let file = file.clone();
                        self.write_to(&file, &[&line[..], b"\n"].concat())?;
                    }
                    Action::Replace { pattern, with, all, which, print: shows, file } => {
                        let Some(pattern) = pattern.as_ref().or(self.pattern.as_ref()).cloned() else {
                            return self.env.fail(1, "sed: no pattern before");
                        };
                        let new = replace(&pattern, &line, with, *all, *which);
                        let (shows, file) = (*shows, file.clone());
                        self.pattern = Some(pattern);
                        if let Some(new) = new {
                            line = new;
                            replaced = true;
                            if shows {
                                self.output.write(&[&line[..], b"\n"].concat())?;
                            }
                            if let Some(file) = file {
                                self.write_to(&file, &[&line[..], b"\n"].concat())?;
                            }
                        }
                    }
                }
            }
            if print {
                if ended || !appended.is_empty() || source.next.is_some() {
                    line.push(b'\n');
                }
                self.output.write(&line)?;
            }
            self.output.write(&std::mem::take(&mut appended))?;
            if let Some(code) = quit {
                return Ok(code);
            }
        }
    }
}

fn replace(pattern: &Regex, line: &[u8], with: &[Piece], all: bool, which: usize) -> Option<Vec<u8>> {
    let (mut out, mut end, mut found) = (Vec::new(), 0, false);
    for (i, groups) in pattern.captures_iter(line).enumerate() {
        if i + 1 < which || (!all && i + 1 > which) {
            continue;
        }
        let Some(place) = groups.get(0) else { continue };
        found = true;
        out.extend_from_slice(&line[end..place.start()]);
        let (mut case, mut once) = ('E', None);
        for piece in with {
            let text = match piece {
                Piece::Case(sign @ ('u' | 'l')) => {
                    once = Some(*sign);
                    continue;
                }
                Piece::Case(sign) => {
                    case = *sign;
                    continue;
                }
                Piece::Text(text) => &text[..],
                Piece::Group(n) => groups.get(*n).map_or(&b""[..], |g| g.as_bytes()),
            };
            let start = out.len();
            match case {
                'U' => out.extend(String::from_utf8_lossy(text).to_uppercase().into_bytes()),
                'L' => out.extend(String::from_utf8_lossy(text).to_lowercase().into_bytes()),
                _ => out.extend_from_slice(text),
            }
            if let Some(first) = out.get_mut(start)
                && let Some(sign) = once.take()
            {
                *first = if sign == 'u' { first.to_ascii_uppercase() } else { first.to_ascii_lowercase() };
            }
        }
        end = place.end();
    }
    out.extend_from_slice(&line[end..]);
    found.then_some(out)
}

pub(super) fn sed(env: &mut Env, arguments: &[String]) -> Done {
    // `-i` can have an ending for a copy, but only directly behind it.
    let mut keep = None;
    let arguments: Vec<String> = arguments
        .iter()
        .map(|a| match a.strip_prefix("-i").or_else(|| a.strip_prefix("--in-place=")) {
            Some(end) if !end.is_empty() => {
                keep = Some(end.to_owned());
                "-i".to_owned()
            }
            _ => a.clone(),
        })
        .collect();
    let long =
        [("in-place", 'i'), ("quiet", 'n'), ("silent", 'n'), ("expression", 'e'), ("regexp-extended", 'E')];
    let mut options = Options::read(env, "sed", &arguments, "nErisze:f:", &long)?;
    let mut program: Vec<String> = options.values('e').map(str::to_owned).collect();
    if let Some(file) = options.value('f') {
        match env.open(file).map(|input| input.all()) {
            Ok(Ok(text)) => program.push(String::from_utf8_lossy(&text).into_owned()),
            _ => return env.fail(1, format!("sed: {file}: No such file or directory")),
        }
    }
    if program.is_empty() {
        if options.rest.is_empty() {
            return env.fail(1, "sed: no pattern");
        }
        program.push(options.rest.remove(0));
    }
    let letters: Vec<char> = program.join("\n").chars().collect();
    let extended = options.has('E') || options.has('r');
    let read = || {
        let reader = Reader {
            letters: letters.clone(),
            at: 0,
            extended,
            commands: Vec::new(),
            blocks: Vec::new(),
            labels: HashMap::new(),
        };
        reader.read()
    };
    let editor = |commands: Vec<Command>, output: Output| Editor {
        env,
        commands,
        quiet: options.has('n'),
        output,
        hold: Vec::new(),
        pattern: None,
        files: HashMap::new(),
        ends: HashMap::new(),
    };
    let mut code = 0;
    if options.has('i') {
        for file in &options.rest {
            let data = match env.open(file).map(|input| input.all()) {
                Ok(Ok(data)) => data,
                _ => {
                    code = env.fail(1, format!("sed: {file}: No such file or directory"))?;
                    continue;
                }
            };
            let commands = match read() {
                Ok(commands) => commands,
                Err(error) => return env.fail(1, format!("sed: {error}")),
            };
            if let Some(end) = &keep
                && let Ok(copy) = env.create(&format!("{file}{end}"), false)
            {
                copy.write(&data)?;
            }
            let capture = crate::io::Capture::default();
            code = editor(commands, capture.output()).run(&mut Source::new(vec![Input::text(data)]))?;
            match env.create(file, false) {
                Ok(output) => output.write(&capture.take())?,
                Err(e) => code = env.fail(1, format!("sed: {file}: {}", e.message()))?,
            }
        }
        return Ok(code);
    }
    let commands = match read() {
        Ok(commands) => commands,
        Err(error) => return env.fail(1, format!("sed: {error}")),
    };
    let mut inputs = Vec::new();
    if options.rest.is_empty() {
        inputs.push(env.io.input.clone());
    }
    for file in &options.rest {
        match env.open(file) {
            Ok(input) => inputs.push(input),
            Err(e) => code = env.fail(1, format!("sed: {file}: {}", e.message()))?,
        }
    }
    let done = editor(commands, env.io.output.clone()).run(&mut Source::new(inputs))?;
    Ok(if done == 0 { code } else { done })
}
