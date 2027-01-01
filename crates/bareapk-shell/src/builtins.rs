//! Commands that change the shell itself, and those that every shell has inside.

use crate::expand::unescape;
use crate::io::{Done, Stop};
use crate::run::Env;
use crate::terminal::{Screen, interact};

pub(crate) type Command = fn(&mut Env, &[String]) -> Done;

pub(crate) fn find(name: &str) -> Option<Command> {
    Some(match name {
        ":" | "true" | "trap" | "umask" | "ulimit" | "hash" | "typeset" => |_, _| Ok(0),
        "false" => |_, _| Ok(1),
        "cd" => cd,
        "pwd" => |env, _| env.print(format!("{}\n", env.folder)).map(|()| 0),
        "echo" => echo,
        "print" => echo,
        "printf" => |env, arguments| match arguments.split_first() {
            Some((format, values)) => printf(env, format, values),
            None => env.fail(1, "printf: Needs 1 argument"),
        },
        "read" => read,
        "export" | "readonly" => export,
        "local" => local,
        "set" => set,
        "unset" => |env, names| {
            names.iter().filter(|n| !n.starts_with('-')).for_each(|n| env.unset(n));
            Ok(0)
        },
        "shift" => shift,
        "exit" | "logout" => |env, arguments| Err(Stop::Exit(number(env, arguments))),
        "return" => |env, arguments| Err(Stop::Return(number(env, arguments))),
        "break" => |_, arguments| Err(Stop::Break(levels(arguments))),
        "continue" => |_, arguments| Err(Stop::Continue(levels(arguments))),
        "eval" => |env, arguments| env.run_text(&arguments.join(" ")),
        "." | "source" => source,
        "wait" => |env, _| {
            env.wait();
            Ok(0)
        },
        "let" => |env, arguments| {
            let mut value = 0;
            for text in arguments {
                match crate::number::evaluate(env, text) {
                    Ok(new) => value = new,
                    Err(error) => return env.fail(1, format!("let: {error}")),
                }
            }
            Ok(i32::from(value == 0))
        },
        "type" | "which" | "whence" => which,
        "command" => command,
        "builtin" => |env, arguments| env.run_words(arguments),
        "test" => crate::test::test,
        "[" => crate::test::bracket,
        "sh" | "bash" | "mksh" | "ash" | "dash" => sh,
        "exec" => |env, arguments| env.run_words(arguments).and_then(|code| Err(Stop::Exit(code))),
        "alias" | "unalias" | "jobs" | "fg" | "bg" => |_, _| Ok(0),
        "getopts" => getopts,
        _ => return None,
    })
}

fn number(env: &Env, arguments: &[String]) -> i32 {
    arguments.first().and_then(|a| a.parse::<i32>().ok()).map_or(env.status, |code| code & 0xff)
}

fn levels(arguments: &[String]) -> u32 {
    arguments.first().and_then(|a| a.parse().ok()).unwrap_or(1).max(1)
}

fn cd(env: &mut Env, arguments: &[String]) -> Done {
    let home = env.get("HOME").unwrap_or_else(|| "/".into());
    let to = match arguments.iter().find(|a| !["-L", "-P"].contains(&a.as_str())) {
        Some(to) if to == "-" => env.get("OLDPWD").unwrap_or(home),
        Some(to) => to.clone(),
        None => home,
    };
    let path = env.named_path(&to);
    match env.stat(&path) {
        Ok(stat) if stat.is_dir() => {
            let before = std::mem::replace(&mut env.folder, path);
            env.export("OLDPWD", &before);
            Ok(0)
        }
        Ok(_) => env.fail(2, format!("{}: cd: {to}: Not a directory", env.name)),
        Err(e) => env.fail(2, format!("{}: cd: {to}: {}", env.name, e.message())),
    }
}

fn echo(env: &mut Env, arguments: &[String]) -> Done {
    let (mut end, mut plain, mut at) = (true, false, 0);
    while let Some(letters) = arguments.get(at).and_then(|a| a.strip_prefix('-')) {
        if letters.is_empty() || !letters.chars().all(|c| "neEr".contains(c)) {
            break;
        }
        end &= !letters.contains('n');
        plain = letters.contains(['E', 'r']) || (plain && !letters.contains('e'));
        at += 1;
    }
    let mut text = arguments[at..].join(" ");
    let mut over = false;
    if !plain {
        (text, over) = unescape(&text);
    }
    if end && !over {
        text.push('\n');
    }
    env.print(text)?;
    Ok(0)
}

/// Writes values in a format. It is used again until all values are written.
fn printf(env: &mut Env, format: &str, values: &[String]) -> Done {
    let letters: Vec<char> = format.chars().collect();
    let (mut out, mut values, mut code) = (String::new(), values.iter(), 0);
    loop {
        let before = values.len();
        let mut at = 0;
        while at < letters.len() {
            let letter = letters[at];
            at += 1;
            if letter == '\\' {
                // The longest escape has four letters after the backslash and the kind.
                let end = (at + 6).min(letters.len());
                let piece: String = letters[at - 1..end].iter().collect();
                let length = escape_length(&piece);
                let (text, over) = unescape(&piece.chars().take(length).collect::<String>());
                out += &text;
                at += length - 1;
                if over {
                    env.print(out)?;
                    return Ok(code);
                }
                continue;
            }
            if letter != '%' {
                out.push(letter);
                continue;
            }
            let mut flags = String::new();
            while let Some(flag) = letters.get(at).filter(|c| "-+ #0".contains(**c)) {
                flags.push(*flag);
                at += 1;
            }
            let mut size = |at: &mut usize| {
                if letters.get(*at) == Some(&'*') {
                    *at += 1;
                    return values.next().and_then(|v| v.parse::<usize>().ok());
                }
                let start = *at;
                while letters.get(*at).is_some_and(char::is_ascii_digit) {
                    *at += 1;
                }
                letters[start..*at].iter().collect::<String>().parse().ok()
            };
            let width = size(&mut at).unwrap_or(0).min(100_000);
            let mut digits = None;
            if letters.get(at) == Some(&'.') {
                at += 1;
                digits = Some(size(&mut at).unwrap_or(0).min(1000));
            }
            while letters.get(at).is_some_and(|c| "hlqjzt".contains(*c)) && letters.get(at + 1).is_some() {
                at += 1;
            }
            let Some(kind) = letters.get(at) else {
                out.push('%');
                break;
            };
            at += 1;
            if *kind == '%' {
                out.push('%');
                continue;
            }
            let value = values.next().cloned().unwrap_or_default();
            let mut number = || {
                let text = value.trim();
                if let Some(letter) = text.strip_prefix(['\'', '"']) {
                    return letter.chars().next().map_or(0, i64::from_char);
                }
                if text.is_empty() {
                    return 0;
                }
                let (sign, digits) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
                crate::number::read(digits).map(|n| n.wrapping_mul(sign)).unwrap_or_else(|| {
                    code = 1;
                    env.complain(format!("printf: bad %{kind} '{value}'"));
                    0
                })
            };
            let pad = |mut digits_text: String, negative: bool| {
                if let Some(count) = digits {
                    digits_text = format!("{digits_text:0>count$}");
                }
                let sign = match (negative, flags.contains('+'), flags.contains(' ')) {
                    (true, ..) => "-",
                    (_, true, _) => "+",
                    (_, _, true) => " ",
                    _ => "",
                };
                if flags.contains('0') && !flags.contains('-') && digits.is_none() {
                    let room = width.saturating_sub(sign.len());
                    digits_text = format!("{digits_text:0>room$}");
                }
                format!("{sign}{digits_text}")
            };
            let shown = match kind {
                'd' | 'i' => {
                    let n = number();
                    pad(n.unsigned_abs().to_string(), n < 0)
                }
                'u' => pad((number() as u64).to_string(), false),
                'x' => pad(format!("{}{:x}", if flags.contains('#') { "0x" } else { "" }, number()), false),
                'X' => pad(format!("{}{:X}", if flags.contains('#') { "0X" } else { "" }, number()), false),
                'o' => pad(format!("{:o}", number()), false),
                'c' => value.chars().next().map(String::from).unwrap_or_default(),
                'b' => unescape(&value).0,
                'q' => quote(&value),
                'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                    let n: f64 = value.trim().parse().unwrap_or(0.0);
                    let count = digits.unwrap_or(6);
                    let text = match kind.to_ascii_lowercase() {
                        'f' => format!("{:.count$}", n.abs()),
                        'e' => exponent(n.abs(), count),
                        _ => general(n.abs(), count.max(1)),
                    };
                    let digits = None::<usize>;
                    let _ = digits;
                    let sign = if n.is_sign_negative() {
                        "-"
                    } else if flags.contains('+') {
                        "+"
                    } else {
                        ""
                    };
                    let room = width.saturating_sub(sign.len());
                    if flags.contains('0') && !flags.contains('-') {
                        format!("{sign}{text:0>room$}")
                    } else {
                        format!("{sign}{text}")
                    }
                }
                's' => match digits {
                    Some(count) => value.chars().take(count).collect(),
                    None => value,
                },
                other => {
                    env.complain(format!("printf: bad %{other}"));
                    return Ok(1);
                }
            };
            let room = width.saturating_sub(shown.chars().count());
            if flags.contains('-') {
                out += &shown;
            }
            out.extend(std::iter::repeat_n(' ', room));
            if !flags.contains('-') {
                out += &shown;
            }
        }
        if values.len() == 0 || values.len() == before {
            break;
        }
    }
    env.print(out)?;
    Ok(code)
}

trait FromChar {
    fn from_char(letter: char) -> i64;
}

impl FromChar for i64 {
    fn from_char(letter: char) -> i64 {
        i64::from(u32::from(letter))
    }
}

/// `1.500000e+00`
fn exponent(n: f64, digits: usize) -> String {
    let text = format!("{n:.digits$e}");
    let (number, power) = text.split_once('e').unwrap_or((&text, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    format!("{number}e{}{:02}", if power < 0 { '-' } else { '+' }, power.abs())
}

/// The shorter one of `%e` and `%f`, without zeros at the end.
fn general(n: f64, digits: usize) -> String {
    let short = |text: &str| {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text.to_owned()
        }
    };
    let power = if n == 0.0 {
        0
    } else {
        exponent(n, digits - 1).rsplit('e').next().and_then(|p| p.parse().ok()).unwrap_or(0)
    };
    if power < -4 || power >= digits as i32 {
        let text = exponent(n, digits - 1);
        let (number, end) = text.split_once('e').unwrap_or((&text, "+00"));
        return format!("{}e{end}", short(number));
    }
    short(&format!("{n:.*}", (digits as i32 - 1 - power).max(0) as usize))
}

/// How many letters an escape has, with its backslash.
fn escape_length(piece: &str) -> usize {
    let letters: Vec<char> = piece.chars().collect();
    let count = |from: usize, most: usize, base: u32| {
        letters.iter().skip(from).take(most).take_while(|c| c.is_digit(base)).count()
    };
    match letters.get(1) {
        None => 1,
        Some('x') => 2 + count(2, 2, 16),
        Some('u') => 2 + count(2, 4, 16),
        Some('0') => 2 + count(2, 3, 8),
        Some('1'..='7') => 1 + count(1, 3, 8),
        Some(_) => 2,
    }
}

/// A text in quotes, if it needs them.
pub(crate) fn quote(text: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "_-./:=@%+,".contains(c);
    if !text.is_empty() && text.chars().all(is_plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn read(env: &mut Env, arguments: &[String]) -> Done {
    let raw = arguments.iter().any(|a| a.starts_with('-') && a.contains('r'));
    let names: Vec<&String> = arguments.iter().filter(|a| !a.starts_with('-')).collect();
    let mut line = Vec::new();
    let mut found = false;
    while let Ok(Some(mut part)) = env.io.input.line() {
        found = true;
        // A line that ends with a backslash goes on in the next one.
        let goes_on = !raw && part.last() == Some(&b'\\');
        if goes_on {
            part.pop();
        }
        line.extend(part);
        if !goes_on {
            break;
        }
    }
    let mut text = String::from_utf8_lossy(&line).into_owned();
    if !raw {
        text = text.replace('\\', "");
    }
    let ends = env.get("IFS").unwrap_or_else(|| " \t\n".into());
    let is_blank = |c: char| ends.contains(c) && c.is_whitespace();
    let mut rest = text.trim_matches(is_blank);
    if names.is_empty() {
        env.set("REPLY", &text);
    }
    for (i, name) in names.iter().enumerate() {
        if i + 1 == names.len() {
            env.set(name, rest);
            break;
        }
        let end = rest.find(|c| ends.contains(c)).unwrap_or(rest.len());
        env.set(name, &rest[..end]);
        rest = &rest[end..];
        let next = rest.chars().next().map_or(0, char::len_utf8);
        rest = rest[next..].trim_start_matches(is_blank);
    }
    Ok(i32::from(!found))
}

fn export(env: &mut Env, arguments: &[String]) -> Done {
    let names: Vec<&String> = arguments.iter().filter(|a| !a.starts_with('-')).collect();
    if names.is_empty() {
        let lines: String = env.environment().map(|(n, v)| format!("export {n}={}\n", quote(v))).collect();
        env.print(lines)?;
    }
    for argument in names {
        match argument.split_once('=') {
            Some((name, value)) => env.export(name, value),
            None => env.mark_exported(argument),
        }
    }
    Ok(0)
}

fn local(env: &mut Env, arguments: &[String]) -> Done {
    for argument in arguments.iter().filter(|a| !a.starts_with('-')) {
        let (name, value) = argument.split_once('=').unwrap_or((argument, ""));
        env.set(name, value);
    }
    Ok(0)
}

fn set(env: &mut Env, arguments: &[String]) -> Done {
    if arguments.is_empty() {
        let lines: String = env.values().map(|(n, v)| format!("{n}={}\n", quote(v))).collect();
        env.print(lines)?;
        return Ok(0);
    }
    let mut at = 0;
    while let Some(argument) = arguments.get(at) {
        let on = argument.starts_with('-');
        if argument == "--" {
            env.arguments = arguments[at + 1..].to_vec();
            return Ok(0);
        }
        let Some(letters) = argument.strip_prefix(['-', '+']).filter(|l| !l.is_empty()) else {
            env.arguments = arguments[at..].to_vec();
            return Ok(0);
        };
        at += 1;
        let mut letters = letters.to_owned();
        if letters == "o" {
            letters = match arguments.get(at).map(String::as_str) {
                Some("errexit") => "e",
                Some("nounset") => "u",
                Some("xtrace") => "x",
                Some("noglob") => "f",
                // `pipefail` and others change nothing that is seen here.
                _ => "",
            }
            .to_owned();
            at += 1;
        }
        for letter in letters.chars() {
            match letter {
                'e' => env.options.ends_on_error = on,
                'u' => env.options.strict = on,
                'x' => env.options.trace = on,
                'f' => env.options.no_files = on,
                _ => {}
            }
        }
    }
    Ok(0)
}

fn shift(env: &mut Env, arguments: &[String]) -> Done {
    let count = arguments.first().and_then(|a| a.parse().ok()).unwrap_or(1);
    if count > env.arguments.len() {
        return env.fail(1, format!("{}: shift: nothing to shift", env.name));
    }
    env.arguments.drain(..count);
    Ok(0)
}

fn source(env: &mut Env, arguments: &[String]) -> Done {
    let Some(file) = arguments.first() else { return env.fail(1, ".: missing argument") };
    let text = match env.open(file).map(|input| input.all()) {
        Ok(Ok(text)) => String::from_utf8_lossy(&text).into_owned(),
        Ok(Err(e)) => return env.fail(1, format!("{}: .: {file}: {e}", env.name)),
        Err(e) => return env.fail(1, format!("{}: .: {file}: {}", env.name, e.message())),
    };
    match env.run_text(&text) {
        Err(Stop::Return(code)) => Ok(code),
        done => done,
    }
}

fn which(env: &mut Env, arguments: &[String]) -> Done {
    let mut code = 0;
    for name in arguments.iter().filter(|a| !a.starts_with('-')) {
        if let Some(path) = crate::run::find_program(env.os(), name) {
            env.print(format!("{path}\n"))?;
        } else if find(name).is_some() {
            env.print(format!("{name} is a shell builtin\n"))?;
        } else {
            code = 1;
        }
    }
    Ok(code)
}

fn command(env: &mut Env, arguments: &[String]) -> Done {
    match arguments.first().map(String::as_str) {
        Some("-v" | "-V") => which(env, &arguments[1..]),
        Some("-p") => env.run_words(&arguments[1..]),
        _ => env.run_words(arguments),
    }
}

/// `sh`, `sh -c 'command' name arguments...` and `sh file arguments...`.
fn sh(env: &mut Env, arguments: &[String]) -> Done {
    let mut at = 0;
    let (mut is_text, mut flags) = (false, Vec::new());
    while let Some(letters) = arguments.get(at).and_then(|a| a.strip_prefix('-')).filter(|l| !l.is_empty()) {
        is_text |= letters.contains('c');
        flags.push(format!("-{}", letters.replace(['c', 'l', 'i'], "")));
        at += 1;
    }
    // A single minus has no meaning any more.
    at += usize::from(arguments.get(at).is_some_and(|a| a == "-"));
    flags.retain(|f| f.len() > 1);
    let prefix = if flags.is_empty() { String::new() } else { format!("set {}; ", flags.join(" ")) };
    let rest = &arguments[at..];
    if is_text {
        let Some((text, rest)) = rest.split_first() else {
            return env.fail(1, "sh: -c requires an argument");
        };
        let name = rest.first().cloned().unwrap_or_else(|| "sh".into());
        return env.program(&name, rest.get(1..).unwrap_or_default(), &format!("{prefix}{text}"));
    }
    let Some((file, rest)) = rest.split_first() else {
        let mut inner = env.clone();
        inner.arguments.clear();
        if !prefix.is_empty() {
            inner.run_text(&prefix)?;
        }
        if let Some(tty) = inner.io.input.terminal() {
            return Ok(interact(&mut inner, Screen::Own(tty)));
        }
        return match inner.follow_input() {
            Err(Stop::Closed) => Err(Stop::Closed),
            done => Ok(crate::start::code(done)),
        };
    };
    match env.open(file).map(|input| input.all()) {
        Ok(Ok(text)) => env.program(file, rest, &format!("{prefix}{}", String::from_utf8_lossy(&text))),
        Ok(Err(e)) => env.fail(127, format!("sh: {file}: {e}")),
        Err(e) => env.fail(127, format!("/system/bin/sh: {file}: {}", e.message())),
    }
}

/// `getopts ab: name`. `OPTIND` counts arguments, and the letter within one is in `OPTPOS`.
fn getopts(env: &mut Env, arguments: &[String]) -> Done {
    let [known, name, given @ ..] = arguments else { return env.fail(2, "getopts: needs 2 arguments") };
    let given = if given.is_empty() { env.arguments.clone() } else { given.to_vec() };
    let count = |env: &Env, name: &str| env.get(name).and_then(|v| v.parse::<usize>().ok());
    let mut index = count(env, "OPTIND").unwrap_or(1).max(1);
    let position = count(env, "OPTPOS").unwrap_or(1).max(1);
    let argument = given.get(index - 1).filter(|a| a.starts_with('-') && a.len() > 1 && *a != "--");
    let Some(letter) = argument.and_then(|a| a.chars().nth(position)) else {
        env.set(name, "?");
        return Ok(1);
    };
    let is_last = argument.is_none_or(|a| a.chars().count() == position + 1);
    let mut shown = letter;
    env.unset("OPTARG");
    let mut next = if is_last { (index + 1, 1) } else { (index, position + 1) };
    match known.find(letter).filter(|_| letter != ':') {
        None => shown = '?',
        Some(at) if known[at + 1..].starts_with(':') => {
            let rest: String = argument.map(|a| a.chars().skip(position + 1).collect()).unwrap_or_default();
            index += 1;
            if !rest.is_empty() {
                env.set("OPTARG", &rest);
            } else if let Some(value) = given.get(index - 1) {
                env.set("OPTARG", value);
                index += 1;
            } else {
                shown = '?';
            }
            next = (index, 1);
        }
        Some(_) => {}
    }
    if shown == '?' && !known.starts_with(':') {
        env.complain(format!("{}: getopts: -{letter}: bad option", env.name));
    }
    env.set(name, &shown.to_string());
    env.set("OPTIND", &next.0.to_string());
    env.set("OPTPOS", &next.1.to_string());
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_numbers_as_c_does() {
        assert_eq!(exponent(1234.5, 2), "1.23e+03");
        assert_eq!(
            [general(0.0001, 6), general(1_000_000.0, 6), general(1.5, 6)],
            ["0.0001", "1e+06", "1.5"]
        );
        assert_eq!(
            [quote("a.b"), quote("a b"), quote("it's"), quote("")],
            ["a.b", "'a b'", "'it'\\''s'", "''"]
        );
        assert_eq!(["\\n", "\\x41b", "\\0101", "\\q", "\\"].map(escape_length), [2, 4, 5, 2, 1]);
    }
}
