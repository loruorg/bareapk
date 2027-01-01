//! The contents of `/proc` and `/sys`.

use std::fmt::Write;
use std::sync::Arc;

use crate::abi::*;
use crate::clock::NANOS;
use crate::errno::{Errno, Result};
use crate::fs::synthetic::{Item, SyntheticFs};
use crate::{Os, Task};

/// Clock ticks per second in `/proc/<pid>/stat`.
const TICKS: i64 = 100;

fn names(all: impl IntoIterator<Item = (impl ToString, u32)>) -> Option<Result<Item>> {
    Some(Ok(Item::Dir(all.into_iter().map(|(n, k)| (n.to_string(), k)).collect())))
}

/// Names of `/proc` that depend on descriptors and threads.
fn dynamic(os: &Os, path: &str) -> Option<Result<Item>> {
    let pid = os.identity.pid;
    if path == "self" {
        return Some(Ok(Item::Link(pid.to_string())));
    }
    if path == "thread-self" {
        return Some(Ok(Item::Link(format!("{pid}/task/{}", os.task().tid()))));
    }
    if path.is_empty() {
        return names(os.relatives().into_iter().map(|other| (other.identity.pid, S_IFDIR)));
    }
    let (first, rest) = path.split_once('/').unwrap_or((path, ""));
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if first != pid.to_string() {
        // Android hides the processes of others, see `owner`.
        return Some(Err(Errno::ENOENT));
    }
    let file = |n: &str| n.parse().ok().and_then(|fd| os.file(fd).ok());
    let mut parts = rest.split('/');
    match (parts.next().unwrap_or(""), parts.next(), parts.next()) {
        ("fd", None, _) => names(os.fds.list().into_iter().map(|(fd, _)| (fd, S_IFLNK))),
        ("fd", Some(n), None) => Some(file(n).map(Item::Magic).ok_or(Errno::ENOENT)),
        ("fdinfo", None, _) => names(os.fds.list().into_iter().map(|(fd, _)| (fd, S_IFREG))),
        ("fdinfo", Some(n), None) => Some(file(n).ok_or(Errno::ENOENT).map(|f| {
            Item::fixed(&format!("pos:\t{}\nflags:\t0{:o}\nmnt_id:\t1\n", *f.pos.lock(), f.flags()))
        })),
        ("task", None, _) => names(os.tasks.list().into_iter().map(|t| (t.tid(), S_IFDIR))),
        ("task", Some(tid), name) => {
            let Some(task) = tid.parse().ok().and_then(|t| os.tasks.find(t)) else {
                return Some(Err(Errno::ENOENT));
            };
            match name {
                None => {
                    names(["comm", "stat", "status", "maps", "schedstat", "cmdline"].map(|n| (n, S_IFREG)))
                }
                Some("comm") => Some(Ok(comm(task))),
                Some("stat") => Some(Ok(Item::fixed(&stat_line(os, Some(&task))))),
                Some("status") => Some(Ok(Item::fixed(&status(os, Some(&task))))),
                Some("schedstat") => Some(Ok(Item::fixed("0 0 0\n"))),
                Some(other) => dynamic(os, &format!("{pid}/{other}")).or_else(|| {
                    let path = format!("{pid}/{other}");
                    os.proc_fs.has(&path).then(|| Ok(Item::Link(format!("/proc/{path}"))))
                }),
            }
        }
        _ => None,
    }
}

/// Another process of the family, when a path belongs to it.
fn owner(os: &Os, path: &str) -> Result<Option<Arc<Os>>> {
    let (first, rest) = path.split_once('/').unwrap_or((path, ""));
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let pid = first.parse().ok().filter(|pid| *pid != os.identity.pid);
    let other = pid.and_then(|pid: i32| os.relatives().into_iter().find(|other| other.identity.pid == pid));
    let Some(other) = other else { return Ok(None) };
    // Nobody but a debugger looks into the memory and the files of an app. The programs that it starts are open.
    let part = rest.split('/').next().unwrap_or("");
    if !other.is_child && matches!(part, "auxv" | "environ" | "exe" | "fd" | "fdinfo" | "maps" | "smaps") {
        return Err(Errno::EACCES);
    }
    Ok(Some(other))
}

fn comm(task: Arc<Task>) -> Item {
    let writer = task.clone();
    Item::Writable(
        Arc::new(move |_| format!("{}\n", task.name()).into_bytes()),
        Arc::new(move |_, name| {
            writer.set_name(String::from_utf8_lossy(name).trim_end_matches(['\n', '\0']));
            Ok(())
        }),
    )
}

fn cpu_ticks(os: &Os, clock: i32) -> i64 {
    os.clock_gettime(clock).unwrap_or(0) * TICKS / NANOS
}

/// The letter of a state and its name.
fn state(os: &Os) -> (char, &'static str) {
    if os.family.is_still(os.identity.pid) { ('T', "stopped") } else { ('S', "sleeping") }
}

fn stat_line(os: &Os, task: Option<&Task>) -> String {
    let info = os.own_memory();
    let cpu = cpu_ticks(os, CLOCK_PROCESS_CPUTIME_ID);
    let up = os.clock_gettime(CLOCK_BOOTTIME).unwrap_or(0) * TICKS / NANOS;
    let age = |t: std::time::Instant| t.elapsed().as_nanos() as i64 * TICKS / NANOS;
    let main = os.tasks.find(os.identity.pid);
    let name = task.map(Task::name).or_else(|| main.as_ref().map(|t| t.name())).unwrap_or_default();
    let started = task.map(|t| t.started).or_else(|| main.map(|t| t.started));
    let id = task.map_or(os.identity.pid, Task::tid);
    let threads = os.tasks.list().len();
    let start = up - started.map_or(0, age);
    let place = os.own_place();
    let (terminal, front) = os.terminals().for_stat(place.session);
    format!(
        "{id} ({name}) {} {} {} {} {terminal} {front} 4194624 0 0 0 0 {cpu} 0 0 0 20 0 {threads} 0 {start} {} {} {} \
         1 1 {} 0 0 0 4608 4097 1073775864 0 0 0 17 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
        state(os).0,
        os.identity.ppid,
        place.group,
        place.session,
        info.virtual_size,
        info.resident / 4096,
        u64::MAX,
        os.start_stack.load(std::sync::atomic::Ordering::Relaxed),
    )
}

fn status(os: &Os, task: Option<&Task>) -> String {
    let info = os.own_memory();
    let i = &os.identity;
    let id = task.map_or(i.pid, Task::tid);
    let name = task.map(Task::name).or_else(|| os.tasks.find(i.pid).map(|t| t.name())).unwrap_or_default();
    let groups: Vec<String> = i.groups.iter().map(u32::to_string).collect();
    let (letter, state) = state(os);
    let cpus = os.cpu_count();
    let mask = if cpus >= 64 { u64::MAX } else { (1 << cpus) - 1 };
    format!(
        "Name:\t{name}\nUmask:\t0077\nState:\t{letter} ({state})\nTgid:\t{pid}\nNgid:\t0\nPid:\t{id}\nPPid:\t{ppid}\n\
         TracerPid:\t0\nUid:\t{u}\t{u}\t{u}\t{u}\nGid:\t{g}\t{g}\t{g}\t{g}\nFDSize:\t256\nGroups:\t{groups}\n\
         VmPeak:\t{vm} kB\nVmSize:\t{vm} kB\nVmLck:\t0 kB\nVmPin:\t0 kB\nVmHWM:\t{peak} kB\nVmRSS:\t{rss} kB\n\
         RssAnon:\t{rss} kB\nRssFile:\t0 kB\nRssShmem:\t0 kB\nVmData:\t{rss} kB\nVmStk:\t8192 kB\nVmExe:\t32 kB\n\
         VmLib:\t0 kB\nVmPTE:\t0 kB\nVmSwap:\t0 kB\nThreads:\t{threads}\nSigQ:\t0/22000\n\
         SigPnd:\t0000000000000000\nShdPnd:\t0000000000000000\nSigBlk:\t0000000080001204\n\
         SigIgn:\t0000000000000001\nSigCgt:\t0000006e400084f8\nCapInh:\t0000000000000000\nCapPrm:\t0000000000000000\n\
         CapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nCapAmb:\t0000000000000000\nNoNewPrivs:\t0\nSeccomp:\t2\n\
         Seccomp_filters:\t1\nCpus_allowed:\t{mask:x}\nCpus_allowed_list:\t0-{last}\n\
         voluntary_ctxt_switches:\t1\nnonvoluntary_ctxt_switches:\t1\n",
        pid = i.pid,
        ppid = i.ppid,
        u = i.uid,
        g = i.gid,
        groups = groups.join(" "),
        vm = info.virtual_size / 1024,
        peak = info.peak / 1024,
        rss = info.resident / 1024,
        threads = os.tasks.list().len(),
        last = cpus - 1,
    )
}

fn meminfo(os: &Os) -> String {
    let i = os.sysinfo();
    let kb = |n: u64| n / 1024;
    format!(
        "MemTotal:       {:8} kB\nMemFree:        {:8} kB\nMemAvailable:   {:8} kB\nBuffers:        {:8} kB\n\
         Cached:         {:8} kB\nSwapCached:            0 kB\nActive:         {:8} kB\nInactive:       {:8} kB\n\
         SwapTotal:      {:8} kB\nSwapFree:       {:8} kB\n",
        kb(i.total_ram),
        kb(i.free_ram),
        kb(i.available_ram),
        0,
        kb(i.available_ram - i.free_ram.min(i.available_ram)),
        kb((i.total_ram - i.free_ram) / 2),
        kb((i.total_ram - i.free_ram) / 4),
        kb(i.total_swap),
        kb(i.free_swap),
    )
}

fn proc_stat(os: &Os) -> String {
    let cpus = os.cpu_count();
    let up = os.clock_gettime(CLOCK_BOOTTIME).unwrap_or(0) * TICKS / NANOS;
    let busy = cpu_ticks(os, CLOCK_PROCESS_CPUTIME_ID);
    let idle = (up * cpus as i64 - busy).max(0);
    let mut s = format!("cpu  {busy} 0 0 {idle} 0 0 0 0 0 0\n");
    for c in 0..cpus {
        let _ = writeln!(s, "cpu{c} {} 0 0 {} 0 0 0 0 0 0", busy / cpus as i64, idle / cpus as i64);
    }
    let boot = (os.clock_gettime(CLOCK_REALTIME).unwrap_or(0) - up * NANOS / TICKS) / NANOS;
    let _ = write!(s, "intr 0\nctxt 0\nbtime {boot}\nprocesses 1\nprocs_running 1\nprocs_blocked 0\n");
    s
}

fn mounts(os: &Os) -> String {
    let mut all: Vec<_> = os.mounts.list().iter().filter(|m| !m.is_hidden).cloned().collect();
    all.reverse();
    let mut s = String::new();
    for m in all {
        let at = if m.at.is_empty() { "/" } else { &m.at };
        let kind = m.fs.type_name();
        let access = if m.fs.read_only() { "ro" } else { "rw" };
        // An app sees no processes of others there.
        let hidden = if kind == "proc" { ",hidepid=invisible" } else { "" };
        let _ = writeln!(s, "{kind} {at} {kind} {access},seclabel,nosuid,nodev,noatime{hidden} 0 0");
    }
    s
}

fn limits(os: &Os) -> String {
    const NAMES: [(&str, &str); 16] = [
        ("Max cpu time", "seconds"),
        ("Max file size", "bytes"),
        ("Max data size", "bytes"),
        ("Max stack size", "bytes"),
        ("Max core file size", "bytes"),
        ("Max resident set", "bytes"),
        ("Max processes", "processes"),
        ("Max open files", "files"),
        ("Max locked memory", "bytes"),
        ("Max address space", "bytes"),
        ("Max file locks", "locks"),
        ("Max pending signals", "signals"),
        ("Max msgqueue size", "bytes"),
        ("Max nice priority", ""),
        ("Max realtime priority", ""),
        ("Max realtime timeout", "us"),
    ];
    let show = |n: u64| if n == u64::MAX { "unlimited".to_owned() } else { n.to_string() };
    let mut s = format!("{:<26}{:<21}{:<21}{:<10}\n", "Limit", "Soft Limit", "Hard Limit", "Units");
    for ((name, unit), (soft, hard)) in NAMES.iter().zip(*os.limits.lock()) {
        let _ = writeln!(s, "{name:<26}{:<21}{:<21}{unit:<10}", show(soft), show(hard));
    }
    s
}

pub(crate) fn proc_fs(pid: i32) -> Arc<SyntheticFs> {
    let fs = SyntheticFs::with_owner("proc", Some(dynamic), Some(owner));
    let own = |name: &str, item: Item| fs.put(&format!("{pid}/{name}"), item);
    own("maps", Item::text(|os| os.memory.maps(false)));
    own("smaps", Item::text(|os| os.memory.maps(true)));
    own("stat", Item::text(|os| stat_line(os, None)));
    own("status", Item::text(|os| status(os, None)));
    own(
        "statm",
        Item::text(|os| {
            let i = os.own_memory();
            format!("{} {} 0 0 0 {} 0\n", i.virtual_size / 4096, i.resident / 4096, i.resident / 4096)
        }),
    );
    own(
        "cmdline",
        Item::text(|os| {
            let mut all = os.command_line.lock().join("\0");
            all.push('\0');
            all
        }),
    );
    own("comm", Item::text(|os| os.tasks.find(os.identity.pid).map_or(String::new(), |t| t.name() + "\n")));
    own("auxv", Item::Text(Arc::new(|os| os.auxv.lock().clone())));
    own("environ", Item::text(|_| String::new()));
    own("exe", Item::Link("/system/bin/app_process64".to_owned()));
    own("root", Item::Link("/".to_owned()));
    own("cgroup", Item::text(|os| format!("0::/uid_{}/pid_{}\n", os.identity.uid, os.identity.pid)));
    own("limits", Item::text(limits));
    own("mounts", Item::text(mounts));
    own(
        "mountinfo",
        Item::text(|os| {
            let mut s = String::new();
            for (i, line) in mounts(os).lines().enumerate() {
                let p: Vec<&str> = line.split(' ').collect();
                let _ = writeln!(
                    s,
                    "{} 1 0:{} / {} {} master:1 - {} {} rw",
                    i + 20,
                    i + 10,
                    p[1],
                    p[3],
                    p[2],
                    p[0]
                );
            }
            s
        }),
    );
    own("oom_score", Item::fixed("0\n"));
    own("oom_score_adj", Item::fixed("0\n"));
    own("oom_adj", Item::fixed("0\n"));
    own("wchan", Item::fixed("0"));
    own("schedstat", Item::fixed("0 0 0\n"));
    own("timerslack_ns", Item::fixed("50000\n"));
    own(
        "io",
        Item::fixed(
            "rchar: 0\nwchar: 0\nsyscr: 0\nsyscw: 0\nread_bytes: 0\nwrite_bytes: 0\ncancelled_write_bytes: 0\n",
        ),
    );
    own("attr/current", Item::text(|os| crate::context_of(os.identity.uid)));
    fs.put("mounts", Item::Link("self/mounts".to_owned()));
    fs.put("net", Item::Link("self/net".to_owned()));
    for name in ["tcp", "tcp6", "udp", "udp6", "route", "arp", "dev", "if_inet6"] {
        // Android 10 and later do not show these to apps.
        own(&format!("net/{name}"), Item::Denied);
    }
    own("net/unix", Item::ForShell(Arc::new(|os| os.net.names.table())));
    fs.put("meminfo", Item::text(meminfo));
    fs.put("stat", Item::ForShell(Arc::new(|os| proc_stat(os).into_bytes())));
    fs.put("cpuinfo", Item::text(|os| os.cpuinfo()));
    fs.put(
        "uptime",
        Item::text(|os| {
            let up = os.clock_gettime(CLOCK_BOOTTIME).unwrap_or(0) as f64 / 1e9;
            format!("{up:.2} {:.2}\n", up * os.cpu_count() as f64)
        }),
    );
    fs.put(
        "loadavg",
        Item::ForShell(Arc::new(|os| {
            let (l, threads) = (os.sysinfo().loads, os.tasks.list().len());
            format!("{:.2} {:.2} {:.2} 1/{threads} {}\n", l[0], l[1], l[2], os.identity.pid).into_bytes()
        })),
    );
    fs.put(
        "version",
        Item::text(|os| {
            let u = os.uname();
            format!("{} version {} (build@host) {}\n", u.sysname, u.release, u.version)
        }),
    );
    fs.put(
        "filesystems",
        Item::fixed("nodev\tproc\nnodev\tsysfs\nnodev\ttmpfs\n\text4\n\tf2fs\nnodev\tfuse\n"),
    );
    fs.put("sys/vm/overcommit_memory", Item::fixed("1\n"));
    fs.put("sys/vm/max_map_count", Item::fixed("65530\n"));
    fs.put("sys/kernel/pid_max", Item::fixed("32768\n"));
    fs.put("sys/kernel/random/boot_id", Item::text(|os| format!("{}\n", os.boot_id())));
    fs.put("sys/kernel/random/uuid", Item::text(|os| format!("{}\n", os.random_uuid())));
    fs.put("sys/kernel/osrelease", Item::text(|os| format!("{}\n", os.uname().release)));
    fs.put("sys/kernel/ostype", Item::fixed("Linux\n"));
    fs.put("sys/net/core/somaxconn", Item::fixed("4096\n"));
    for denied in [
        "kallsyms",
        "kmsg",
        "vmstat",
        "zoneinfo",
        "partitions",
        "diskstats",
        "modules",
        "interrupts",
        "sys/vm/mmap_rnd_bits",
        "sys/vm/mmap_rnd_compat_bits",
    ] {
        fs.put(denied, Item::Denied);
    }
    fs
}

/// Files of one processor below `/sys/devices/system/cpu/cpu<n>/`. `#` stands for its number, `~` for that of
/// the last one, and `_` and `^` for its lowest and its highest speed.
const PROCESSOR: [(&str, &str); 9] = [
    ("cpufreq/cpuinfo_max_freq", "^\n"),
    ("cpufreq/cpuinfo_min_freq", "_\n"),
    ("cpufreq/scaling_cur_freq", "^\n"),
    ("cpufreq/scaling_max_freq", "^\n"),
    ("cpufreq/scaling_min_freq", "_\n"),
    ("topology/core_id", "#\n"),
    ("topology/physical_package_id", "0\n"),
    ("topology/core_siblings_list", "0-~\n"),
    ("online", "1\n"),
];

/// Files and folders of the processors, made when somebody asks, because a computer can have hundreds.
fn processor_files(os: &Os, path: &str) -> Option<Result<Item>> {
    let count = os.cpu_count();
    let rest = path.strip_prefix("devices/system/cpu")?;
    if rest.is_empty() {
        return Some(Ok(Item::Dir((0..count).map(|c| (format!("cpu{c}"), S_IFDIR)).collect())));
    }
    let (number, below) = rest.strip_prefix("/cpu").map(|r| r.split_once('/').unwrap_or((r, "")))?;
    let own = number.parse::<usize>().ok().filter(|n| *n < count && n.to_string() == number)?;
    if let Some((_, text)) = PROCESSOR.iter().find(|(name, _)| *name == below) {
        let text = match text.trim_end() {
            "_" => format!("{}\n", os.speeds(own).0),
            "^" => format!("{}\n", os.speeds(own).1),
            _ => text.replace('#', &own.to_string()).replace('~', &(count - 1).to_string()),
        };
        return Some(Ok(Item::fixed(&text)));
    }
    let mut names: Vec<(String, u32)> = Vec::new();
    let folder = if below.is_empty() { String::new() } else { format!("{below}/") };
    for (name, _) in PROCESSOR.iter().filter_map(|(n, _)| Some((n.strip_prefix(&*folder)?, ()))) {
        let (name, kind) = name.split_once('/').map_or((name, S_IFREG), |(first, _)| (first, S_IFDIR));
        if !names.iter().any(|(n, _)| n == name) {
            names.push((name.to_owned(), kind));
        }
    }
    (!names.is_empty()).then_some(Ok(Item::Dir(names)))
}

/// What a phone has for its battery. Apps know that it is there, and only the system reads it.
fn battery_files(os: &Os, path: &str) -> Option<Result<Item>> {
    let rest = path.strip_prefix("class/power_supply").filter(|_| os.hardware().is_some())?;
    (rest.is_empty() || rest.starts_with("/battery")).then_some(Ok(Item::Denied))
}

pub(crate) fn sys_fs() -> Arc<SyntheticFs> {
    let fs = SyntheticFs::new(
        "sysfs",
        Some(|os, path| processor_files(os, path).or_else(|| battery_files(os, path))),
    );
    let range = |os: &Os| format!("0-{}\n", os.cpu_count() - 1);
    for name in ["possible", "present", "online"] {
        fs.put(&format!("devices/system/cpu/{name}"), Item::text(range));
    }
    fs.put("devices/system/cpu/kernel_max", Item::fixed("63\n"));
    fs.put("kernel/mm/transparent_hugepage/enabled", Item::fixed("always [madvise] never\n"));
    fs.put("fs/selinux/enforce", Item::Denied);
    fs.put("class/xt_idletimer", Item::Dir(vec![]));
    fs
}
