//! `android.os.Process`.

use std::sync::Arc;
use std::time::Duration;

use bareapk_control::ExitReason;
use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::looper::{self, Looper};
use crate::processes;
use crate::session::session;

const SIGKILL: i32 = 9;
const SCHED_OTHER: i32 = 0;
/// `THREAD_GROUP_TOP_APP`, in which the visible app is.
const GROUP_TOP: i32 = 5;

fn uptime_ns(env: &Env, clock: i32) -> i64 {
    env.vm().os().clock_gettime(clock).unwrap_or_default()
}

/// Names of users and groups that Android code asks for.
fn id_of(name: &str) -> i32 {
    const NAMES: [(&str, i32); 16] = [
        ("root", 0),
        ("system", 1000),
        ("radio", 1001),
        ("bluetooth", 1002),
        ("graphics", 1003),
        ("input", 1004),
        ("audio", 1005),
        ("camera", 1006),
        ("log", 1007),
        ("wifi", 1010),
        ("media", 1013),
        ("sdcard_rw", 1015),
        ("shell", 2000),
        ("cache", 2001),
        ("inet", 3003),
        ("nobody", 9999),
    ];
    if let Some((_, id)) = NAMES.iter().find(|(n, _)| *n == name) {
        return *id;
    }
    // `u0_a100` is the hundredth app of the first user.
    let app = name.strip_prefix("u0_a").and_then(|n| n.parse::<i32>().ok());
    app.map_or(-1, |n| 10_000 + n)
}

fn set_priority(env: &Env, tid: i32, priority: i32) -> Result<(), Thrown> {
    match env.vm().os().setpriority(tid, priority) {
        Ok(()) => Ok(()),
        Err(bareapk_os::Errno::EINVAL | bareapk_os::Errno::ESRCH) => {
            Err(env.throw_argument(&format!("Given thread {tid} does not exist")))
        }
        Err(error) => Err(env.throw(
            "java/lang/SecurityException",
            &format!("No permission to modify given thread: {}", error.message()),
        )),
    }
}

fn priority(env: &Env, tid: i32) -> Result<i32, Thrown> {
    let got = env.vm().os().getpriority(tid);
    got.map_err(|_| env.throw_argument(&format!("Given thread {tid} does not exist")))
}

/// Ends the session when the app kills itself.
fn send_signal(env: &Env, pid: i32, signal: i32) {
    let session = session(env);
    if pid != env.vm().os().getpid() {
        // Like a device, this does not tell when there is no such process.
        let _ = env.vm().os().signal_child(pid, signal);
        return;
    }
    if signal != SIGKILL {
        return;
    }
    session.end(ExitReason::Finished { code: 128 + signal });
    stay(env);
}

/// What a thread does when its process has ended: code behind that never runs on a device. The main thread works for the other
/// processes if they still need the services here.
pub(crate) fn stay(env: &Env) {
    let (session, vm) = (session(env), env.vm());
    let own = Looper::of_this_thread(vm);
    if let Some(main) = looper::main(vm).filter(|main| own.is_some_and(|own| Arc::ptr_eq(&own, main))) {
        let serves = || session.number() == processes::FIRST && session.processes.only_serves();
        // Machine code can end the process on another thread, which tells the session a moment later.
        while !(session.has_ended() || serves() || vm.is_over()) {
            env.blocking(|| std::thread::sleep(Duration::from_millis(1)));
        }
        if serves() {
            main.serve(env);
        }
    }
    env.wait_for_end();
}

fn pids(env: &Env, folder: Option<String>, last: Ref) -> Result<Ref, Thrown> {
    let os = env.vm().os();
    let mut found: Vec<i32> = Vec::new();
    if folder.as_deref() == Some("/proc") {
        found.extend(crate::files::list(os, "/proc").iter().filter_map(|n| n.parse::<i32>().ok()));
    } else if folder.is_some_and(|f| f.ends_with("/task")) {
        found.extend(crate::files::list(os, "/proc/self/task").iter().filter_map(|n| n.parse::<i32>().ok()));
    }
    // The caller gives its last array back. It has room at the end, filled with -1.
    let len = if last.is_null() { 0 } else { env.array_len(last) };
    let room = found.len().max(len);
    found.resize(room, -1);
    env.new_array_from(&found)
}

fn memory(env: &Env, total: bool) -> i64 {
    let info = env.vm().os().sysinfo();
    if total { info.total_ram as i64 } else { info.available_ram as i64 }
}

/// Reads numbers from lines such as `MemTotal:  123 kB`.
fn read_proc_lines(env: &Env, path: String, names: Ref, out: Ref) -> Result<(), Thrown> {
    let text = read_file(env, &path).unwrap_or_default();
    let names = env.elements::<Ref>(names)?;
    let out = env.elements::<i64>(out)?;
    for n in 0..names.len().min(out.len()) {
        let name = env.string(names.get(n))?;
        let line = text.lines().find_map(|l| l.strip_prefix(name.as_str()));
        let number = line.and_then(|l| l.split_whitespace().next()).and_then(|v| v.parse().ok());
        if let Some(number) = number {
            out.set(n, number);
        }
    }
    Ok(())
}

fn read_file(env: &Env, path: &str) -> Option<String> {
    String::from_utf8(crate::files::read(env.vm().os(), path).ok()?).ok()
}

/// How `readProcFile` cuts a line into columns: the low byte ends a column, the other bits say what to do with it.
mod format {
    pub const TERM: i32 = 0xff;
    pub const COMBINE: i32 = 0x100;
    pub const PARENS: i32 = 0x200;
    pub const QUOTES: i32 = 0x400;
    pub const CHAR: i32 = 0x800;
    pub const TEXT: i32 = 0x1000;
    pub const LONG: i32 = 0x2000;
    pub const FLOAT: i32 = 0x4000;
}

struct Columns {
    texts: Ref,
    longs: Ref,
    floats: Ref,
}

fn parse(env: &Env, line: &[u8], format: Ref, out: &Columns) -> Result<bool, Thrown> {
    let format = env.read_array::<i32>(format)?;
    let len = |a: Ref| if a.is_null() { 0 } else { env.array_len(a) };
    let mut at = 0;
    for (column, mode) in format.iter().enumerate() {
        if at >= line.len() {
            return Ok(false);
        }
        let find = |from: usize, byte: u8| line[from..].iter().position(|b| *b == byte).map(|n| from + n);
        let (mut start, mut end) = (at, None);
        if mode & format::PARENS != 0 {
            start += 1;
            end = find(start, b')');
        } else if mode & format::QUOTES != 0 && line[at] == b'"' {
            start += 1;
            end = find(start, b'"');
        }
        let term = (mode & format::TERM) as u8;
        let stop = end.unwrap_or(start);
        let next = find(stop, term).unwrap_or(line.len());
        let end = end.unwrap_or(next);
        at = next + 1;
        if mode & format::COMBINE != 0 {
            while line.get(at) == Some(&term) {
                at += 1;
            }
        }
        let bytes = &line[start.min(end)..end];
        let text = String::from_utf8_lossy(bytes);
        let number: String =
            text.trim().chars().take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '.')).collect();
        if mode & format::FLOAT != 0 && column < len(out.floats) {
            env.elements::<f32>(out.floats)?.set(column, number.parse().unwrap_or(0.0));
        }
        if mode & format::LONG != 0 && column < len(out.longs) {
            let value = if mode & format::CHAR != 0 {
                bytes.first().map_or(0, |b| i64::from(*b))
            } else {
                number.parse().unwrap_or(0)
            };
            env.elements::<i64>(out.longs)?.set(column, value);
        }
        if mode & format::TEXT != 0 && column < len(out.texts) {
            let made = env.new_string(&text)?;
            env.elements::<Ref>(out.texts)?.set(column, made);
        }
    }
    Ok(true)
}

fn read_proc_file(
    env: &Env,
    path: String,
    format: Ref,
    texts: Ref,
    longs: Ref,
    floats: Ref,
) -> Result<bool, Thrown> {
    let Some(text) = read_file(env, &path) else { return Ok(false) };
    parse(env, text.as_bytes(), format, &Columns { texts, longs, floats })
}

#[allow(clippy::too_many_arguments)] // The Java method has them.
fn parse_proc_line(
    env: &Env,
    buffer: Ref,
    start: i32,
    end: i32,
    format: Ref,
    texts: Ref,
    longs: Ref,
    floats: Ref,
) -> Result<bool, Thrown> {
    let bytes = env.array_range::<i8>(buffer, start, end.wrapping_sub(start))?.to_vec();
    let bytes: Vec<u8> = bytes.into_iter().map(|b| b as u8).collect();
    parse(env, &bytes, format, &Columns { texts, longs, floats })
}

fn cores(env: &Env) -> Result<Ref, Thrown> {
    let all: Vec<i32> = (0..env.vm().os().cpu_count() as i32).collect();
    env.new_array_from(&all)
}

fn rss(env: &Env, _pid: i32) -> Result<Ref, Thrown> {
    let kb = env.vm().os().memory_use().resident as i64 / 1024;
    // All, file, anonymous, swap, shared memory.
    env.new_array_from(&[kb, 0, kb, 0, 0])
}

pub(super) fn register(reg: &mut Registry) {
    use bareapk_os::abi::CLOCK_PROCESS_CPUTIME_ID;
    let set_group = |_: &Env, _: i32, _: i32| {};
    reg.class("android/os/Process")
        .method("getUidForName", "(Ljava/lang/String;)I", |_: &Env, name: String| id_of(&name))
        .method("getGidForName", "(Ljava/lang/String;)I", |_: &Env, name: String| id_of(&name))
        .method("setThreadPriority", "(II)V", set_priority)
        .method("setThreadPriority", "(I)V", |env: &Env, priority: i32| {
            set_priority(env, env.vm().os().gettid(), priority)
        })
        .method("getThreadPriority", "(I)I", priority)
        .method("setCanSelfBackground", "(Z)V", |_: &Env, _: bool| {})
        .method("setThreadGroup", "(II)V", set_group)
        .method("setThreadGroupAndCpuset", "(II)V", set_group)
        .method("setProcessGroup", "(II)V", set_group)
        .method("getProcessGroup", "(I)I", |_: &Env, _: i32| GROUP_TOP)
        .method("setThreadScheduler", "(III)V", |_: &Env, _: i32, _: i32, _: i32| {})
        .method("getThreadScheduler", "(I)I", |_: &Env, _: i32| SCHED_OTHER)
        .method("getExclusiveCores", "()[I", cores)
        .method("setSwappiness", "(IZ)Z", |_: &Env, _: i32, _: bool| false)
        .method("setArgV0Native", "(Ljava/lang/String;)V", |env: &Env, name: String| {
            env.vm().os().set_command_line(vec![name]);
        })
        .method("setUid", "(I)I", |_: &Env, _: i32| 1)
        .method("setGid", "(I)I", |_: &Env, _: i32| 1)
        .method("sendSignal", "(II)V", send_signal)
        .method("sendSignalQuiet", "(II)V", send_signal)
        .method("sendSignalToProcessGroup", "(III)I", |_: &Env, _: i32, _: i32, _: i32| -1)
        .method("killProcessGroup", "(II)I", |_: &Env, _: i32, _: i32| -1)
        .method("createProcessGroup", "(II)I", |_: &Env, _: i32, _: i32| -1)
        .method("removeAllProcessGroups", "()V", |_: &Env| {})
        .method("getElapsedCpuTime", "()J", |env: &Env| uptime_ns(env, CLOCK_PROCESS_CPUTIME_ID) / 1_000_000)
        .method("getFreeMemory", "()J", |env: &Env| memory(env, false))
        .method("getTotalMemory", "()J", |env: &Env| memory(env, true))
        .method("readProcLines", "(Ljava/lang/String;[Ljava/lang/String;[J)V", read_proc_lines)
        .method("readProcFile", "(Ljava/lang/String;[I[Ljava/lang/String;[J[F)Z", read_proc_file)
        .method("parseProcLine", "([BII[I[Ljava/lang/String;[J[F)Z", parse_proc_line)
        .method("getPids", "(Ljava/lang/String;[I)[I", pids)
        .method("getPidsForCommands", "([Ljava/lang/String;)[I", |env: &Env, _: Ref| env.new_array::<i32>(0))
        .method("getPss", "(I)J", |env: &Env, _: i32| env.vm().os().memory_use().resident as i64)
        .method("getRss", "(I)[J", rss)
        .method("nativePidFdOpen", "(II)I", |env: &Env, _: i32, _: i32| -> Result<i32, Thrown> {
            Err(crate::java::errno_exception(env, "nativePidFdOpen", bareapk_os::Errno::ENOSYS))
        });
}
