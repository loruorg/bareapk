//! `logcat` and `log`.

use std::time::Duration;

use bareapk_control::{LogLevel, LogLine};

use crate::device::Logged;
use crate::io::Done;
use crate::options::Options;
use crate::run::Env;

/// The letters of the levels in their order.
const LETTERS: &str = "VDIWEF";

/// The tag of what BareAPK itself says. An app reads only its own lines, as on a phone.
const OF_SYSTEM: &str = "BareAPK";

fn level(letter: char) -> Option<usize> {
    if letter == '*' { Some(0) } else { "VDIWEFS".find(letter.to_ascii_uppercase()) }
}

fn level_of(line: &LogLine) -> usize {
    LETTERS.find(line.level.letter()).unwrap_or(0)
}

/// `Tag:I` and `*:S`: the lowest level for each tag.
struct Filter {
    tags: Vec<(String, usize)>,
    others: usize,
}

impl Filter {
    fn read(words: &[String]) -> Option<Filter> {
        let mut out = Filter { tags: Vec::new(), others: 0 };
        for word in words.iter().flat_map(|w| w.split_whitespace()) {
            let (tag, lowest) = match word.rsplit_once(':') {
                Some((tag, lowest)) => (tag, level(lowest.chars().next().unwrap_or('V'))?),
                None => (word, 0),
            };
            if tag == "*" { out.others = lowest } else { out.tags.push((tag.to_owned(), lowest)) }
        }
        Some(out)
    }

    fn fits(&self, line: &LogLine) -> bool {
        let known = self.tags.iter().rev().find(|(tag, _)| *tag == line.tag);
        level_of(line) >= known.map_or(self.others, |(_, lowest)| *lowest)
    }
}

/// How a line is written.
struct Style {
    format: String,
    year: bool,
    epoch: bool,
    utc: bool,
    uid: Option<u32>,
}

impl Style {
    fn write(&self, env: &Env, logged: &Logged) -> String {
        let Logged { pid, line, .. } = logged;
        let (sec, ms) = ((line.time_ms / 1000) as i64, line.time_ms % 1000);
        let time = if self.epoch {
            format!("{sec:>10}.{ms:03}")
        } else {
            let date = if self.utc {
                crate::time::Date::new(sec, 0, "UTC")
            } else {
                crate::time::local(env.os(), None, sec)
            };
            date.format(if self.year { "%Y-%m-%d %H:%M:%S" } else { "%m-%d %H:%M:%S" }) + &format!(".{ms:03}")
        };
        let (letter, tag, tid) = (line.level.letter(), &line.tag, line.thread);
        let uid = self.uid.map(|u| format!("{u:>5} ")).unwrap_or_default();
        let head = match self.format.as_str() {
            "brief" => format!("{letter}/{tag:<8}({pid:>5}): "),
            "tag" => format!("{letter}/{tag:<8}: "),
            "process" => format!("{letter}({pid:>5}) "),
            "thread" => format!("{letter}({pid:>5}:{tid:>5}) "),
            "raw" => String::new(),
            "time" => format!("{time} {letter}/{tag:<8}({pid:>5}): "),
            "long" => {
                return format!("[ {time} {uid}{pid:>5}:{tid:>5} {letter}/{tag:<8} ]\n{}\n\n", line.message);
            }
            _ => format!("{time} {uid}{pid:>5} {tid:>5} {letter} {tag:<8}: "),
        };
        // Each line of a message has the head.
        let message = line.message.strip_suffix('\n').unwrap_or(&line.message);
        message.split('\n').map(|part| format!("{head}{part}\n")).collect()
    }
}

pub(super) fn logcat(env: &mut Env, arguments: &[String]) -> Done {
    let long = [
        ("format", 'v'),
        ("buffer", 'b'),
        ("clear", 'c'),
        ("pid", 'P'),
        ("regex", 'e'),
        ("max-count", 'm'),
        ("print", 'k'),
        ("uid", 'U'),
        ("last", 'L'),
        ("dividers", 'D'),
    ];
    let options = Options::read(env, "logcat", arguments, "v:b:cdt:T:gG:e:m:s:P:U:f:r:n:SLDBpkw", &long)?;
    if options.has('c') {
        env.device.clear_logs();
        return Ok(0);
    }
    if options.has('g') {
        let text = "ring buffer is 256 KiB (256 KiB consumed), max entry is 5120 B, max payload is 4068 B";
        env.print(["main", "system", "crash"].map(|name| format!("{name}: {text}\n")).concat())?;
        return Ok(0);
    }
    if options.has('G') || options.has('p') || options.has('S') {
        return Ok(0);
    }
    // The app writes only to the main buffer, and its crashes to `crash`.
    let buffers: Vec<&str> = options.values('b').flat_map(|b| b.split(',')).collect();
    let has = |name: &str| {
        buffers.is_empty()
            || buffers.contains(&name)
            || buffers.contains(&"all")
            || buffers.contains(&"default")
    };
    let only_crashes = !has("main") && !has("system") && has("crash");
    if !only_crashes && !has("main") && !has("system") {
        return Ok(0);
    }
    let words: Vec<String> =
        options.values('s').map(str::to_owned).chain(options.rest.iter().cloned()).collect();
    let words = if words.is_empty() { env.get("ANDROID_LOG_TAGS").into_iter().collect() } else { words };
    let Some(mut filter) = Filter::read(&words) else {
        return env.fail(1, format!("logcat: Invalid filter expression '{}'", words.join(" ")));
    };
    if options.has('s') && !words.iter().any(|w| w.starts_with("*:")) {
        filter.others = LETTERS.len();
    }
    let pattern = match options.value('e').map(|e| crate::commands::regular::extended(e, false)).transpose() {
        Ok(pattern) => pattern,
        Err(error) => return env.fail(1, format!("logcat: {error}")),
    };
    let mut style = Style { format: "threadtime".into(), year: false, epoch: false, utc: false, uid: None };
    for format in options.values('v').flat_map(|v| v.split(',')) {
        match format {
            "year" => style.year = true,
            "epoch" => style.epoch = true,
            "UTC" => style.utc = true,
            "uid" => style.uid = Some(env.device.app().uid),
            "color" | "descriptive" | "usec" | "nsec" | "printable" | "monotonic" | "zone" => {}
            "brief" | "tag" | "process" | "thread" | "raw" | "time" | "threadtime" | "long" => {
                style.format = format.to_owned();
            }
            _ => return env.fail(1, format!("logcat: Invalid parameter \"{format}\" to -v")),
        }
    }
    let of_process = |logged: &Logged| options.value('P').is_none_or(|pid| pid == logged.pid.to_string());
    let output = match options.value('f') {
        Some(file) => match env.create(file, true) {
            Ok(output) => output,
            Err(e) => {
                return env.fail(1, format!("logcat: couldn't open output file {file}: {}", e.message()));
            }
        },
        None => env.io.output.clone(),
    };
    let since = options.value('t').or(options.value('T'));
    let last = since.and_then(|s| s.parse::<usize>().ok());
    let start = since.filter(|_| last.is_none()).and_then(|s| read_time(env, s));
    if since.is_some() && last.is_none() && start.is_none() {
        return env.fail(1, format!("logcat: -t \"{}\" not in time format", since.unwrap_or_default()));
    }
    let is_app = env.user.uid >= bareapk_os::FIRST_APP;
    let fits = |logged: &Logged| {
        let line = &logged.line;
        !foreign
            && !(is_app && line.tag == OF_SYSTEM)
            && filter.fits(line)
            && (!only_crashes || line.tag == "AndroidRuntime" || line.level == LogLevel::Fatal)
            && start.is_none_or(|start| line.time_ms >= start)
            && pattern.as_ref().is_none_or(|p| p.is_match(line.message.as_bytes()))
    };
    let mut left = options.number(env, "logcat", 'm', i64::MAX)?;
    let ends = options.has('d') || options.has('t') || options.has('L');
    let mut seen = 0;
    let mut known: Vec<Logged> = env.device.logs(0, Duration::ZERO);
    if let Some(newest) = known.last() {
        seen = newest.number;
    }
    known.retain(of_process);
    let has_process = options.value('P').is_none() || !known.is_empty();
    known.retain(fits);
    if let Some(last) = last {
        known.drain(..known.len().saturating_sub(last));
    }
    if style.format != "raw" && has_process {
        output.write(b"--------- beginning of main\n")?;
    }
    loop {
        for logged in &known {
            if left <= 0 {
                return Ok(0);
            }
            output.write(style.write(env, logged).as_bytes())?;
            left -= 1;
        }
        if ends || left <= 0 {
            return Ok(0);
        }
        env.check()?;
        output.check()?;
        known = env.device.logs(seen, Duration::from_millis(200));
        if let Some(newest) = known.last() {
            seen = newest.number;
        }
        known.retain(|logged| of_process(logged) && fits(logged));
    }
}

/// `01-31 12:00:00.000`, `2024-01-31 12:00:00.000` or seconds since 1970, in milliseconds.
fn read_time(env: &Env, text: &str) -> Option<u64> {
    let ms = text
        .rsplit_once('.')
        .and_then(|(_, ms)| format!("{ms:0<3}").get(..3)?.parse::<u64>().ok())
        .unwrap_or(0);
    let whole = text.split('.').next()?;
    if let Ok(seconds) = whole.parse::<u64>() {
        return Some(seconds * 1000 + ms);
    }
    let now = crate::commands::now(env).sec;
    let today = crate::time::local(env.os(), None, now);
    let date = whole.split(' ').next()?;
    let whole =
        if date.matches('-').count() == 1 { format!("{}-{whole}", today.year) } else { whole.to_owned() };
    crate::time::parse(&whole, today.offset).and_then(|s| u64::try_from(s).ok()).map(|s| s * 1000 + ms)
}

/// `log -p W -t tag text` writes to the log.
pub(super) fn log(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read_first(env, "log", arguments, "b:p:t:")?;
    let letter = options.value('p').and_then(|p| p.chars().next()).unwrap_or('I').to_ascii_uppercase();
    let level = match letter {
        'V' => LogLevel::Verbose,
        'D' => LogLevel::Debug,
        'I' => LogLevel::Info,
        'W' => LogLevel::Warn,
        'E' => LogLevel::Error,
        'F' => LogLevel::Fatal,
        _ => return env.fail(1, format!("log: bad -p '{letter}'")),
    };
    let text = if options.rest.is_empty() {
        String::from_utf8_lossy(&env.io.input.all().unwrap_or_default()).trim_end().to_owned()
    } else {
        options.rest.join(" ")
    };
    env.device.log(level, options.value('t').unwrap_or("shell"), &text);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_by_tag_and_level() {
        let line = |tag: &str, level| LogLine {
            time_ms: 0,
            level,
            tag: tag.into(),
            message: String::new(),
            thread: 1,
        };
        let filter = Filter::read(&["App:I".into(), "*:S".into()]).unwrap();
        assert!(filter.fits(&line("App", LogLevel::Info)) && !filter.fits(&line("App", LogLevel::Debug)));
        assert!(!filter.fits(&line("Other", LogLevel::Fatal)));
        assert!(Filter::read(&[]).unwrap().fits(&line("a", LogLevel::Verbose)));
        assert!(Filter::read(&["a:Q".into()]).is_none());
    }
}
