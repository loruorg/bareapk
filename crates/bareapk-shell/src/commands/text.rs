//! Commands for texts: `cat`, `head`, `tail`, `sort`, `cut`, `tr` and others.

use std::collections::HashSet;
use std::time::Duration;

use super::each_input;
use crate::io::{Done, Input, Lines, Stop};
use crate::options::Options;
use crate::pattern::class;
use crate::run::Env;

fn text(line: &[u8]) -> String {
    String::from_utf8_lossy(line).into_owned()
}

/// A line without its end.
fn bare(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n").unwrap_or(line)
}

/// Copies an input to the output.
fn copy(env: &Env, input: &Input) -> Result<(), Stop> {
    let mut buffer = vec![0; 32 << 10];
    loop {
        env.check()?;
        match input.read(&mut buffer) {
            Ok(0) | Err(_) => return Ok(()),
            Ok(count) => env.print(&buffer[..count])?,
        }
    }
}

pub(super) fn cat(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "cat", arguments, "etvnub", &[("number", 'n')])?;
    if !options.has('n') {
        return each_input(env, "cat", &options.rest, |_, input| copy(env, &input));
    }
    let mut number = 0;
    each_input(env, "cat", &options.rest, |_, input| {
        let mut lines = Lines::new(input);
        while let Some(line) = lines.next() {
            number += 1;
            env.print([format!("{number:6}\t").as_bytes(), &line].concat())?;
        }
        Ok(())
    })
}

pub(super) fn tac(env: &mut Env, arguments: &[String]) -> Done {
    each_input(env, "tac", arguments, |_, input| {
        let mut lines = Lines::new(input);
        let mut all: Vec<Vec<u8>> = std::iter::from_fn(|| lines.next()).collect();
        all.reverse();
        env.print(all.concat())
    })
}

pub(super) fn rev(env: &mut Env, arguments: &[String]) -> Done {
    each_input(env, "rev", arguments, |_, input| {
        let mut lines = Lines::new(input);
        while let Some(line) = lines.next() {
            env.print(text(bare(&line)).chars().rev().chain(['\n']).collect::<String>())?;
        }
        Ok(())
    })
}

/// `head -5` and `tail -5` are short for `-n 5`.
fn old_count(arguments: &[String]) -> Vec<String> {
    let is_count =
        |a: &str| a.strip_prefix('-').is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
    let mut out = arguments.to_vec();
    if let Some(first) = out.first_mut().filter(|a| is_count(a)) {
        *first = format!("-n{}", &first[1..]);
    }
    out
}

/// The head that names a file when there are several.
fn title(env: &Env, options: &Options, name: &str, is_first: &mut bool) -> Result<(), Stop> {
    let wanted = options.has('v') || (options.rest.len() > 1 && !options.has('q'));
    let gap = if std::mem::take(is_first) { "" } else { "\n" };
    if wanted { env.print(format!("{gap}==> {name} <==\n")) } else { Ok(()) }
}

pub(super) fn head(env: &mut Env, arguments: &[String]) -> Done {
    let long = [("lines", 'n'), ("bytes", 'c')];
    let options = Options::read(env, "head", &old_count(arguments), "n:c:qv", &long)?;
    let count = options.number(env, "head", if options.has('c') { 'c' } else { 'n' }, 10)?;
    let mut is_first = true;
    each_input(env, "head", &options.rest, |name, input| {
        title(env, &options, name, &mut is_first)?;
        if options.has('c') {
            let mut left = count.max(0) as usize;
            while left > 0 {
                let mut buffer = vec![0; left.min(32 << 10)];
                match input.read(&mut buffer) {
                    Ok(read) if read > 0 => {
                        env.print(&buffer[..read])?;
                        left -= read;
                    }
                    _ => break,
                }
            }
            return Ok(());
        }
        if count < 0 {
            // All but the last lines.
            let mut lines = Lines::new(input);
            let all: Vec<Vec<u8>> = std::iter::from_fn(|| lines.next()).collect();
            let keep = all.len().saturating_sub(count.unsigned_abs() as usize);
            return env.print(all[..keep].concat());
        }
        let mut lines = Lines::new(input);
        for _ in 0..count {
            let Some(line) = lines.next() else { break };
            env.print(line)?;
        }
        Ok(())
    })
}

pub(super) fn tail(env: &mut Env, arguments: &[String]) -> Done {
    let long = [("lines", 'n'), ("bytes", 'c'), ("follow", 'f')];
    let options = Options::read(env, "tail", &old_count(arguments), "n:c:fFqvs:", &long)?;
    let letter = if options.has('c') { 'c' } else { 'n' };
    let from_start = options.value(letter).is_some_and(|v| v.starts_with('+'));
    let count = options.number(env, "tail", letter, 10)?.unsigned_abs() as usize;
    let mut is_first = true;
    let code = each_input(env, "tail", &options.rest, |name, input| {
        title(env, &options, name, &mut is_first)?;
        if from_start && letter == 'n' {
            let mut lines = Lines::new(input);
            for _ in 1..count.max(1) {
                lines.next();
            }
            while let Some(line) = lines.next() {
                env.print(line)?;
            }
            return Ok(());
        }
        let data = input.all().unwrap_or_default();
        let start = if letter == 'c' {
            if from_start { count.saturating_sub(1) } else { data.len().saturating_sub(count) }
        } else {
            let whole = data.strip_suffix(b"\n").unwrap_or(&data);
            let ends = whole.iter().enumerate().rev().filter(|(_, b)| **b == b'\n');
            match count.checked_sub(1) {
                None => data.len(),
                Some(skip) => ends.skip(skip).map(|(at, _)| at + 1).next().unwrap_or(0),
            }
        };
        env.print(&data[start.min(data.len())..])
    })?;
    if (options.has('f') || options.has('F'))
        && let Some(file) = options.rest.last()
    {
        follow(env, file)?;
    }
    Ok(code)
}

/// Prints what is added to a file, until nobody reads any more.
fn follow(env: &Env, file: &str) -> Result<(), Stop> {
    use bareapk_os::abi::{O_CLOEXEC, O_RDONLY, SEEK_END, SEEK_SET};
    let os = env.os();
    let Ok(fd) = os.open(env.path(file), O_RDONLY | O_CLOEXEC, 0) else { return Ok(()) };
    let mut at = os.lseek(fd, 0, SEEK_END).unwrap_or(0);
    let mut buffer = vec![0; 32 << 10];
    let done = loop {
        if let Err(stop) = env.check().and_then(|()| env.io.output.check()) {
            break Err(stop);
        }
        // A file that was cut is read from its start.
        if os.fstat(fd).is_ok_and(|s| s.size < at as i64) {
            at = os.lseek(fd, 0, SEEK_SET).unwrap_or(0);
        }
        match os.read(fd, &mut buffer) {
            Ok(count) if count > 0 => {
                at += count as u64;
                if let Err(stop) = env.print(&buffer[..count]) {
                    break Err(stop);
                }
            }
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    // It was only read.
    let _ = os.close(fd);
    done
}

pub(super) fn tee(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "tee", arguments, "ai", &[("append", 'a')])?;
    let (mut outputs, mut code) = (vec![env.io.output.clone()], 0);
    for file in &options.rest {
        match env.create(file, options.has('a')) {
            Ok(output) => outputs.push(output),
            Err(e) => code = env.fail(1, format!("tee: {file}: {}", e.message()))?,
        }
    }
    let mut buffer = vec![0; 32 << 10];
    while let Ok(count) = env.io.input.read(&mut buffer)
        && count > 0
    {
        for output in &outputs {
            output.write(&buffer[..count])?;
        }
    }
    Ok(code)
}

pub(super) fn wc(env: &mut Env, arguments: &[String]) -> Done {
    let options =
        Options::read(env, "wc", arguments, "clmw", &[("lines", 'l'), ("bytes", 'c'), ("words", 'w')])?;
    let kinds: Vec<char> = "lwmc".chars().filter(|c| options.has(*c)).collect();
    let kinds = if kinds.is_empty() { vec!['l', 'w', 'c'] } else { kinds };
    let mut total = [0u64; 4];
    let show = |counts: [u64; 4], name: &str| {
        let numbers: Vec<String> = kinds
            .iter()
            .map(|kind| {
                let count = counts["lwmc".find(*kind).unwrap_or(0)];
                if kinds.len() == 1 { count.to_string() } else { format!("{count:7}") }
            })
            .collect();
        let name = if name == "-" { String::new() } else { format!(" {name}") };
        env.print(format!("{}{name}\n", numbers.join(" ")))
    };
    let code = each_input(env, "wc", &options.rest, |name, input| {
        let mut counts = [0u64; 4];
        let mut in_word = false;
        let mut buffer = vec![0; 32 << 10];
        while let Ok(count) = input.read(&mut buffer)
            && count > 0
        {
            env.check()?;
            for byte in &buffer[..count] {
                counts[0] += u64::from(*byte == b'\n');
                counts[2] += u64::from(byte & 0xc0 != 0x80);
                let is_blank = byte.is_ascii_whitespace() || *byte == 11;
                counts[1] += u64::from(!is_blank && !in_word);
                in_word = !is_blank;
            }
            counts[3] += count as u64;
        }
        total.iter_mut().zip(counts).for_each(|(t, c)| *t += c);
        show(counts, name)
    })?;
    if options.rest.len() > 1 {
        show(total, "total")?;
    }
    Ok(code)
}

/// The fields of a line between two of them, for `sort -k`.
fn key(line: &str, from: usize, to: usize, sign: Option<char>) -> &str {
    let mut fields: Vec<(usize, usize)> = Vec::new();
    match sign {
        Some(sign) => {
            let mut start = 0;
            for piece in line.split(sign) {
                fields.push((start, start + piece.len()));
                start += piece.len() + sign.len_utf8();
            }
        }
        None => {
            // A field has the blanks before it.
            let (mut start, mut in_word) = (0, false);
            for (at, letter) in line.char_indices() {
                if letter.is_whitespace() && in_word {
                    fields.push((start, at));
                    start = at;
                }
                in_word = !letter.is_whitespace();
            }
            fields.push((start, line.len()));
        }
    }
    let Some((start, _)) = fields.get(from - 1) else { return "" };
    let end = fields.get(to - 1).map_or(line.len(), |(_, end)| *end);
    &line[*start..end.max(*start)]
}

fn leading_number(text: &str) -> f64 {
    let text = text.trim_start();
    let end = text
        .char_indices()
        .find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*i == 0 && *c == '-')))
        .map_or(text.len(), |(i, _)| i);
    text[..end].parse().unwrap_or(0.0)
}

/// `1.5K` as a number, for `sort -h`.
fn human_number(text: &str) -> f64 {
    let text = text.trim();
    let unit =
        text.chars().find(char::is_ascii_alphabetic).and_then(|c| "KMGTPE".find(c.to_ascii_uppercase()));
    leading_number(text) * 1024f64.powi(unit.map_or(0, |u| u as i32 + 1))
}

pub(super) fn sort(env: &mut Env, arguments: &[String]) -> Done {
    let options =
        Options::read(env, "sort", arguments, "bcfdghMnrsuVzk:t:o:", &[("reverse", 'r'), ("unique", 'u')])?;
    let mut lines: Vec<String> = Vec::new();
    let code = each_input(env, "sort", &options.rest, |_, input| {
        let mut all = Lines::new(input);
        lines.extend(std::iter::from_fn(|| all.next()).map(|l| text(bare(&l))));
        Ok(())
    })?;
    let sign = options.value('t').and_then(|t| t.chars().next());
    // From, to and the letters of each key.
    let mut keys: Vec<(usize, usize, String)> = Vec::new();
    for key in options.values('k') {
        let (from, to) = key.split_once(',').unwrap_or((key, ""));
        let number =
            |t: &str| t.split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse::<usize>().ok());
        let Some(from_field) = number(from).filter(|n| *n > 0) else {
            return env.fail(1, format!("sort: bad key {key}"));
        };
        let letters = key.chars().filter(char::is_ascii_alphabetic).collect();
        keys.push((from_field, number(to).filter(|n| *n > 0).unwrap_or(usize::MAX), letters));
    }
    if keys.is_empty() {
        keys.push((1, usize::MAX, String::new()));
    }
    let global = |letter: char| options.has(letter);
    let compare = |a: &String, b: &String| {
        use std::cmp::Ordering::Equal;
        for (from, to, own) in &keys {
            let is = |letter: char| if own.is_empty() { global(letter) } else { own.contains(letter) };
            let whole = *from == 1 && *to == usize::MAX;
            let part = |line: &'_ String| -> String {
                let text = if whole { line.as_str() } else { key(line, *from, *to, sign) };
                let text = if is('b') { text.trim_start() } else { text };
                if is('f') { text.to_uppercase() } else { text.to_owned() }
            };
            let (x, y) = (part(a), part(b));
            let order = if is('n') || is('g') {
                leading_number(&x).total_cmp(&leading_number(&y))
            } else if is('h') {
                human_number(&x).total_cmp(&human_number(&y))
            } else if is('V') {
                version(&x).cmp(&version(&y))
            } else {
                x.cmp(&y)
            };
            if order != Equal {
                return if is('r') { order.reverse() } else { order };
            }
        }
        Equal
    };
    if options.has('c') {
        let bad = lines.windows(2).find(|w| compare(&w[0], &w[1]).is_gt());
        return Ok(i32::from(bad.is_some()));
    }
    let last = |a: &String, b: &String| if global('r') { b.cmp(a) } else { a.cmp(b) };
    if options.has('s') || options.has('u') {
        lines.sort_by(compare);
    } else {
        lines.sort_by(|a, b| compare(a, b).then_with(|| last(a, b)));
    }
    if options.has('u') {
        lines.dedup_by(|a, b| compare(a, b).is_eq());
    }
    let out: String = lines.iter().map(|l| format!("{l}\n")).collect();
    match options.value('o') {
        Some(file) => match env.create(file, false) {
            Ok(output) => output.write(out.as_bytes())?,
            Err(e) => return env.fail(1, format!("sort: {file}: {}", e.message())),
        },
        None => env.print(out)?,
    }
    Ok(code)
}

/// A text as its numbers and the letters between them.
fn version(text: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let number = rest[..digits].parse().unwrap_or(0);
        rest = &rest[digits..];
        let letters = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        out.push((number, rest[..letters].to_owned()));
        rest = &rest[letters..];
    }
    out
}

pub(super) fn uniq(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "uniq", arguments, "cdiuf:s:w:", &[("count", 'c'), ("repeated", 'd')])?;
    let input: Vec<String> = options.rest.iter().take(1).cloned().collect();
    let same = |line: &[u8]| if options.has('i') { text(line).to_lowercase() } else { text(line) };
    let show = |line: &[u8], count: u64| {
        if (options.has('d') && count < 2) || (options.has('u') && count > 1) {
            return Ok(());
        }
        let head = if options.has('c') { format!("{count:7} ") } else { String::new() };
        env.print([head.as_bytes(), bare(line), b"\n"].concat())
    };
    each_input(env, "uniq", &input, |_, input| {
        let mut lines = Lines::new(input);
        let mut last: Option<(Vec<u8>, u64)> = None;
        while let Some(line) = lines.next() {
            match &mut last {
                Some((known, count)) if same(bare(known)) == same(bare(&line)) => *count += 1,
                _ => {
                    if let Some((known, count)) = last.replace((line, 1)) {
                        show(&known, count)?;
                    }
                }
            }
        }
        last.map_or(Ok(()), |(known, count)| show(&known, count))
    })
}

/// `1,3-5,7-` as ranges.
fn ranges(list: &str) -> Option<Vec<(usize, usize)>> {
    list.split(',')
        .map(|part| {
            let number =
                |t: &str, default| if t.is_empty() { Some(default) } else { t.parse::<usize>().ok() };
            let (from, to) = match part.split_once('-') {
                Some((from, to)) => (number(from, 1)?, number(to, usize::MAX)?),
                None => (part.parse().ok()?, part.parse().ok()?),
            };
            (from > 0 && from <= to).then_some((from, to))
        })
        .collect()
}

pub(super) fn cut(env: &mut Env, arguments: &[String]) -> Done {
    let long =
        [("delimiter", 'd'), ("fields", 'f'), ("characters", 'c'), ("only-delimited", 's'), ("bytes", 'b')];
    let options = Options::read(env, "cut", arguments, "b:c:f:d:O:snDF:", &long)?;
    let list = "bcfF".chars().find_map(|c| options.value(c).map(|v| (c, v)));
    let Some((kind, list)) = list else { return env.fail(1, "cut: Needs -fFcb") };
    let Some(ranges) = ranges(list) else { return env.fail(1, format!("cut: bad range {list}")) };
    let wanted = |n: usize| ranges.iter().any(|(from, to)| (*from..=*to).contains(&n));
    let sign = options.value('d').and_then(|d| d.chars().next()).unwrap_or('\t').to_string();
    each_input(env, "cut", &options.rest, |_, input| {
        let mut lines = Lines::new(input);
        while let Some(line) = lines.next() {
            let line = text(bare(&line));
            let out: String = match kind {
                'F' => {
                    let fields = line.split_whitespace().enumerate().filter(|(i, _)| wanted(i + 1));
                    fields.map(|(_, f)| f).collect::<Vec<_>>().join(" ")
                }
                'f' if !line.contains(&sign) => {
                    if options.has('s') {
                        continue;
                    }
                    line
                }
                'f' => {
                    let fields = line.split(&sign).enumerate().filter(|(i, _)| wanted(i + 1));
                    fields.map(|(_, f)| f).collect::<Vec<_>>().join(options.value('O').unwrap_or(&sign))
                }
                _ => line.chars().enumerate().filter(|(i, _)| wanted(i + 1)).map(|(_, c)| c).collect(),
            };
            env.print(out + "\n")?;
        }
        Ok(())
    })
}

/// The letters that a set of `tr` names, in their order.
fn letters(set: &str) -> Vec<char> {
    let mut out = Vec::new();
    let mut rest = set;
    // `[:upper:]` keeps its place, so `tr` can change it into `[:lower:]`.
    while let Some(start) = rest.find("[:")
        && let Some(length) = rest[start..].find(":]")
        && let Some(ranges) = class(&rest[start + 2..start + length])
    {
        out.extend(plain_letters(&rest[..start]));
        out.extend(ranges.into_iter().flat_map(|(from, to)| from..=to));
        rest = &rest[start + length + 2..];
    }
    out.extend(plain_letters(rest));
    out
}

fn plain_letters(set: &str) -> Vec<char> {
    let text: Vec<char> = crate::expand::unescape(set).0.chars().collect();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < text.len() {
        match (text.get(at + 1), text.get(at + 2)) {
            (Some('-'), Some(to)) if text[at] <= *to => {
                out.extend(text[at]..=*to);
                at += 3;
            }
            _ => {
                out.push(text[at]);
                at += 1;
            }
        }
    }
    out
}

pub(super) fn tr(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read_first(env, "tr", arguments, "cdsC")?;
    let Some(first) = options.rest.first() else { return env.fail(1, "tr: Needs 1 argument") };
    let (first, second) = (letters(first), options.rest.get(1).map(|s| letters(s)));
    let not = options.has('c') || options.has('C');
    let known: HashSet<char> = first.iter().copied().collect();
    let has = |letter: char| known.contains(&letter) != not;
    let squeezed: HashSet<char> = second.as_ref().unwrap_or(&first).iter().copied().collect();
    let mut last = None;
    let mut lines = Lines::new(env.io.input.clone());
    while let Some(line) = lines.next() {
        let mut out = String::new();
        for letter in text(&line).chars() {
            let mut new = letter;
            if has(letter) {
                if options.has('d') {
                    continue;
                }
                if let Some(second) = &second {
                    let place =
                        if not { usize::MAX } else { first.iter().position(|c| *c == letter).unwrap_or(0) };
                    new = second.get(place).or(second.last()).copied().unwrap_or(letter);
                }
            }
            let squeezes =
                options.has('s') && if second.is_some() || !not { squeezed.contains(&new) } else { has(new) };
            if squeezes && last == Some(new) {
                continue;
            }
            last = Some(new);
            out.push(new);
        }
        env.print(out)?;
    }
    Ok(0)
}

pub(super) fn basename(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "basename", arguments, "as:", &[])?;
    let many = options.has('a') || options.has('s');
    let names = if many { &options.rest[..] } else { options.rest.get(..1).unwrap_or_default() };
    let end =
        options.value('s').or_else(|| if many { None } else { options.rest.get(1).map(String::as_str) });
    for name in names {
        let name = name.trim_end_matches('/').rsplit('/').next().unwrap_or("/");
        let name = if name.is_empty() { "/" } else { name };
        let short = end.and_then(|e| name.strip_suffix(e)).filter(|n| !n.is_empty()).unwrap_or(name);
        env.print(format!("{short}\n"))?;
    }
    Ok(0)
}

pub(super) fn dirname(env: &mut Env, arguments: &[String]) -> Done {
    for name in arguments {
        let trimmed = name.trim_end_matches('/');
        let folder = match trimmed.rsplit_once('/') {
            Some((folder, _)) => folder.trim_end_matches('/'),
            None if trimmed.is_empty() && !name.is_empty() => "",
            None => ".",
        };
        env.print(format!("{}\n", if folder.is_empty() { "/" } else { folder }))?;
    }
    Ok(0)
}

pub(super) fn seq(env: &mut Env, arguments: &[String]) -> Done {
    // Negative numbers look like options.
    let is_number = arguments.first().is_some_and(|a| a.parse::<f64>().is_ok());
    let options = if is_number {
        let mut options = Options::default();
        options.rest = arguments.to_vec();
        options
    } else {
        Options::read_first(env, "seq", arguments, "s:w")?
    };
    let rest = &options.rest;
    let numbers: Option<Vec<f64>> = rest.iter().map(|a| a.parse().ok()).collect();
    let (first, step, last) = match numbers.as_deref() {
        Some([last]) => (1.0, 1.0, *last),
        Some([first, last]) => (*first, 1.0, *last),
        Some([first, step, last]) => (*first, *step, *last),
        _ => return env.fail(1, "seq: Needs 1 to 3 numbers"),
    };
    if step == 0.0 {
        return env.fail(1, "seq: the step is 0");
    }
    let sign = options.value('s').unwrap_or("\n").to_owned();
    let places = rest.iter().map(|a| a.split_once('.').map_or(0, |(_, d)| d.len())).max().unwrap_or(0);
    let width = if options.has('w') {
        format!("{last:.places$}").len().max(format!("{first:.places$}").len())
    } else {
        0
    };
    let count = ((last - first) / step + 1e-9).floor();
    let mut i = 0.0;
    while i <= count {
        env.check()?;
        let end = if i + 1.0 <= count { sign.as_str() } else { "\n" };
        env.print(format!("{:0>width$}{end}", format!("{:.places$}", first + i * step)))?;
        i += 1.0;
    }
    Ok(0)
}

pub(super) fn yes(env: &mut Env, arguments: &[String]) -> Done {
    let line = if arguments.is_empty() { "y\n".to_owned() } else { arguments.join(" ") + "\n" };
    let block = line.repeat(4096 / line.len() + 1);
    loop {
        env.check()?;
        env.print(&block)?;
    }
}

pub(super) fn strings(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "strings", arguments, "an:ft:o", &[])?;
    let least = options.number(env, "strings", 'n', 4)?.max(1) as usize;
    each_input(env, "strings", &options.rest, |_, input| {
        let data = input.all().unwrap_or_default();
        for piece in data.split(|b| !(b.is_ascii_graphic() || *b == b' ' || *b == b'\t')) {
            if piece.len() >= least {
                env.print([piece, b"\n"].concat())?;
            }
        }
        Ok(())
    })
}

/// `expr 1 + 2`, `expr length text`, `expr text : pattern`.
pub(super) fn expr(env: &mut Env, arguments: &[String]) -> Done {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let answer = match &words[..] {
        ["length", text] => text.chars().count().to_string(),
        ["substr", text, from, count] => {
            let number = |t: &str| t.parse::<usize>().unwrap_or(0);
            text.chars().skip(number(from).saturating_sub(1)).take(number(count)).collect()
        }
        ["index", text, signs] => {
            text.chars().position(|c| signs.contains(c)).map_or(0, |i| i + 1).to_string()
        }
        [text, ":", pattern] | ["match", text, pattern] => {
            match super::regular::basic(&format!("^{}", pattern.trim_start_matches('^')), false) {
                Ok(pattern) => match pattern.captures(text.as_bytes()) {
                    Some(groups) if groups.len() > 1 => {
                        groups.get(1).map_or(String::new(), |g| self::text(g.as_bytes()))
                    }
                    Some(groups) => self::text(&groups[0]).chars().count().to_string(),
                    None if pattern.captures_len() > 1 => String::new(),
                    None => "0".into(),
                },
                Err(error) => return env.fail(2, format!("expr: {error}")),
            }
        }
        [one] => (*one).to_owned(),
        _ => {
            // Texts are compared as texts.
            if let [left, sign, right] = &words[..]
                && (left.parse::<i64>().is_err() || right.parse::<i64>().is_err())
                && ["=", "==", "!=", "<", "<=", ">", ">="].contains(sign)
            {
                let is_true = match *sign {
                    "=" | "==" => left == right,
                    "!=" => left != right,
                    "<" => left < right,
                    "<=" => left <= right,
                    ">" => left > right,
                    _ => left >= right,
                };
                i32::from(is_true).to_string()
            } else {
                let text: Vec<&str> = words
                    .iter()
                    .map(|w| match *w {
                        "=" => "==",
                        "&" => "&&",
                        "|" => "||",
                        w => w,
                    })
                    .collect();
                match crate::number::evaluate(env, &text.join(" ")) {
                    Ok(value) => value.to_string(),
                    Err(error) => return env.fail(2, format!("expr: {error}")),
                }
            }
        }
    };
    env.print(format!("{answer}\n"))?;
    Ok(i32::from(answer.is_empty() || answer == "0"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_fields_and_sets() {
        assert_eq!(
            [key("a  b c", 2, 2, None), key("a:b:c", 2, 3, Some(':')), key("a", 3, 3, None)],
            ["  b", "b:c", ""]
        );
        assert_eq!(ranges("1,3-4,6-"), Some(vec![(1, 1), (3, 4), (6, usize::MAX)]));
        assert_eq!((ranges("0"), ranges("3-1"), ranges("x")), (None, None, None));
        assert_eq!(letters("a-c[:digit:]\\n").iter().collect::<String>(), "abc0123456789\n");
        assert!(version("a10") > version("a9") && version("1.2.10") > version("1.2.9"));
        assert_eq!(
            [human_number("1.5K"), human_number("2M"), leading_number("-3x")],
            [1536.0, 2_097_152.0, -3.0]
        );
    }
}
