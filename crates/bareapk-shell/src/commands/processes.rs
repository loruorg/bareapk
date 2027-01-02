//! `ps`, `pgrep`, `kill` and their relatives.

use std::sync::Arc;

use bareapk_control::Request;

use super::list::user_name;
use super::regular;
use crate::io::Done;
use crate::options::Options;
use crate::run::Env;
use crate::tasks::Task;

/// A process of the device. Packages can share the first one, and then each of them counts here with its name, because
/// tools look for it. Each program that they have started is one, and each command that goes on counts as one too.
pub(crate) struct Process {
    pub pid: i32,
    pub uid: u32,
    pub name: String,
    /// The name with the arguments.
    line: String,
    task: Option<Arc<Task>>,
    /// A program of the app.
    is_program: bool,
}

/// What the kernel knows of a program of the app.
fn program(env: &Env, pid: i32) -> Option<Process> {
    let read = |file: &str| env.open(&format!("/proc/{pid}/{file}")).ok()?.all().ok();
    let words = read("cmdline")?;
    let words: Vec<_> = words.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
    let line = words.join(" ").trim_end().to_owned();
    let name = words[0].rsplit('/').next().unwrap_or("").to_owned();
    let uid = env.stat(&format!("/proc/{pid}")).ok()?.uid;
    Some(Process { pid, uid, name, line, task: None, is_program: true })
}

/// The process that has started another one.
fn parent(env: &Env, pid: i32) -> Option<String> {
    let status = env.open(&format!("/proc/{pid}/status")).ok()?.all().ok()?;
    let status = String::from_utf8_lossy(&status).into_owned();
    status.lines().find_map(|line| line.strip_prefix("PPid:\t")).map(str::to_owned)
}

pub(crate) fn processes(env: &Env) -> Vec<Process> {
    let (os, own) = (env.os(), env.os().process_name());
    let mut names = env.device.running_in_first();
    // A tool can have the process of an app that was stopped, and the system goes on without the app.
    let is_stopped = !names.contains(&own) && env.device.packages().iter().any(|p| p.package == own);
    names.retain(|name| *name != own);
    if !is_stopped {
        names.insert(0, own);
    }
    let (pid, uid) = (os.getpid(), env.device.app().uid);
    let app = |name: String| Process { pid, uid, line: name.clone(), name, task: None, is_program: false };
    // The first process can have ended while others go on.
    let apps = names.into_iter().filter(|_| !os.is_over()).map(app);
    let numbers = env.names_in("/proc").into_iter().filter_map(|name| name.parse().ok());
    let programs = numbers.filter(|number| *number != pid).filter_map(|number| program(env, number));
    let programs: Vec<Process> = programs.collect();
    let tasks = env.device.tasks().list().into_iter().map(|task| Process {
        pid: task.pid,
        uid: task.uid,
        name: task.name().to_owned(),
        line: task.line.clone(),
        task: Some(task),
        is_program: false,
    });
    apps.chain(programs).chain(tasks).collect()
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
        if options.has('T') && p.task.is_none() {
            threads.clear();
            let folder = format!("/proc/{}/task", p.pid);
            for tid in env.names_in(&folder) {
                let name = env.open(&format!("{folder}/{tid}/comm")).map(|input| input.all());
                let name = name.ok().and_then(Result::ok).unwrap_or_default();
                threads.push((tid, String::from_utf8_lossy(&name).trim().to_owned()));
            }
        }
        let memory = env.os().memory_of(p.pid).unwrap_or_default();
        for (tid, thread) in threads {
            let value = |field: &String| match field.as_str() {
                "USER" => user_name(p.uid),
                "UID" if options.has('f') => user_name(p.uid),
                "UID" => p.uid.to_string(),
                "PID" => p.pid.to_string(),
                "TID" => tid.clone(),
                "PPID" => parent(env, p.pid).unwrap_or_else(|| "0".to_owned()),
                "C" | "WCHAN" | "ADDR" => "0".into(),
                "VSZ" | "VSIZE" => (memory.virtual_size >> 10).to_string(),
                "RSS" => (memory.resident >> 10).to_string(),
                "S" | "STAT" => "S".into(),
                "CMD" if options.has('T') => thread.clone(),
                "NAME" | "COMM" => p.name.clone(),
                "CMD" | "ARGS" | "CMDLINE" => p.line.clone(),
                "TTY" => "?".into(),
                "STIME" | "TIME" => "00:00:00".into(),
                "LABEL" => bareapk_os::context_of(p.uid),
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

/// The processes that a pattern fits. With `f` in the options it is compared with the whole command line.
fn found(env: &Env, command: &str, options: &Options) -> Result<Vec<Process>, String> {
    let Some(pattern) = options.rest.first() else { return Err(format!("{command}: no pattern")) };
    let pattern = regular::extended(pattern, false).map_err(|e| format!("{command}: {e}"))?;
    let fits = |p: &Process| {
        let text = if options.has('f') { &p.line } else { &p.name };
        let place = pattern.find(text.as_bytes());
        place.is_some_and(|m| !options.has('x') || m.len() == text.len()) != options.has('v')
    };
    Ok(processes(env).into_iter().filter(fits).collect())
}

pub(super) fn pgrep(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "pgrep", arguments, "aflnosvxLd:G:P:g:s:t:U:u:", &[])?;
    let mut found = match found(env, "pgrep", &options) {
        Ok(found) => found,
        Err(why) => return env.fail(1, why),
    };
    if options.has('n') {
        found.drain(..found.len().saturating_sub(1));
    } else if options.has('o') {
        found.truncate(1);
    }
    for p in &found {
        let text = if options.has('f') || options.has('a') { &p.line } else { &p.name };
        let name = if options.has('l') || options.has('a') { format!(" {text}") } else { String::new() };
        env.print(format!("{}{name}\n", p.pid))?;
    }
    Ok(i32::from(found.is_empty()))
}

pub(super) fn pidof(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "pidof", arguments, "sxo:", &[])?;
    let is_wanted = |p: &Process| options.rest.contains(&p.name);
    let mut found: Vec<String> =
        processes(env).into_iter().filter(is_wanted).map(|p| p.pid.to_string()).collect();
    if options.has('s') {
        found.truncate(1);
    }
    if found.is_empty() {
        return Ok(1);
    }
    env.print(found.join(" ") + "\n").map(|()| 0)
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

/// The number of a signal: `INT`, `SIGINT` or `2`.
fn signal(name: &str) -> Option<i32> {
    let name = name.trim_start_matches("SIG");
    SIGNALS.iter().find(|(n, number)| *n == name || number.to_string() == name).map(|(_, number)| *number)
}

/// Takes the signal out of arguments such as `-9`, `-SIGINT` or `-s INT`. Without one it is `TERM`.
fn take_signal(arguments: &[String], letters: &[&str]) -> Result<(i32, Vec<String>), String> {
    let (mut wanted, mut rest) = (15, Vec::new());
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let named = argument.strip_prefix('-').and_then(signal);
        if letters.contains(&argument.as_str()) {
            let name = arguments.next().map_or("", String::as_str);
            wanted = signal(name).ok_or(format!("bad signal '{name}'"))?;
        } else if let Some(number) = named {
            wanted = number;
        } else {
            rest.push(argument.clone());
        }
    }
    Ok((wanted, rest))
}

/// Sends a signal to a process. The app does what the signal does by itself.
fn send(env: &Env, process: &Process, signal: i32) -> Result<(), String> {
    if let Some(task) = &process.task {
        if !matches!(signal, 0 | 18 | 19) {
            task.send(signal);
        }
        return Ok(());
    }
    if process.is_program {
        return env.os().signal_child(process.pid, signal).map_err(|e| e.to_string());
    }
    let request = match signal {
        0 | 10 => return Ok(()),
        3 => {
            env.device.log_stacks();
            return Ok(());
        }
        18 => Request::Resume,
        19 => Request::Pause,
        _ => Request::Stop,
    };
    env.device.ask(request).map(drop).map_err(|e| e.message)
}

pub(super) fn kill(env: &mut Env, arguments: &[String]) -> Done {
    if arguments.first().is_some_and(|a| a == "-l") {
        let names: Vec<&str> = SIGNALS.iter().filter(|s| s.1 > 0).map(|s| s.0).collect();
        env.print(names.join(" ") + "\n")?;
        return Ok(0);
    }
    let (signal, pids) = match take_signal(arguments, &["-s", "-n"]) {
        Ok(taken) => taken,
        Err(why) => return env.fail(1, format!("kill: {why}")),
    };
    let all = processes(env);
    let mut code = 0;
    for pid in pids {
        let sent = match all.iter().find(|p| p.pid.to_string() == pid) {
            Some(process) => send(env, process, signal),
            None if pid.starts_with('-') => Err(format!("bad signal '{}'", &pid[1..])),
            None => Err(format!("bad pid '{pid}': No such process")),
        };
        if let Err(why) = sent {
            code = env.fail(1, format!("kill: {why}"))?;
        }
    }
    Ok(code)
}

pub(super) fn pkill(env: &mut Env, arguments: &[String]) -> Done {
    let (signal, rest) = match take_signal(arguments, &["-l"]) {
        Ok(taken) => taken,
        Err(why) => return env.fail(1, format!("pkill: {why}")),
    };
    let options = Options::read(env, "pkill", &rest, "aefnovxG:P:g:s:t:U:u:", &[])?;
    let found = match found(env, "pkill", &options) {
        Ok(found) => found,
        Err(why) => return env.fail(1, why),
    };
    send_all(env, "pkill", &found, signal)
}

pub(super) fn killall(env: &mut Env, arguments: &[String]) -> Done {
    let (signal, rest) = match take_signal(arguments, &["-s"]) {
        Ok(taken) => taken,
        Err(why) => return env.fail(1, format!("killall: {why}")),
    };
    let options = Options::read(env, "killall", &rest, "iqvw", &[])?;
    let all = processes(env);
    let mut code = i32::from(options.rest.is_empty());
    for name in &options.rest {
        let named: Vec<&Process> = all.iter().filter(|p| p.name == *name).collect();
        if named.is_empty() {
            code = 1;
            if !options.has('q') {
                env.complain(format!("killall: {name}: No such process"));
            }
        }
        code = code.max(send_all(env, "killall", named, signal)?);
    }
    Ok(code)
}

fn send_all<'a>(
    env: &Env,
    command: &str,
    processes: impl IntoIterator<Item = &'a Process>,
    signal: i32,
) -> Done {
    let (mut code, mut any) = (0, false);
    for process in processes {
        any = true;
        if let Err(why) = send(env, process, signal) {
            code = env.fail(1, format!("{command}: {why}"))?;
        }
    }
    Ok(if any { code } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_have_names_and_numbers() {
        let taken = |line: &str| {
            let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
            take_signal(&words, &["-s"]).map(|(signal, rest)| (signal, rest.join(" ")))
        };
        assert_eq!(taken("-INT screenrecord"), Ok((2, "screenrecord".into())));
        assert_eq!(taken("-2 7 8"), Ok((2, "7 8".into())));
        assert_eq!(taken("7 -s SIGKILL"), Ok((9, "7".into())));
        assert_eq!(taken("7"), Ok((15, "7".into())));
        assert!(taken("-s nothing 7").is_err());
    }
}
