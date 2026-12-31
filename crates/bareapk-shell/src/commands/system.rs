//! Commands about the device and its process.

use std::time::Duration;

use bareapk_control::Request;
use bareapk_os::Time;
use bareapk_os::abi::{CLOCK_REALTIME, CLOCK_THREAD_CPUTIME_ID};

use super::list::{human, user_name};
use crate::io::{Done, Lines, Stop};
use crate::options::Options;
use crate::pattern::Pattern;
use crate::run::Env;
use crate::time::{Date, local, parse};

pub(crate) fn now(env: &Env) -> Time {
    let nanos = env.os().clock_gettime(CLOCK_REALTIME).unwrap_or(0);
    Time { sec: nanos.div_euclid(1_000_000_000), nsec: nanos.rem_euclid(1_000_000_000) }
}

pub(super) fn local_time(env: &Env, at: i64) -> Date {
    local(env.os(), env.get("TZ").as_deref(), at)
}

/// Seconds since 1970 of a date that somebody wrote. It counts as one of UTC.
pub(super) fn read_date(text: &str) -> Option<i64> {
    parse(text, 0)
}

pub(super) fn date(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "date", arguments, "d:D:r:uIs:", &[("date", 'd'), ("utc", 'u')])?;
    let mut time = now(env);
    if options.has('s') {
        return env.fail(1, "date: cannot set date: Operation not permitted");
    }
    if let Some(file) = options.value('r') {
        match env.stat(file) {
            Ok(stat) => time = stat.mtime,
            Err(e) => return env.fail(1, format!("date: {file}: {}", e.message())),
        }
    } else if let Some(text) = options.value('d') {
        let offset = if options.has('u') { 0 } else { local_time(env, time.sec).offset };
        match parse(text, offset) {
            Some(sec) => time = Time { sec, nsec: 0 },
            None => return env.fail(1, format!("date: bad date '{text}'")),
        }
    }
    let mut date = if options.has('u') { Date::new(time.sec, 0, "UTC") } else { local_time(env, time.sec) };
    date.nanos = time.nsec as u32;
    let format = match options.rest.first() {
        Some(format) => match format.strip_prefix('+') {
            Some(format) => format,
            None => return env.fail(1, "date: cannot set date: Operation not permitted"),
        },
        None if options.has('I') => "%F",
        None => "%a %b %e %H:%M:%S %Z %Y",
    };
    env.print(date.format(format) + "\n")?;
    Ok(0)
}

pub(super) fn getprop(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "getprop", arguments, "TZ", &[])?;
    match options.rest.first() {
        Some(name) => {
            let value = env.os().property(name).or_else(|| options.rest.get(1).cloned());
            env.print(value.unwrap_or_default() + "\n")?;
        }
        None => {
            let mut all = env.os().properties();
            all.sort();
            env.print(all.iter().map(|(n, v)| format!("[{n}]: [{v}]\n")).collect::<String>())?;
        }
    }
    Ok(0)
}

pub(super) fn setprop(env: &mut Env, arguments: &[String]) -> Done {
    let [name, value] = arguments else { return env.fail(1, "setprop: Needs 2 arguments") };
    match env.os().set_property(name, value) {
        Ok(()) => Ok(0),
        Err(e) => env.fail(1, format!("Failed to set property '{name}' to '{value}': {}", e.message())),
    }
}

pub(super) fn id(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "id", arguments, "nGgruZ", &[])?;
    let (uid, name) = (env.user.uid, env.user.name);
    if options.has('Z') {
        env.print(if uid == 0 { "u:r:su:s0\n" } else { "u:r:shell:s0\n" })?;
        return Ok(0);
    }
    let groups: &[u32] = match uid {
        2000 => &[2000, 1004, 1007, 1011, 1015, 1028, 1078, 1079, 3001, 3002, 3003, 3006, 3009, 3011, 3012],
        _ => &[],
    };
    let named = |id: u32| {
        let name = match id {
            1004 => "input",
            1007 => "log",
            1011 => "adb",
            1028 => "sdcard_r",
            1079 => "ext_obb_rw",
            3001 => "net_bt_admin",
            3002 => "net_bt",
            3003 => "inet",
            3006 => "net_bw_stats",
            3009 => "readproc",
            3011 => "uhid",
            3012 => "readtracefs",
            _ if id == uid => name,
            _ => return user_name(id),
        };
        name.to_owned()
    };
    let show = |id: u32| if options.has('n') { named(id) } else { id.to_string() };
    let text = if options.has('G') {
        let all = if groups.is_empty() { vec![uid] } else { groups.to_vec() };
        all.into_iter().map(show).collect::<Vec<_>>().join(" ")
    } else if options.has('u') || options.has('g') {
        show(uid)
    } else {
        let all = if groups.is_empty() { vec![uid] } else { groups.to_vec() };
        let groups: Vec<String> = all.into_iter().map(|g| format!("{g}({})", named(g))).collect();
        let context = if uid == 0 { "u:r:su:s0" } else { "u:r:shell:s0" };
        format!("uid={uid}({name}) gid={uid}({name}) groups={} context={context}", groups.join(","))
    };
    env.print(text + "\n")?;
    Ok(0)
}

pub(super) fn uname(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "uname", arguments, "amnorsv", &[])?;
    let u = env.os().uname();
    let all = options.has('a');
    let parts = [
        ('s', u.sysname),
        ('n', u.nodename),
        ('r', u.release),
        ('v', u.version),
        ('m', u.machine),
        ('o', "Toybox".to_owned()),
    ];
    let none = !parts.iter().any(|(c, _)| options.has(*c));
    let shown: Vec<String> = parts
        .into_iter()
        .filter(|(c, _)| all || options.has(*c) || (none && *c == 's'))
        .map(|(_, v)| v)
        .collect();
    env.print(shown.join(" ") + "\n")?;
    Ok(0)
}

pub(super) fn nproc(env: &mut Env, _arguments: &[String]) -> Done {
    env.print(format!("{}\n", env.os().cpu_count()))?;
    Ok(0)
}

pub(super) fn uptime(env: &mut Env, arguments: &[String]) -> Done {
    let info = env.os().sysinfo();
    if arguments.iter().any(|a| a == "-s") {
        let start = now(env).sec - info.uptime;
        env.print(local_time(env, start).format("%F %T\n"))?;
        return Ok(0);
    }
    let (days, hours, minutes) = (info.uptime / 86_400, info.uptime / 3600 % 24, info.uptime / 60 % 60);
    let days = match days {
        0 => String::new(),
        1 => "1 day, ".into(),
        n => format!("{n} days, "),
    };
    let since = if hours > 0 { format!("{hours:2}:{minutes:02}") } else { format!("{minutes} min") };
    let time = local_time(env, now(env).sec).format("%H:%M:%S");
    let [a, b, c] = info.loads;
    env.print(format!(" {time} up {days}{since},  0 users,  load average: {a:.2}, {b:.2}, {c:.2}\n"))?;
    Ok(0)
}

pub(super) fn free(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "free", arguments, "bkmgth", &[])?;
    let info = env.os().sysinfo();
    let unit = match options.last_of("bkmgt") {
        Some('k') => 10,
        Some('m') => 20,
        Some('g') => 30,
        Some('t') => 40,
        _ => 0,
    };
    let show = |n: u64| if options.has('h') { human(n) } else { (n >> unit).to_string() };
    let used = info.total_ram.saturating_sub(info.free_ram);
    let mut out = format!("{:>20}{:>16}{:>16}{:>16}{:>16}\n", "total", "used", "free", "shared", "buffers");
    let (total, free) = (show(info.total_ram), show(info.free_ram));
    out += &format!("Mem: {total:>15}{:>16}{free:>16}{:>16}{:>16}\n", show(used), 0, 0);
    let cached = info.available_ram.saturating_sub(info.free_ram);
    out += &format!(
        "-/+ buffers/cache:{:>18}{:>16}\n",
        show(used.saturating_sub(cached)),
        show(info.available_ram)
    );
    let swap = info.total_swap - info.free_swap.min(info.total_swap);
    out += &format!("Swap:{:>15}{:>16}{:>16}\n", show(info.total_swap), show(swap), show(info.free_swap));
    env.print(out)?;
    Ok(0)
}

pub(super) fn df(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "df", arguments, "Hahikt:P", &[])?;
    let places = if options.rest.is_empty() {
        vec!["/".to_owned(), "/data".into(), "/storage/emulated".into()]
    } else {
        options.rest.clone()
    };
    let head = if options.has('h') { "Size  Used Avail" } else { " 1K-blocks      Used Available" };
    env.print(format!("{:<20} {head} Use% Mounted on\n", "Filesystem"))?;
    let mut code = 0;
    for place in places {
        let s = match env.os().statfs(env.path(&place)) {
            Ok(s) => s,
            Err(e) => {
                code = env.fail(1, format!("df: {place}: {}", e.message()))?;
                continue;
            }
        };
        let (size, free) = (s.blocks * s.bsize, s.bavail * s.bsize);
        let used = size.saturating_sub(s.bfree * s.bsize);
        let percent = (used * 100).checked_div(used + free).unwrap_or(0);
        let device = if place.starts_with("/storage") { "/dev/fuse" } else { "/dev/block/dm-0" };
        let numbers = if options.has('h') {
            format!("{:>4} {:>5} {:>5}", human(size), human(used), human(free))
        } else {
            format!("{:>10} {:>9} {:>9}", size >> 10, used >> 10, free >> 10)
        };
        env.print(format!("{device:<20} {numbers} {percent:>3}% {place}\n"))?;
    }
    Ok(code)
}

pub(super) fn mount(env: &mut Env, _arguments: &[String]) -> Done {
    match env.open("/proc/mounts").map(|input| input.all()) {
        Ok(Ok(text)) => {
            let text = String::from_utf8_lossy(&text).into_owned();
            for line in text.lines() {
                let parts: Vec<&str> = line.split(' ').collect();
                if let [device, place, kind, options, ..] = parts[..] {
                    env.print(format!("{device} on {place} type {kind} ({options})\n"))?;
                }
            }
            Ok(0)
        }
        _ => env.fail(1, "mount: /proc/mounts: No such file or directory"),
    }
}

/// A process of the device. At each time an app has one, which can also belong to another package, such as tests.
struct Process {
    pid: i32,
    uid: u32,
    name: String,
}

fn processes(env: &Env) -> Vec<Process> {
    let os = env.os();
    vec![Process { pid: os.getpid(), uid: env.device.app().uid, name: os.process_name() }]
}

pub(super) fn ps(env: &mut Env, arguments: &[String]) -> Done {
    // `ps aux` is written without a sign.
    let arguments: Vec<String> = arguments.iter().filter(|a| *a != "aux" && *a != "ax").cloned().collect();
    let options = Options::read(env, "ps", &arguments, "AadefglnTwZG:O:o:p:s:t:U:u:k:M", &[("pid", 'p')])?;
    let fields: Vec<String> = match options.value('o') {
        Some(fields) => {
            fields.split([',', ' ']).map(|f| f.split('=').next().unwrap_or(f).to_uppercase()).collect()
        }
        None if options.has('f') => {
            ["UID", "PID", "PPID", "C", "STIME", "TTY", "TIME", "CMD"].map(str::to_owned).to_vec()
        }
        None => {
            ["USER", "PID", "PPID", "VSZ", "RSS", "WCHAN", "ADDR", "S", "NAME"].map(str::to_owned).to_vec()
        }
    };
    let memory = env.os().memory_use();
    let mut rows = vec![fields.clone()];
    for p in processes(env) {
        let wanted = |letter: char, value: String| {
            options.value(letter).is_none_or(|list| list.split([',', ' ']).any(|v| v == value))
        };
        if !wanted('p', p.pid.to_string())
            || !wanted('u', user_name(p.uid)) && !wanted('u', p.uid.to_string())
        {
            continue;
        }
        let mut threads = vec![(p.pid.to_string(), p.name.clone())];
        if options.has('T') {
            threads.clear();
            for tid in env.names_in("/proc/self/task") {
                let name = env.open(&format!("/proc/self/task/{tid}/comm")).map(|input| input.all());
                let name = name.ok().and_then(Result::ok).unwrap_or_default();
                threads.push((tid, String::from_utf8_lossy(&name).trim().to_owned()));
            }
        }
        for (tid, thread) in threads {
            let value = |field: &String| match field.as_str() {
                "USER" => user_name(p.uid),
                "UID" if options.has('f') => user_name(p.uid),
                "UID" => p.uid.to_string(),
                "PID" => p.pid.to_string(),
                "TID" => tid.clone(),
                "PPID" | "C" | "WCHAN" | "ADDR" => "0".into(),
                "VSZ" | "VSIZE" => (memory.virtual_size >> 10).to_string(),
                "RSS" => (memory.resident >> 10).to_string(),
                "S" | "STAT" => "S".into(),
                "CMD" if options.has('T') => thread.clone(),
                "NAME" | "CMD" | "ARGS" | "CMDLINE" | "COMM" => p.name.clone(),
                "TTY" => "?".into(),
                "STIME" | "TIME" => "00:00:00".into(),
                "LABEL" => "u:r:untrusted_app:s0:c100,c256,c512,c768".into(),
                _ => "-".into(),
            };
            rows.push(fields.iter().map(value).collect());
        }
    }
    let widths: Vec<usize> =
        (0..fields.len()).map(|i| rows.iter().map(|r| r[i].len()).max().unwrap_or(0)).collect();
    let mut out = String::new();
    for row in rows {
        let last = row.len() - 1;
        for (i, cell) in row.iter().enumerate() {
            let is_number = cell.bytes().all(|b| b.is_ascii_digit())
                || ["PID", "PPID", "VSZ", "RSS", "TID"].contains(&cell.as_str());
            out += &match i {
                _ if i == last => format!("{cell}\n"),
                _ if is_number => format!("{cell:>w$} ", w = widths[i]),
                _ => format!("{cell:<w$} ", w = widths[i]),
            };
        }
    }
    env.print(out)?;
    Ok(0)
}

pub(super) fn pgrep(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "pgrep", arguments, "aflnosvxLd:G:P:g:s:t:U:u:", &[])?;
    let names = &options.rest;
    let fits = |name: &str| {
        names.iter().any(|wanted| {
            name == wanted
                || (options.has('f') && name.contains(wanted.as_str()))
                || Pattern::new(wanted).matches(name)
        })
    };
    let found: Vec<Process> = processes(env).into_iter().filter(|p| fits(&p.name)).collect();
    for p in &found {
        let name = if options.has('l') { format!(" {}", p.name) } else { String::new() };
        env.print(format!("{}{name}\n", p.pid))?;
    }
    Ok(i32::from(found.is_empty()))
}

const SIGNALS: [(&str, i32); 10] = [
    ("HUP", 1),
    ("INT", 2),
    ("QUIT", 3),
    ("ABRT", 6),
    ("KILL", 9),
    ("USR1", 10),
    ("TERM", 15),
    ("CONT", 18),
    ("STOP", 19),
    ("0", 0),
];

pub(super) fn kill(env: &mut Env, arguments: &[String]) -> Done {
    let mut signal = 15;
    let mut pids = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let name = match argument.strip_prefix('-') {
            Some("l") => {
                let names: Vec<&str> = SIGNALS.iter().filter(|s| s.1 > 0).map(|s| s.0).collect();
                env.print(names.join(" ") + "\n")?;
                return Ok(0);
            }
            Some("s" | "n") => arguments.next().map_or("", String::as_str),
            Some(name) => name,
            None => {
                pids.push(argument.clone());
                continue;
            }
        };
        let name = name.trim_start_matches("SIG");
        let known = SIGNALS.iter().find(|(n, number)| *n == name || number.to_string() == name);
        match known {
            Some((_, number)) => signal = *number,
            None => return env.fail(1, format!("kill: bad signal '{name}'")),
        }
    }
    let own = env.os().getpid().to_string();
    let mut code = 0;
    for pid in pids {
        if pid != own {
            code = env.fail(1, format!("kill: bad pid '{pid}': No such process"))?;
            continue;
        }
        let request = match signal {
            0 | 10 => continue,
            3 => {
                env.device.log_stacks();
                continue;
            }
            18 => Request::Resume,
            19 => Request::Pause,
            _ => Request::Stop,
        };
        if let Err(e) = env.device.ask(request) {
            code = env.fail(1, format!("kill: {}", e.message))?;
        }
    }
    Ok(code)
}

pub(super) fn printenv(env: &mut Env, arguments: &[String]) -> Done {
    if arguments.is_empty() {
        let out: String = env.environment().map(|(n, v)| format!("{n}={v}\n")).collect();
        env.print(out)?;
        return Ok(0);
    }
    let mut code = 0;
    for name in arguments {
        match env.get(name) {
            Some(value) => env.print(value + "\n")?,
            None => code = 1,
        }
    }
    Ok(code)
}

pub(super) fn env(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read_first(env, "env", arguments, "i0u:")?;
    let mut inner = env.clone();
    if options.has('i') {
        let names: Vec<String> = inner.environment().map(|(n, _)| n.clone()).collect();
        names.iter().for_each(|n| inner.unset(n));
    }
    options.values('u').for_each(|n| inner.unset(n));
    let count = options.rest.iter().take_while(|a| a.contains('=')).count();
    for pair in &options.rest[..count] {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        inner.export(name, value);
    }
    if count == options.rest.len() {
        printenv(&mut inner, &[])
    } else {
        inner.run_words(&options.rest[count..])
    }
}

/// `5`, `0.5`, `2m`.
fn duration(text: &str) -> Option<Duration> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "" | "s" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86_400.0,
        _ => return None,
    };
    digits.parse::<f64>().ok().and_then(|n| Duration::try_from_secs_f64(n * unit).ok())
}

pub(super) fn sleep(env: &mut Env, arguments: &[String]) -> Done {
    let times: Option<Vec<Duration>> = arguments.iter().map(|a| duration(a)).collect();
    let Some(times) = times.filter(|t| !t.is_empty()) else { return env.fail(1, "sleep: bad time") };
    let end = std::time::Instant::now().checked_add(times.iter().sum());
    loop {
        env.check()?;
        let left = end.map_or(Duration::MAX, |end| end.saturating_duration_since(std::time::Instant::now()));
        if left.is_zero() {
            return Ok(0);
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

pub(super) fn time(env: &mut Env, arguments: &[String]) -> Done {
    let clock = |env: &Env| env.os().clock_gettime(CLOCK_THREAD_CPUTIME_ID).unwrap_or(0);
    let (start, before) = (std::time::Instant::now(), clock(env));
    let arguments = arguments.strip_prefix(&["-p".to_owned()][..]).unwrap_or(arguments);
    let done = env.run_words(arguments);
    let show = |seconds: f64| format!("{}m{:05.2}s", (seconds / 60.0) as u64, seconds % 60.0);
    let (real, user) = (start.elapsed().as_secs_f64(), (clock(env) - before) as f64 / 1e9);
    env.complain(format!("{:>9} real {:>9} user {:>9} system", show(real), show(user), show(0.0)));
    done
}

pub(super) fn timeout(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read_first(env, "timeout", arguments, "k:s:vi")?;
    let Some(time) = options.rest.first().and_then(|t| duration(t)) else {
        return env.fail(125, "timeout: bad time");
    };
    let mut inner = env.clone();
    inner.stopped = Default::default();
    let (stop, outer) = (inner.stopped.clone(), env.stopped.clone());
    let (tell, told) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let watch = scope.spawn(move || {
            use std::sync::atomic::Ordering::Relaxed;
            let end = std::time::Instant::now().checked_add(time);
            loop {
                let over = end.is_some_and(|end| std::time::Instant::now() >= end);
                if over || outer.load(Relaxed) {
                    stop.store(true, Relaxed);
                    return over;
                }
                match told.recv_timeout(Duration::from_millis(20)) {
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    _ => return false,
                }
            }
        });
        let done = inner.run_words(&options.rest[1..]);
        drop(tell);
        let over = watch.join().unwrap_or(false);
        match done {
            Err(Stop::Closed) if over => Ok(124),
            done => done,
        }
    })
}

pub(super) fn xargs(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read_first(env, "xargs", arguments, "0prtI:n:s:E:L:P:")?;
    let words = if options.rest.is_empty() { vec!["echo".to_owned()] } else { options.rest.clone() };
    let mut items: Vec<String> = Vec::new();
    if options.has('0') {
        let data = env.io.input.all().unwrap_or_default();
        let parts = data.split(|b| *b == 0).filter(|p| !p.is_empty());
        items.extend(parts.map(|p| String::from_utf8_lossy(p).into_owned()));
    } else {
        let mut lines = Lines::new(env.io.input.clone());
        while let Some(line) = lines.next() {
            let line = String::from_utf8_lossy(&line).trim_end_matches('\n').to_owned();
            if options.has('I') {
                items.extend(Some(line.trim().to_owned()).filter(|l| !l.is_empty()));
                continue;
            }
            let (mut item, mut quote, mut open) = (String::new(), None, false);
            let mut letters = line.chars();
            while let Some(letter) = letters.next() {
                match (letter, quote) {
                    (c, Some(q)) if c == q => quote = None,
                    ('\'' | '"', None) => (quote, open) = (Some(letter), true),
                    ('\\', None) => {
                        item.extend(letters.next());
                        open = true;
                    }
                    (c, None) if c.is_whitespace() => {
                        if std::mem::take(&mut open) {
                            items.push(std::mem::take(&mut item));
                        }
                    }
                    (c, _) => {
                        item.push(c);
                        open = true;
                    }
                }
            }
            if open {
                items.push(item);
            }
        }
    }
    let mut inner = env.clone();
    inner.io.input = crate::io::Input::nothing();
    let mut run = |command: Vec<String>| {
        if options.has('t') {
            inner.complain(command.join(" "));
        }
        let code = match inner.run_words(&command) {
            Err(Stop::Closed) => return Err(Stop::Closed),
            done => crate::code(done),
        };
        Ok(if code == 0 { 0 } else { 123 })
    };
    let mut code = 0;
    if let Some(mark) = options.value('I') {
        for item in items {
            code = run(words.iter().map(|w| w.replace(mark, &item)).collect())?.max(code);
        }
        return Ok(code);
    }
    if items.is_empty() {
        return if options.has('r') { Ok(0) } else { run(words) };
    }
    let most = options.number(env, "xargs", 'n', 5000)?.max(1) as usize;
    for chunk in items.chunks(most) {
        code = run(words.iter().chain(chunk).cloned().collect())?.max(code);
    }
    Ok(code)
}

pub(super) fn top(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "top", arguments, "bHd:k:m:n:O:o:p:qs:u:", &[])?;
    let turns = options.number(env, "top", 'n', if options.has('b') { 1 } else { 3 })?.max(1);
    let wait = options.value('d').and_then(duration).unwrap_or(Duration::from_secs(3));
    let cpu = |env: &Env| match env.device.ask(Request::Stats) {
        Ok((bareapk_control::Reply::Stats(stats), _)) => (stats.cpu_ms, stats.uptime_ms),
        _ => (0, 0),
    };
    let mut before = cpu(env);
    for turn in 0..turns {
        std::thread::sleep(if turn == 0 { Duration::from_millis(200) } else { wait });
        env.check()?;
        let (cpu_ms, uptime_ms) = cpu(env);
        let passed = uptime_ms.saturating_sub(before.1).max(1);
        let used = cpu_ms.saturating_sub(before.0) as f64 * 100.0 / passed as f64;
        before = (cpu_ms, uptime_ms);
        let (info, memory) = (env.os().sysinfo(), env.os().memory_use());
        let mut out = String::from("Tasks: 1 total,   1 running,   0 sleeping,   0 stopped,   0 zombie\n");
        out += &format!(
            "  Mem: {:>8}K total, {:>8}K used, {:>8}K free\n",
            info.total_ram >> 10,
            (info.total_ram - info.free_ram.min(info.total_ram)) >> 10,
            info.free_ram >> 10
        );
        out += "  PID USER         PR  NI VIRT  RES  SHR S[%CPU] %MEM     TIME+ ARGS\n";
        for p in processes(env) {
            let share = memory.resident as f64 * 100.0 / info.total_ram.max(1) as f64;
            let seconds = cpu_ms as f64 / 1000.0;
            out += &format!(
                "{:>5} {:<12} 10 -10 {:>4} {:>4}    0 S {used:>5.1} {share:>5.1} {:>3}:{:05.2} {}\n",
                p.pid,
                user_name(p.uid),
                human(memory.virtual_size),
                human(memory.resident),
                seconds as u64 / 60,
                seconds % 60.0,
                p.name
            );
        }
        env.print(out)?;
    }
    Ok(0)
}

pub(super) fn toybox(env: &mut Env, arguments: &[String]) -> Done {
    if arguments.is_empty() {
        let names: Vec<&str> = super::names().collect();
        env.print(names.join(" ") + "\n")?;
        return Ok(0);
    }
    env.run_words(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_durations() {
        assert_eq!(
            [duration("2"), duration("0.5"), duration("1m")],
            [2000, 500, 60_000].map(|m| Some(Duration::from_millis(m)))
        );
        assert_eq!([duration("x"), duration("-1"), duration("1y")], [None; 3]);
    }
}
