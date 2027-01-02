//! `getconf`, with the values of Android's C library for 64 bits.

use Value::{Asked, Is, Undefined};
use bareapk_os::Os;

use crate::io::Done;
use crate::options::Options;
use crate::run::Env;

#[derive(Clone, Copy)]
enum Value {
    Is(i128),
    /// The library has no answer.
    Undefined,
    /// It depends on the phone or on the process.
    Asked,
}

/// What `sysconf` knows.
const SYSTEM: &[(&str, Value)] = &[
    ("_POSIX_ADVISORY_INFO", Is(200_809)),
    ("_POSIX_BARRIERS", Is(200_809)),
    ("_POSIX_ASYNCHRONOUS_IO", Undefined),
    ("_POSIX_CLOCK_SELECTION", Is(200_809)),
    ("_POSIX_CPUTIME", Is(200_809)),
    ("_POSIX_FSYNC", Is(200_809)),
    ("_POSIX_IPV6", Is(200_809)),
    ("_POSIX_JOB_CONTROL", Is(200_809)),
    ("_POSIX_MAPPED_FILES", Is(200_809)),
    ("_POSIX_MEMLOCK", Is(200_809)),
    ("_POSIX_MEMLOCK_RANGE", Is(200_809)),
    ("_POSIX_MEMORY_PROTECTION", Is(200_809)),
    ("_POSIX_MESSAGE_PASSING", Undefined),
    ("_POSIX_MONOTONIC_CLOCK", Is(200_809)),
    ("_POSIX_PRIORITY_SCHEDULING", Is(200_809)),
    ("_POSIX_RAW_SOCKETS", Is(200_809)),
    ("_POSIX_READER_WRITER_LOCKS", Is(200_809)),
    ("_POSIX_REALTIME_SIGNALS", Is(200_809)),
    ("_POSIX_REGEXP", Is(1)),
    ("_POSIX_SAVED_IDS", Is(1)),
    ("_POSIX_SEMAPHORES", Is(200_809)),
    ("_POSIX_SHARED_MEMORY_OBJECTS", Undefined),
    ("_POSIX_SHELL", Is(1)),
    ("_POSIX_SPAWN", Is(200_809)),
    ("_POSIX_SPIN_LOCKS", Is(200_809)),
    ("_POSIX_SPORADIC_SERVER", Undefined),
    ("_POSIX_SS_REPL_MAX", Undefined),
    ("_POSIX_SYNCHRONIZED_IO", Is(200_809)),
    ("_POSIX_THREAD_ATTR_STACKADDR", Is(200_809)),
    ("_POSIX_THREAD_ATTR_STACKSIZE", Is(200_809)),
    ("_POSIX_THREAD_CPUTIME", Is(200_809)),
    ("_POSIX_THREAD_PRIO_INHERIT", Undefined),
    ("_POSIX_THREAD_PRIO_PROTECT", Undefined),
    ("_POSIX_THREAD_PRIORITY_SCHEDULING", Is(200_809)),
    ("_POSIX_THREAD_PROCESS_SHARED", Is(200_809)),
    ("_POSIX_THREAD_ROBUST_PRIO_INHERIT", Undefined),
    ("_POSIX_THREAD_ROBUST_PRIO_PROTECT", Undefined),
    ("_POSIX_THREAD_SAFE_FUNCTIONS", Is(200_809)),
    ("_POSIX_THREAD_SPORADIC_SERVER", Undefined),
    ("_POSIX_THREADS", Is(200_809)),
    ("_POSIX_TIMEOUTS", Is(200_809)),
    ("_POSIX_TIMERS", Is(200_809)),
    ("_POSIX_TRACE", Undefined),
    ("_POSIX_TRACE_EVENT_FILTER", Undefined),
    ("_POSIX_TRACE_EVENT_NAME_MAX", Undefined),
    ("_POSIX_TRACE_INHERIT", Undefined),
    ("_POSIX_TRACE_LOG", Undefined),
    ("_POSIX_TRACE_NAME_MAX", Undefined),
    ("_POSIX_TRACE_SYS_MAX", Undefined),
    ("_POSIX_TRACE_USER_EVENT_MAX", Undefined),
    ("_POSIX_TYPED_MEMORY_OBJECTS", Undefined),
    ("_POSIX_VERSION", Is(200_809)),
    ("_POSIX_V7_ILP32_OFF32", Undefined),
    ("_POSIX_V7_ILP32_OFFBIG", Undefined),
    ("_POSIX_V7_LP64_OFF64", Is(1)),
    ("_POSIX_V7_LPBIG_OFFBIG", Is(1)),
    ("POSIX2_C_BIND", Is(200_809)),
    ("POSIX2_C_DEV", Undefined),
    ("POSIX2_CHAR_TERM", Is(200_809)),
    ("POSIX2_FORT_DEV", Undefined),
    ("POSIX2_FORT_RUN", Undefined),
    ("POSIX2_LOCALEDEF", Undefined),
    ("POSIX2_PBS", Undefined),
    ("POSIX2_PBS_ACCOUNTING", Undefined),
    ("POSIX2_PBS_CHECKPOINT", Undefined),
    ("POSIX2_PBS_LOCATE", Undefined),
    ("POSIX2_PBS_MESSAGE", Undefined),
    ("POSIX2_PBS_TRACK", Undefined),
    ("POSIX2_SW_DEV", Undefined),
    ("POSIX2_UPE", Undefined),
    ("POSIX2_VERSION", Is(200_809)),
    ("_XOPEN_CRYPT", Undefined),
    ("_XOPEN_ENH_I18N", Is(1)),
    ("_XOPEN_REALTIME", Is(1)),
    ("_XOPEN_REALTIME_THREADS", Is(1)),
    ("_XOPEN_SHM", Is(1)),
    ("_XOPEN_STREAMS", Undefined),
    ("_XOPEN_UNIX", Is(1)),
    ("_XOPEN_UUCP", Undefined),
    ("_XOPEN_VERSION", Is(700)),
    ("AIO_LISTIO_MAX", Is(2)),
    ("AIO_MAX", Is(1)),
    ("AIO_PRIO_DELTA_MAX", Is(0)),
    ("ARG_MAX", Asked),
    ("ATEXIT_MAX", Is(9_223_372_036_854_775_807)),
    ("BC_BASE_MAX", Is(99)),
    ("BC_DIM_MAX", Is(2048)),
    ("BC_SCALE_MAX", Is(99)),
    ("BC_STRING_MAX", Is(1000)),
    ("CHILD_MAX", Asked),
    ("CLK_TCK", Asked),
    ("COLL_WEIGHTS_MAX", Is(2)),
    ("DELAYTIMER_MAX", Is(2_147_483_647)),
    ("EXPR_NEST_MAX", Is(32)),
    ("HOST_NAME_MAX", Is(255)),
    ("IOV_MAX", Is(1024)),
    ("LINE_MAX", Is(2048)),
    ("LOGIN_NAME_MAX", Is(256)),
    ("NGROUPS_MAX", Is(65_536)),
    ("MQ_OPEN_MAX", Is(8)),
    ("MQ_PRIO_MAX", Is(32)),
    ("OPEN_MAX", Asked),
    ("PAGE_SIZE", Asked),
    ("PAGESIZE", Asked),
    ("RAW_SOCKETS", Is(200_809)),
    ("RE_DUP_MAX", Is(255)),
    ("RTSIG_MAX", Is(32)),
    ("SEM_NSEMS_MAX", Is(256)),
    ("SEM_VALUE_MAX", Is(1_073_741_823)),
    ("SIGQUEUE_MAX", Is(32)),
    ("STREAM_MAX", Is(20)),
    ("SYMLOOP_MAX", Is(8)),
    ("TIMER_MAX", Is(32)),
    ("TTY_NAME_MAX", Is(32)),
    ("TZNAME_MAX", Is(6)),
    ("UIO_MAXIOV", Is(1024)),
    ("_AVPHYS_PAGES", Asked),
    ("_PHYS_PAGES", Asked),
    ("_NPROCESSORS_CONF", Asked),
    ("_NPROCESSORS_ONLN", Asked),
    ("PTHREAD_DESTRUCTOR_ITERATIONS", Is(4)),
    ("PTHREAD_KEYS_MAX", Is(128)),
    ("PTHREAD_STACK_MIN", Is(16_384)),
    ("PTHREAD_THREADS_MAX", Undefined),
];

/// What `pathconf` knows. All places of the phone have the same values.
const PATHS: &[(&str, Value)] = &[
    ("ASYNC_IO", Undefined),
    ("CHOWN_RESTRICTED", Is(1)),
    ("FILESIZEBITS", Is(64)),
    ("LINK_MAX", Is(127)),
    ("MAX_CANON", Is(255)),
    ("MAX_INPUT", Is(255)),
    ("NAME_MAX", Is(255)),
    ("NO_TRUNC", Is(1)),
    ("PATH_MAX", Is(4096)),
    ("PIPE_BUF", Is(4096)),
    ("PRIO_IO", Undefined),
    ("SYMLINK_MAX", Undefined),
    ("SYNC_IO", Undefined),
    ("_POSIX_VDISABLE", Is(0)),
];

/// What `<limits.h>` has.
const LIMITS: &[(&str, Value)] = &[
    ("_POSIX_AIO_LISTIO_MAX", Is(2)),
    ("_POSIX_AIO_MAX", Is(1)),
    ("_POSIX_ARG_MAX", Is(4096)),
    ("_POSIX_CHILD_MAX", Is(25)),
    ("_POSIX_DELAYTIMER_MAX", Is(32)),
    ("_POSIX_HOST_NAME_MAX", Is(255)),
    ("_POSIX_LINK_MAX", Is(8)),
    ("_POSIX_LOGIN_NAME_MAX", Is(9)),
    ("_POSIX_MAX_CANON", Is(255)),
    ("_POSIX_MAX_INPUT", Is(255)),
    ("_POSIX_NAME_MAX", Is(14)),
    ("_POSIX_NGROUPS_MAX", Is(8)),
    ("_POSIX_OPEN_MAX", Is(20)),
    ("_POSIX_PATH_MAX", Is(256)),
    ("_POSIX_PIPE_BUF", Is(512)),
    ("_POSIX_RE_DUP_MAX", Is(255)),
    ("_POSIX_RTSIG_MAX", Is(8)),
    ("_POSIX_SEM_NSEMS_MAX", Is(256)),
    ("_POSIX_SEM_VALUE_MAX", Is(32_767)),
    ("_POSIX_SIGQUEUE_MAX", Is(32)),
    ("_POSIX_SSIZE_MAX", Is(32_767)),
    ("_POSIX_STREAM_MAX", Is(8)),
    ("_POSIX_SYMLINK_MAX", Is(255)),
    ("_POSIX_SYMLOOP_MAX", Is(8)),
    ("_POSIX_THREAD_DESTRUCTOR_ITERATIONS", Is(4)),
    ("_POSIX_THREAD_KEYS_MAX", Is(128)),
    ("_POSIX_THREAD_THREADS_MAX", Is(64)),
    ("_POSIX_TIMER_MAX", Is(32)),
    ("_POSIX_TTY_NAME_MAX", Is(9)),
    ("_POSIX_TZNAME_MAX", Is(6)),
    ("CHAR_MAX", Is(255)),
    ("CHAR_MIN", Is(0)),
    ("INT_MAX", Is(2_147_483_647)),
    ("INT_MIN", Is(-2_147_483_648)),
    ("SCHAR_MAX", Is(127)),
    ("SCHAR_MIN", Is(-128)),
    ("SHRT_MAX", Is(32_767)),
    ("SHRT_MIN", Is(-32_768)),
    ("SSIZE_MAX", Is(9_223_372_036_854_775_807)),
    ("UCHAR_MAX", Is(255)),
    ("UINT_MAX", Is(4_294_967_295)),
    ("ULONG_MAX", Is(18_446_744_073_709_551_615)),
    ("USHRT_MAX", Is(65_535)),
    ("CHAR_BIT", Is(8)),
    ("LONG_BIT", Is(64)),
    ("WORD_BIT", Is(32)),
    ("POSIX2_BC_BASE_MAX", Is(99)),
    ("POSIX2_BC_DIM_MAX", Is(2048)),
    ("POSIX2_BC_SCALE_MAX", Is(99)),
    ("POSIX2_BC_STRING_MAX", Is(1000)),
    ("POSIX2_CHARCLASS_NAME_MAX", Is(14)),
    ("POSIX2_COLL_WEIGHTS_MAX", Is(2)),
    ("POSIX2_EXPR_NEST_MAX", Is(32)),
    ("POSIX2_LINE_MAX", Is(2048)),
    ("POSIX2_RE_DUP_MAX", Is(255)),
];

/// Texts. They are empty but for the folders with programs.
const TEXTS: [&str; 2] = ["PATH", "V7_ENV"];
const OTHERS: [&str; 3] = ["LFS_CFLAGS", "LFS_LDFLAGS", "LFS_LIBS"];

/// The part of the stack that arguments can have, and the least that there is.
const LEAST_ARGUMENTS: u64 = 131_072;
const MOST_ARGUMENTS: u64 = 6 << 20;
/// `RLIMIT_*`
const STACK: i32 = 3;
const PROCESSES: i32 = 6;
const FILES: i32 = 7;

fn ask(os: &Os, name: &str) -> Option<i128> {
    let limit = |what| os.getrlimit(what).ok().map(|(soft, _)| soft).filter(|soft| *soft != u64::MAX);
    let pages = |bytes: u64| Some(i128::from(bytes / 4096));
    match name {
        "ARG_MAX" => {
            let share = limit(STACK).map_or(MOST_ARGUMENTS, |stack| stack / 4);
            Some(share.clamp(LEAST_ARGUMENTS, MOST_ARGUMENTS).into())
        }
        "CHILD_MAX" => limit(PROCESSES).map(i128::from),
        "OPEN_MAX" => limit(FILES).map(i128::from),
        "CLK_TCK" => Some(100),
        "PAGE_SIZE" | "PAGESIZE" => Some(4096),
        "_PHYS_PAGES" => pages(os.sysinfo().total_ram),
        "_AVPHYS_PAGES" => pages(os.sysinfo().available_ram),
        "_NPROCESSORS_CONF" | "_NPROCESSORS_ONLN" => Some(os.cpu_count() as i128),
        _ => None,
    }
}

fn show(env: &Env, name: &str, value: Value) -> String {
    let number = match value {
        Is(number) => Some(number),
        Undefined => None,
        Asked => ask(env.os(), name),
    };
    number.map_or_else(|| "undefined".to_owned(), |number| number.to_string())
}

fn text(name: &str) -> &'static str {
    if name == "PATH" {
        "/product/bin:/apex/com.android.runtime/bin:/apex/com.android.art/bin:/system_ext/bin:/system/bin:/system/xbin:/odm/bin:/vendor/bin:/vendor/xbin"
    } else {
        ""
    }
}

pub(super) fn getconf(env: &mut Env, arguments: &[String]) -> Done {
    const USAGE: &str = "usage: getconf -a [PATH] | -l | NAME [PATH]";
    let options = Options::read(env, "getconf", arguments, "al", &[])?;
    let texts = || TEXTS.iter().chain(&OTHERS);
    if options.has('a') {
        let numbers = [SYSTEM, PATHS].concat().into_iter().map(|(n, v)| (n, show(env, n, v)));
        let limits = LIMITS.iter().map(|(n, v)| (*n, show(env, n, *v)));
        let (names, others) = (TEXTS.map(|n| (n, text(n).to_owned())), OTHERS.map(|n| (n, String::new())));
        let all = numbers.chain(names).chain(limits).chain(others);
        env.print(all.map(|(name, value)| format!("{name:<34} {value}\n")).collect::<String>())?;
        return Ok(0);
    }
    if options.has('l') {
        let of = |all: &[(&'static str, Value)]| all.iter().map(|(n, _)| *n).collect::<Vec<_>>();
        let groups = [
            ("sysconf(3)", of(SYSTEM)),
            ("pathconf(3)", of(PATHS)),
            ("confstr(3)", TEXTS.to_vec()),
            ("<limits.h>", of(LIMITS)),
            ("Misc", OTHERS.to_vec()),
        ];
        for (title, names) in groups {
            env.print(format!("{title}\n  {}\n", names.join("\n  ")))?;
        }
        return Ok(0);
    }
    let Some(name) = options.rest.first() else { return env.fail(1, USAGE) };
    let name = if name == "CS_PATH" { "PATH" } else { name.as_str() };
    let find = |all: &[(&str, Value)]| all.iter().find(|(n, _)| *n == name).map(|(_, value)| *value);
    let (path, has_path) = (find(PATHS), options.rest.len() > 1);
    let value = match path.or_else(|| find(SYSTEM)).or_else(|| find(LIMITS)) {
        Some(value) => show(env, name, value),
        None if texts().any(|n| *n == name) => text(name).to_owned(),
        None => return env.fail(1, format!("getconf: bad '{name}'")),
    };
    if path.is_some() != has_path {
        let what = if has_path { "does not take a path" } else { "needs a path" };
        return env.fail(1, format!("{USAGE}\ngetconf: {name} {what}"));
    }
    env.print(value + "\n")?;
    Ok(0)
}
