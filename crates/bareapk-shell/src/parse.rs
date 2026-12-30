//! The language of the shell: words, pipes, conditions, loops and functions.

/// A part of a word.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Part {
    /// Text that was written as it is. `quoted` text is not split and is no pattern.
    Text { text: String, quoted: bool },
    /// `$name` and `${name...}`.
    Value { name: String, change: Option<Change>, quoted: bool },
    /// `$(...)` and backquotes.
    Command { list: Vec<Item>, quoted: bool },
    /// `$((...))`
    Number { text: Vec<Part>, quoted: bool },
}

/// What `${name...}` does with the value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Change {
    /// `${#name}`
    Length,
    /// `-`, `=`, `+` or `?` with a word. `empty` is true with a `:`, for which an empty value counts as none.
    Default { sign: char, empty: bool, word: Word },
    /// `#`, `##`, `%`, `%%`.
    Cut { end: bool, longest: bool, pattern: Word },
    /// `/` and `//`.
    Replace { all: bool, pattern: Word, with: Word },
    /// `:start:length`
    Range { start: Word, length: Option<Word> },
}

pub(crate) type Word = Vec<Part>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    /// `<`
    Read(Word),
    /// `>`
    Write(Word),
    /// `>>`
    Append(Word),
    /// `<>`
    Both(Word),
    /// `<&` and `>&` with a number, or `-` to close.
    Same(Word),
    /// `<<` and `<<<`.
    Text(Word),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Redirect {
    /// The stream that changes. None stands for output and errors together.
    pub stream: Option<u32>,
    pub target: Target,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Simple {
        values: Vec<(String, Word)>,
        words: Vec<Word>,
        redirects: Vec<Redirect>,
    },
    Pipe {
        not: bool,
        parts: Vec<Node>,
    },
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    /// `{ ... }`, or `( ... )` with an environment of its own.
    Group {
        list: Vec<Item>,
        own: bool,
        redirects: Vec<Redirect>,
    },
    If {
        arms: Vec<(Vec<Item>, Vec<Item>)>,
        otherwise: Vec<Item>,
        redirects: Vec<Redirect>,
    },
    Loop {
        until: bool,
        condition: Vec<Item>,
        body: Vec<Item>,
        redirects: Vec<Redirect>,
    },
    For {
        name: String,
        words: Option<Vec<Word>>,
        body: Vec<Item>,
        redirects: Vec<Redirect>,
    },
    Case {
        word: Word,
        arms: Vec<(Vec<Word>, Vec<Item>)>,
        redirects: Vec<Redirect>,
    },
    Function {
        name: String,
        body: Box<Node>,
    },
    /// `((...))`
    Number(Vec<Part>),
    /// `[[ ... ]]`
    Test(Vec<Word>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub node: Node,
    /// If it ends with `&`.
    pub background: bool,
}

/// Deeper programs are refused, because each level needs stack.
const MOST_DEPTH: usize = 60;

pub(crate) struct Parser<'a> {
    text: &'a [u8],
    at: usize,
    depth: usize,
    /// Texts after `<<` that begin in the next line: the word, if tabs are cut, and if the text is taken as it is.
    waiting: Vec<(String, bool, bool)>,
    /// The texts that were read, in the order of `waiting`.
    texts: Vec<Word>,
    /// A text after `<<` came to the end of the program and not to its own.
    lacks_text: bool,
}

type Parsed<T> = Result<T, String>;

/// Parses a program.
pub(crate) fn parse(text: &str) -> Parsed<Vec<Item>> {
    let mut parser = Parser {
        text: text.as_bytes(),
        at: 0,
        depth: 0,
        waiting: Vec::new(),
        texts: Vec::new(),
        lacks_text: false,
    };
    let mut list = parser.list(&[])?;
    if parser.at < parser.text.len() {
        return Err(parser.unexpected());
    }
    parser.read_texts()?;
    let mut texts = std::mem::take(&mut parser.texts).into_iter();
    fill(&mut list, &mut texts);
    Ok(list)
}

/// If a program goes on in the next line: a quote or a loop has no end yet, or the text after `<<` is still to come.
pub(crate) fn is_open(text: &str) -> bool {
    let mut parser = Parser {
        text: text.as_bytes(),
        at: 0,
        depth: 0,
        waiting: Vec::new(),
        texts: Vec::new(),
        lacks_text: false,
    };
    match parser.list(&[]) {
        Ok(_) => !parser.waiting.is_empty() || parser.lacks_text || text.ends_with("\\\n"),
        Err(error) => error.contains("end of the command") || error.contains("closing"),
    }
}

/// Puts the texts of `<<` into their places. They come in the order in which the program names them.
fn fill(list: &mut [Item], texts: &mut impl Iterator<Item = Word>) {
    for item in list {
        fill_node(&mut item.node, texts);
    }
}

fn fill_redirects(redirects: &mut [Redirect], texts: &mut impl Iterator<Item = Word>) {
    for r in redirects {
        if matches!(&r.target, Target::Text(word) if is_mark(word)) {
            r.target = Target::Text(texts.next().unwrap_or_default());
        }
    }
}

fn is_mark(word: &Word) -> bool {
    matches!(&word[..], [Part::Text { text, .. }] if text == MARK)
}

/// Stands in the place of a text that is not read yet. It has a byte that no program can write in a word.
const MARK: &str = "\0";

fn fill_node(node: &mut Node, texts: &mut (impl Iterator<Item = Word> + ?Sized)) {
    // One type for all calls, or the compiler makes a new one at each level.
    let mut texts: &mut dyn Iterator<Item = Word> = &mut { texts };
    match node {
        Node::Simple { redirects, .. } => fill_redirects(redirects, &mut texts),
        Node::Pipe { parts, .. } => parts.iter_mut().for_each(|p| fill_node(p, texts)),
        Node::And(a, b) | Node::Or(a, b) => {
            fill_node(a, texts);
            fill_node(b, texts);
        }
        Node::Group { list, redirects, .. } => {
            fill(list, &mut texts);
            fill_redirects(redirects, &mut texts);
        }
        Node::If { arms, otherwise, redirects } => {
            for (condition, body) in arms {
                fill(condition, &mut texts);
                fill(body, &mut texts);
            }
            fill(otherwise, &mut texts);
            fill_redirects(redirects, &mut texts);
        }
        Node::Loop { condition, body, redirects, .. } => {
            fill(condition, &mut texts);
            fill(body, &mut texts);
            fill_redirects(redirects, &mut texts);
        }
        Node::For { body, redirects, .. } => {
            fill(body, &mut texts);
            fill_redirects(redirects, &mut texts);
        }
        Node::Case { arms, redirects, .. } => {
            arms.iter_mut().for_each(|(_, body)| fill(body, &mut texts));
            fill_redirects(redirects, &mut texts);
        }
        Node::Function { body, .. } => fill_node(body, texts),
        Node::Number(_) | Node::Test(_) => {}
    }
}

const ENDS: [&str; 8] = ["then", "elif", "else", "fi", "do", "done", "esac", "}"];

fn is_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Bytes that end a word when they are not quoted.
fn ends_word(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')')
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn starts(&self, text: &str) -> bool {
        self.text.get(self.at..).is_some_and(|rest| rest.starts_with(text.as_bytes()))
    }

    fn take(&mut self, text: &str) -> bool {
        let found = self.starts(text);
        if found {
            self.at += text.len();
        }
        found
    }

    fn unexpected(&self) -> String {
        match self.peek() {
            None => "syntax error: unexpected end of the command".to_owned(),
            Some(_) => {
                let rest = String::from_utf8_lossy(&self.text[self.at..]);
                let word: String = rest.chars().take_while(|c| !c.is_whitespace()).take(20).collect();
                format!("syntax error: unexpected '{word}'")
            }
        }
    }

    /// Goes over spaces, comments and joined lines. Not over the end of a line.
    fn blanks(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r') => self.at += 1,
                Some(b'\\') if self.starts("\\\n") => self.at += 2,
                Some(b'#') if self.at == 0 || ends_word(self.text[self.at - 1]) => {
                    while self.peek().is_some_and(|b| b != b'\n') {
                        self.at += 1;
                    }
                }
                _ => return,
            }
        }
    }

    /// Goes over ends of lines too, and reads the texts that begin there.
    fn lines(&mut self) -> Parsed<()> {
        loop {
            self.blanks();
            if self.peek() != Some(b'\n') {
                return Ok(());
            }
            self.at += 1;
            self.read_texts()?;
        }
    }

    fn read_texts(&mut self) -> Parsed<()> {
        for (end, cut, plain) in std::mem::take(&mut self.waiting) {
            let mut text = String::new();
            loop {
                if self.at >= self.text.len() {
                    self.lacks_text = true;
                    break;
                }
                let rest = &self.text[self.at..];
                let length = rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
                let line = String::from_utf8_lossy(&rest[..length]).into_owned();
                self.at += (length + 1).min(rest.len());
                let line = if cut { line.trim_start_matches('\t') } else { &line };
                if line == end {
                    break;
                }
                text += line;
                text.push('\n');
            }
            let word = if plain {
                vec![Part::Text { text, quoted: true }]
            } else {
                let mut inner = Parser {
                    text: text.as_bytes(),
                    at: 0,
                    depth: self.depth,
                    waiting: vec![],
                    texts: vec![],
                    lacks_text: false,
                };
                inner.quoted(None)?
            };
            self.texts.push(word);
        }
        Ok(())
    }

    /// The next word if it is made of plain letters, without taking it.
    fn keyword(&self) -> &'a str {
        let rest = &self.text[self.at..];
        let length = rest.iter().position(|b| ends_word(*b)).unwrap_or(rest.len());
        std::str::from_utf8(&rest[..length]).unwrap_or_default()
    }

    fn expect(&mut self, word: &str) -> Parsed<()> {
        self.lines()?;
        if self.keyword() != word {
            return Err(format!("{}, '{word}' is missing", self.unexpected()));
        }
        self.at += word.len();
        Ok(())
    }

    /// Commands up to one of the words `ends`, which stays.
    fn list(&mut self, ends: &[&str]) -> Parsed<Vec<Item>> {
        let mut out = Vec::new();
        loop {
            self.lines()?;
            let word = self.keyword();
            let is_end = self.peek().is_none_or(|b| b == b')') || self.starts(";;");
            if is_end || (ENDS.contains(&word) && (ends.contains(&word) || !ends.is_empty())) {
                break;
            }
            let node = self.and_or()?;
            self.blanks();
            let background = self.peek() == Some(b'&') && !self.starts("&&");
            if background || (self.peek() == Some(b';') && !self.starts(";;")) {
                self.at += 1;
            } else if !matches!(self.peek(), None | Some(b'\n' | b')')) && !self.starts(";;") {
                return Err(self.unexpected());
            }
            out.push(Item { node, background });
        }
        Ok(out)
    }

    fn some_list(&mut self, ends: &[&str]) -> Parsed<Vec<Item>> {
        let list = self.list(ends)?;
        if list.is_empty() { Err(self.unexpected()) } else { Ok(list) }
    }

    fn and_or(&mut self) -> Parsed<Node> {
        let mut left = self.pipe()?;
        loop {
            self.blanks();
            let and = self.take("&&");
            if !and && !self.take("||") {
                return Ok(left);
            }
            self.lines()?;
            let right = Box::new(self.pipe()?);
            left = if and { Node::And(Box::new(left), right) } else { Node::Or(Box::new(left), right) };
        }
    }

    fn pipe(&mut self) -> Parsed<Node> {
        let mut not = false;
        self.blanks();
        while self.keyword() == "!" {
            self.at += 1;
            not = !not;
            self.blanks();
        }
        let mut parts = vec![self.command()?];
        loop {
            self.blanks();
            if self.starts("||") || !self.take("|") {
                break;
            }
            // `|&` sends errors too.
            if self.take("&") {
                add_redirect(&mut parts, Redirect { stream: Some(2), target: Target::Same(plain("1")) });
            }
            self.lines()?;
            parts.push(self.command()?);
        }
        if parts.len() == 1 && !not {
            return Ok(parts.remove(0));
        }
        Ok(Node::Pipe { not, parts })
    }

    /// Goes one level down, if that is not too deep.
    fn deeper<T>(&mut self, inner: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth >= MOST_DEPTH {
            return Err("syntax error: the command is nested too deeply".into());
        }
        self.depth += 1;
        let result = inner(self);
        self.depth -= 1;
        result
    }

    fn command(&mut self) -> Parsed<Node> {
        self.deeper(Self::any_command)
    }

    fn any_command(&mut self) -> Parsed<Node> {
        self.blanks();
        if self.starts("((") {
            self.at += 2;
            let text = self.number_text()?;
            return Ok(Node::Number(text));
        }
        if self.take("(") {
            let list = self.some_list(&[])?;
            self.lines()?;
            if !self.take(")") {
                return Err(self.unexpected());
            }
            return Ok(Node::Group { list, own: true, redirects: self.redirects()? });
        }
        let word = self.keyword();
        match word {
            "{" => {
                self.at += 1;
                let list = self.some_list(&["}"])?;
                self.expect("}")?;
                Ok(Node::Group { list, own: false, redirects: self.redirects()? })
            }
            "if" => self.condition(),
            "while" | "until" => {
                self.at += 5;
                let condition = self.some_list(&["do"])?;
                self.expect("do")?;
                let body = self.some_list(&["done"])?;
                self.expect("done")?;
                Ok(Node::Loop { until: word == "until", condition, body, redirects: self.redirects()? })
            }
            "for" => self.for_loop(),
            "case" => self.case(),
            "function" => {
                self.at += 8;
                self.blanks();
                let name = self.keyword().to_owned();
                self.at += name.len();
                self.blanks();
                if self.take("(") {
                    self.blanks();
                    self.take(")");
                }
                self.function(name)
            }
            "[[" => {
                self.at += 2;
                let mut words = Vec::new();
                loop {
                    self.lines()?;
                    if self.keyword() == "]]" {
                        self.at += 2;
                        return Ok(Node::Test(words));
                    }
                    words.push(match self.peek() {
                        None => return Err(self.unexpected()),
                        Some(b'&' | b'|') => {
                            let sign = if self.take("&&") { "&&" } else { "||" };
                            if sign == "||" && !self.take("||") {
                                return Err(self.unexpected());
                            }
                            plain(sign)
                        }
                        Some(sign @ (b'<' | b'>' | b'(' | b')')) => {
                            self.at += 1;
                            plain(&char::from(sign).to_string())
                        }
                        _ => self.word()?,
                    });
                }
            }
            _ if ENDS.contains(&word) => Err(self.unexpected()),
            _ => self.simple(),
        }
    }

    fn condition(&mut self) -> Parsed<Node> {
        let (mut arms, mut otherwise) = (Vec::new(), Vec::new());
        self.at += 2;
        loop {
            let condition = self.some_list(&["then"])?;
            self.expect("then")?;
            arms.push((condition, self.some_list(&["elif", "else", "fi"])?));
            self.lines()?;
            match self.keyword() {
                "elif" => self.at += 4,
                "else" => {
                    self.at += 4;
                    otherwise = self.some_list(&["fi"])?;
                    break;
                }
                _ => break,
            }
        }
        self.expect("fi")?;
        Ok(Node::If { arms, otherwise, redirects: self.redirects()? })
    }

    fn for_loop(&mut self) -> Parsed<Node> {
        self.at += 3;
        self.blanks();
        let name = self.keyword().to_owned();
        if !is_name(&name) {
            return Err(self.unexpected());
        }
        self.at += name.len();
        self.lines()?;
        let mut words = None;
        if self.keyword() == "in" {
            self.at += 2;
            let mut list = Vec::new();
            loop {
                self.blanks();
                if matches!(self.peek(), None | Some(b';' | b'\n')) {
                    break;
                }
                list.push(self.word()?);
            }
            words = Some(list);
        }
        self.blanks();
        self.take(";");
        self.expect("do")?;
        let body = self.some_list(&["done"])?;
        self.expect("done")?;
        Ok(Node::For { name, words, body, redirects: self.redirects()? })
    }

    fn case(&mut self) -> Parsed<Node> {
        self.at += 4;
        self.blanks();
        let word = self.word()?;
        self.expect("in")?;
        let mut arms = Vec::new();
        loop {
            self.lines()?;
            if self.keyword() == "esac" {
                break;
            }
            self.take("(");
            let mut patterns = Vec::new();
            loop {
                self.blanks();
                patterns.push(self.word()?);
                self.blanks();
                if self.take(")") {
                    break;
                }
                if !self.take("|") {
                    return Err(self.unexpected());
                }
            }
            arms.push((patterns, self.list(&["esac"])?));
            self.lines()?;
            if !self.take(";;") {
                break;
            }
        }
        self.expect("esac")?;
        Ok(Node::Case { word, arms, redirects: self.redirects()? })
    }

    fn function(&mut self, name: String) -> Parsed<Node> {
        if name.is_empty() {
            return Err(self.unexpected());
        }
        self.lines()?;
        Ok(Node::Function { name, body: Box::new(self.command()?) })
    }

    fn simple(&mut self) -> Parsed<Node> {
        let (mut values, mut words, mut redirects) = (Vec::new(), Vec::<Word>::new(), Vec::new());
        loop {
            self.blanks();
            if let Some(redirect) = self.redirect()? {
                redirects.push(redirect);
                continue;
            }
            match self.peek() {
                None | Some(b'\n' | b';' | b'&' | b'|' | b')') => break,
                Some(b'(') => {
                    // `name() { ... }`
                    let name = match &words[..] {
                        [word] => match &word[..] {
                            [Part::Text { text, quoted: false }] if values.is_empty() => text.clone(),
                            _ => return Err(self.unexpected()),
                        },
                        _ => return Err(self.unexpected()),
                    };
                    self.at += 1;
                    self.blanks();
                    if !self.take(")") {
                        return Err(self.unexpected());
                    }
                    return self.function(name);
                }
                _ => {}
            }
            if words.is_empty() {
                let word = self.keyword();
                if let Some((name, _)) = word.split_once('=').filter(|(name, _)| is_name(name)) {
                    self.at += name.len() + 1;
                    let name = name.to_owned();
                    let is_empty = self.peek().is_none_or(ends_word);
                    values.push((name, if is_empty { Vec::new() } else { self.word()? }));
                    continue;
                }
            }
            words.push(self.word()?);
        }
        if values.is_empty() && words.is_empty() && redirects.is_empty() {
            return Err(self.unexpected());
        }
        Ok(Node::Simple { values, words, redirects })
    }

    fn redirects(&mut self) -> Parsed<Vec<Redirect>> {
        let mut out = Vec::new();
        loop {
            self.blanks();
            match self.redirect()? {
                Some(redirect) => out.push(redirect),
                None => return Ok(out),
            }
        }
    }

    fn redirect(&mut self) -> Parsed<Option<Redirect>> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        let number = std::str::from_utf8(&self.text[start..self.at]).ok().and_then(|n| n.parse().ok());
        if start == self.at && self.take("&>") {
            let append = self.take(">");
            self.blanks();
            let word = self.word()?;
            let target = if append { Target::Append(word) } else { Target::Write(word) };
            return Ok(Some(Redirect { stream: None, target }));
        }
        let signs = ["<<<", "<<-", "<<", "<>", "<&", "<", ">>", ">&", ">|", ">"];
        let Some(sign) = signs.into_iter().find(|s| self.starts(s)) else {
            self.at = start;
            return Ok(None);
        };
        self.at += sign.len();
        self.blanks();
        let from = self.at;
        let word = self.word()?;
        let target = match sign {
            "<<<" => {
                let end = Part::Text { text: "\n".into(), quoted: true };
                Target::Text(word.into_iter().chain([end]).collect())
            }
            "<<" | "<<-" => {
                let written = &self.text[from..self.at];
                let plain_text = written.iter().any(|b| matches!(b, b'\'' | b'"' | b'\\'));
                let end: String = word
                    .iter()
                    .map(|p| if let Part::Text { text, .. } = p { text.as_str() } else { "" })
                    .collect();
                self.waiting.push((end, sign == "<<-", plain_text));
                Target::Text(plain(MARK))
            }
            "<>" => Target::Both(word),
            "<&" | ">&" => Target::Same(word),
            "<" => Target::Read(word),
            ">>" => Target::Append(word),
            _ => Target::Write(word),
        };
        let stream = Some(number.unwrap_or(u32::from(sign.starts_with('>'))));
        Ok(Some(Redirect { stream, target }))
    }

    /// A word up to a blank or a sign.
    fn word(&mut self) -> Parsed<Word> {
        let start = self.at;
        let word = self.parts(&|b| ends_word(b))?;
        if self.at == start { Err(self.unexpected()) } else { Ok(word) }
    }

    /// Parts up to a byte for which `ends` is true.
    fn parts(&mut self, ends: &dyn Fn(u8) -> bool) -> Parsed<Word> {
        let mut out: Word = Vec::new();
        while let Some(byte) = self.peek() {
            if ends(byte) {
                break;
            }
            match byte {
                b'\'' => {
                    self.at += 1;
                    let rest = &self.text[self.at..];
                    let length =
                        rest.iter().position(|b| *b == b'\'').ok_or("syntax error: no closing quote")?;
                    let text = String::from_utf8_lossy(&rest[..length]).into_owned();
                    self.at += length + 1;
                    push(&mut out, text, true);
                }
                b'"' => {
                    self.at += 1;
                    let inner = self.quoted(Some(b'"'))?;
                    if inner.is_empty() {
                        push(&mut out, String::new(), true);
                    }
                    out.extend(inner);
                }
                b'\\' => {
                    self.at += 1;
                    if self.peek() == Some(b'\n') {
                        self.at += 1;
                    } else {
                        let text = self.letter().unwrap_or('\\').to_string();
                        push(&mut out, text, true);
                    }
                }
                b'$' if self.starts("$'") => {
                    self.at += 2;
                    let text = self.escaped()?;
                    push(&mut out, text, true);
                }
                b'$' | b'`' => out.push(self.dollar(false)?),
                _ => {
                    let letter = self.letter().unwrap_or_default().to_string();
                    push(&mut out, letter, false);
                }
            }
        }
        Ok(out)
    }

    /// The next letter of the text.
    fn letter(&mut self) -> Option<char> {
        let rest = &self.text[self.at..];
        let first = *rest.first()?;
        let length = match first {
            0xf0.. => 4,
            0xe0.. => 3,
            0xc0.. => 2,
            _ => 1,
        }
        .min(rest.len());
        self.at += length;
        String::from_utf8_lossy(&rest[..length]).chars().next()
    }

    /// The inside of double quotes up to `end`, or the whole text.
    fn quoted(&mut self, end: Option<u8>) -> Parsed<Word> {
        let mut out = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return if end.is_some() { Err("syntax error: no closing quote".into()) } else { Ok(out) };
            };
            if Some(byte) == end {
                self.at += 1;
                return Ok(out);
            }
            match byte {
                b'\\' => {
                    self.at += 1;
                    match self.peek() {
                        Some(b'\n') => self.at += 1,
                        Some(b @ (b'$' | b'`' | b'\\')) => {
                            self.at += 1;
                            push(&mut out, char::from(b).to_string(), true);
                        }
                        Some(b'"') if end.is_some() => {
                            self.at += 1;
                            push(&mut out, "\"".into(), true);
                        }
                        _ => push(&mut out, "\\".into(), true),
                    }
                }
                b'$' | b'`' => out.push(self.dollar(true)?),
                _ => {
                    let letter = self.letter().unwrap_or_default().to_string();
                    push(&mut out, letter, true);
                }
            }
        }
    }

    /// The inside of `$'...'`.
    fn escaped(&mut self) -> Parsed<String> {
        let start = self.at;
        while self.peek() != Some(b'\'') {
            match self.peek() {
                None => return Err("syntax error: no closing quote".into()),
                Some(b'\\') => self.at += 2,
                Some(_) => self.at += 1,
            }
        }
        let text = String::from_utf8_lossy(&self.text[start..self.at]).into_owned();
        self.at += 1;
        Ok(crate::expand::unescape(&text).0)
    }

    fn dollar(&mut self, quoted: bool) -> Parsed<Part> {
        self.deeper(|p| p.any_dollar(quoted))
    }

    /// Something that begins with `$` or a backquote.
    fn any_dollar(&mut self, quoted: bool) -> Parsed<Part> {
        if self.take("`") {
            let mut inner = Vec::new();
            loop {
                match self.peek() {
                    None => return Err("syntax error: no closing backquote".into()),
                    Some(b'`') => break,
                    Some(b'\\') if matches!(self.text.get(self.at + 1), Some(b'`' | b'\\' | b'$')) => {
                        inner.push(self.text[self.at + 1]);
                        self.at += 2;
                    }
                    Some(byte) => {
                        inner.push(byte);
                        self.at += 1;
                    }
                }
            }
            self.at += 1;
            let mut parser = Parser {
                text: &inner,
                at: 0,
                depth: self.depth,
                waiting: vec![],
                texts: vec![],
                lacks_text: false,
            };
            let list = parser.list(&[])?;
            return Ok(Part::Command { list, quoted });
        }
        self.at += 1;
        if self.take("((") {
            return Ok(Part::Number { text: self.number_text()?, quoted });
        }
        if self.take("(") {
            let list = self.list(&[])?;
            self.lines()?;
            if !self.take(")") {
                return Err(self.unexpected());
            }
            return Ok(Part::Command { list, quoted });
        }
        if self.take("{") {
            return self.braces(quoted);
        }
        let name = self.name();
        if name.is_empty() {
            return Ok(Part::Text { text: "$".into(), quoted });
        }
        Ok(Part::Value { name, change: None, quoted })
    }

    /// A name of a value: letters, one digit, or one of the signs.
    fn name(&mut self) -> String {
        let start = self.at;
        match self.peek() {
            Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                while self.peek().is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    self.at += 1;
                }
            }
            Some(b'0'..=b'9' | b'?' | b'$' | b'#' | b'@' | b'*' | b'!' | b'-') => self.at += 1,
            _ => {}
        }
        String::from_utf8_lossy(&self.text[start..self.at]).into_owned()
    }

    /// The rest of `${`.
    fn braces(&mut self, quoted: bool) -> Parsed<Part> {
        if self.starts("#") && !self.starts("#}") {
            self.at += 1;
            let name = self.name();
            if !self.take("}") {
                return Err(self.unexpected());
            }
            return Ok(Part::Value { name, change: Some(Change::Length), quoted });
        }
        let mut name = self.name();
        while self.peek().is_some_and(|b| b.is_ascii_digit()) && name.bytes().all(|b| b.is_ascii_digit()) {
            name.push(char::from(self.text[self.at]));
            self.at += 1;
        }
        if name.is_empty() {
            return Err("bad substitution".into());
        }
        let to_end = |b: u8| b == b'}';
        let change = match self.peek() {
            Some(b'}') => None,
            Some(b'#' | b'%') => {
                let end = self.peek() == Some(b'%');
                self.at += 1;
                let longest = self.take(if end { "%" } else { "#" });
                Some(Change::Cut { end, longest, pattern: self.parts(&to_end)? })
            }
            Some(b'/') => {
                self.at += 1;
                let all = self.take("/");
                let pattern = self.parts(&|b| b == b'}' || b == b'/')?;
                let with = if self.take("/") { self.parts(&to_end)? } else { Vec::new() };
                Some(Change::Replace { all, pattern, with })
            }
            _ => {
                let empty = self.take(":");
                match self.peek() {
                    Some(sign @ (b'-' | b'=' | b'+' | b'?')) => {
                        self.at += 1;
                        Some(Change::Default { sign: sign.into(), empty, word: self.parts(&to_end)? })
                    }
                    _ if empty => {
                        let start = self.parts(&|b| b == b'}' || b == b':')?;
                        let length = if self.take(":") { Some(self.parts(&to_end)?) } else { None };
                        Some(Change::Range { start, length })
                    }
                    _ => return Err("bad substitution".into()),
                }
            }
        };
        if !self.take("}") {
            return Err("bad substitution".into());
        }
        Ok(Part::Value { name, change, quoted })
    }

    /// The text of `((...))` up to its end, with values in it.
    fn number_text(&mut self) -> Parsed<Vec<Part>> {
        let mut out = Vec::new();
        let mut open = 0;
        loop {
            match self.peek() {
                None => return Err(self.unexpected()),
                Some(b')') if open == 0 => {
                    if !self.take("))") {
                        return Err(self.unexpected());
                    }
                    return Ok(out);
                }
                Some(byte @ (b'(' | b')')) => {
                    open += if byte == b'(' { 1 } else { -1 };
                    self.at += 1;
                    push(&mut out, char::from(byte).to_string(), true);
                }
                Some(b'$' | b'`') => out.push(self.dollar(true)?),
                Some(b'"') => self.at += 1,
                Some(_) => {
                    let letter = self.letter().unwrap_or_default().to_string();
                    push(&mut out, letter, true);
                }
            }
        }
    }
}

fn plain(text: &str) -> Word {
    vec![Part::Text { text: text.to_owned(), quoted: true }]
}

/// Adds text to a word, to the last part if that is of the same kind.
fn push(word: &mut Word, more: String, is_quoted: bool) {
    match word.last_mut() {
        Some(Part::Text { text, quoted }) if *quoted == is_quoted => *text += &more,
        _ => word.push(Part::Text { text: more, quoted: is_quoted }),
    }
}

fn add_redirect(parts: &mut [Node], redirect: Redirect) {
    if let Some(
        Node::Simple { redirects, .. }
        | Node::Group { redirects, .. }
        | Node::If { redirects, .. }
        | Node::Loop { redirects, .. }
        | Node::For { redirects, .. }
        | Node::Case { redirects, .. },
    ) = parts.last_mut()
    {
        redirects.push(redirect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_bad_programs() {
        for bad in [
            "if",
            "if true",
            "a | ",
            "(",
            "(a",
            "a)",
            "'a",
            "\"a",
            "`a",
            "${",
            "${a",
            "$(a",
            "while a; done",
            "for 1 in a; do b; done",
            "case a in b) c",
            "}",
            "a && ",
            "fi",
            "((1+2)",
            "[[ a",
            "a &&& b",
            "{ a",
            "a() ",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"(".repeat(5000)).is_err());
        assert!(parse(&"$(".repeat(5000)).is_err());
        assert!(parse(&"${a:-".repeat(5000)).is_err());
    }

    #[test]
    fn reads_programs() {
        for good in [
            "",
            "a",
            "a;",
            "a & b",
            "a;b\nc",
            "if a; then b; elif c; then d; else e; fi",
            "{ a; }",
            "(a)|b",
            "for i in 1 2; do echo $i; done >f 2>&1",
            "for i; do a; done",
            "case $a in a|b) c;; *) d;; esac",
            "f() { a; }",
            "a=1 b='2 3' c",
            "echo ${a:-b c} ${#a} ${a%.*}",
            "x=$((1 + (2*3)))",
            "((a > 1)) && b",
            "[[ $a == b* && -n $c ]]",
            "cat <<E\na $b\nE\nc",
            "# comment\na # more",
            "a \\\n b",
            "echo a#b",
            "until a; do b; done",
            "! a",
            "function f { a; }",
        ] {
            assert!(parse(good).is_ok(), "{good}: {:?}", parse(good));
        }
    }

    #[test]
    fn texts_go_to_their_commands() {
        let list = parse("cat <<A; cat <<'B'\none $x\nA\ntwo $x\nB\nend").unwrap();
        let text = |item: &Item| match &item.node {
            Node::Simple { redirects, .. } => redirects.first().map(|r| r.target.clone()),
            _ => None,
        };
        assert!(matches!(text(&list[0]), Some(Target::Text(word)) if word.len() == 3));
        assert_eq!(text(&list[1]), Some(Target::Text(plain("two $x\n"))));
        assert_eq!(list.len(), 3);
    }
}
