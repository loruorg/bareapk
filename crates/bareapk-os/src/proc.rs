//! The contents of `/proc` and `/sys`.

use std::fmt::Write;
use std::sync::Arc;

use crate::abi::*;
use crate::clock::NANOS;
use crate::errno::{Errno, Result};
use crate::fs::synthetic::{Item, SyntheticFs};
use crate::net::tables::{self, Table};
use crate::{Identity, Os, Task};

/// Clock ticks per second in `/proc/<pid>/stat`.
const TICKS: i64 = 100;
/// The kernels of phones are made for this many cores at most.
const MOST_CORES: usize = 32;
/// Kilobytes of memory for which one kilobyte of page tables is needed, as a rule.
const PER_TABLE: u64 = 200;
/// Who builds the kernels of Android, and with which compiler those of version 5.15 for Android 14 are made.
const BUILDER: &str = "build-user@build-host";
const COMPILER: &str = "Android (10087095, +pgo, +bolt, +lto, -mlgo, based on r487747c) clang version 17.0.2 \
                        (https://android.googlesource.com/toolchain/llvm-project \
                        d9f89f4d16663d5012e5c09495f3b30ece3d2362), LLD 17.0.2";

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
            let Some(task) = tid.parse().ok().and_then(|t| os.tasks.find(t)).filter(|t| t.is_listed()) else {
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

/// A phone can run for years, whose nanoseconds have no room for a factor.
fn ticks(nanos: i64) -> i64 {
    nanos / (NANOS / TICKS)
}

fn ticks_of(os: &Os, clock: i32) -> i64 {
    ticks(os.clock_gettime(clock).unwrap_or(0))
}

/// The letter of a state and its name.
fn state(os: &Os) -> (char, &'static str) {
    if os.family.is_still(os.identity.pid) { ('T', "stopped") } else { ('S', "sleeping") }
}

fn stat_line(os: &Os, task: Option<&Task>) -> String {
    let info = os.own_memory();
    let cpu = ticks_of(os, CLOCK_PROCESS_CPUTIME_ID);
    let up = ticks_of(os, CLOCK_BOOTTIME);
    let age = |t: std::time::Instant| ticks(t.elapsed().as_nanos() as i64);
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
    // The own group stands above, and only the others here.
    let groups: Vec<String> = i.groups.iter().filter(|g| **g != i.gid).map(u32::to_string).collect();
    let (letter, state) = state(os);
    let cpus = os.cpu_count();
    let mask = if cpus >= 64 { u64::MAX } else { (1 << cpus) - 1 };
    format!(
        "Name:\t{name}\nUmask:\t0077\nState:\t{letter} ({state})\nTgid:\t{pid}\nNgid:\t0\nPid:\t{id}\nPPid:\t{ppid}\n\
         TracerPid:\t0\nUid:\t{u}\t{u}\t{u}\t{u}\nGid:\t{g}\t{g}\t{g}\t{g}\nFDSize:\t256\nGroups:\t{groups}\n\
         VmPeak:\t{vm} kB\nVmSize:\t{vm} kB\nVmLck:\t0 kB\nVmPin:\t0 kB\nVmHWM:\t{peak} kB\nVmRSS:\t{rss} kB\n\
         RssAnon:\t{rss} kB\nRssFile:\t0 kB\nRssShmem:\t0 kB\nVmData:\t{rss} kB\nVmStk:\t8192 kB\nVmExe:\t32 kB\n\
         VmLib:\t0 kB\nVmPTE:\t{tables} kB\nVmSwap:\t0 kB\nCoreDumping:\t0\nTHP_enabled:\t1\n\
         Threads:\t{threads}\nSigQ:\t0/22000\n\
         SigPnd:\t0000000000000000\nShdPnd:\t0000000000000000\nSigBlk:\t0000000080001204\n\
         SigIgn:\t0000000000000001\nSigCgt:\t0000006e400084f8\nCapInh:\t0000000000000000\nCapPrm:\t0000000000000000\n\
         CapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nCapAmb:\t0000000000000000\nNoNewPrivs:\t0\nSeccomp:\t2\n\
         Seccomp_filters:\t1\nSpeculation_Store_Bypass:\tthread vulnerable\nSpeculationIndirectBranch:\tunknown\n\
         Cpus_allowed:\t{mask:x}\nCpus_allowed_list:\t0-{last}\nMems_allowed:\t1\nMems_allowed_list:\t0\n\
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
        tables = info.resident / 1024 / PER_TABLE,
    )
}

/// How much the kernel wants to end the process when the memory is full, from 0 to 2000. One in front has the lowest wish.
fn oom_score(os: &Os) -> u64 {
    let (memory, phone) = (os.memory_use(), os.sysinfo());
    let part = memory.resident * 1000 / (phone.total_ram + phone.total_swap).max(1);
    (1000 + part) * 2 / 3
}

/// The parts of the memory, which belong together: what is used and what has old files in it are in the lists below.
fn meminfo(os: &Os) -> String {
    /// Kilobytes of addresses that the kernel has for itself, with addresses of 39 bits.
    const ADDRESSES: u64 = 259_653_632;
    let i = os.sysinfo();
    let (total, free) = (i.total_ram / 1024, i.free_ram / 1024);
    let available = i.available_ram / 1024;
    let (total_swap, free_swap) = (i.total_swap / 1024, i.free_swap / 1024);
    let cached = available.saturating_sub(free);
    let used = total.saturating_sub(available);
    // Programs have most of what is used, and the kernel the rest.
    let programs = used / 2;
    let (shared, slab) = (cached / 40, used / 10);
    let (new_files, old_files) = (cached / 2, cached / 2 - shared / 2);
    let (new, old) = (programs / 3, programs - programs / 3);
    let all = [
        ("MemTotal", total),
        ("MemFree", free),
        ("MemAvailable", available),
        ("Buffers", 0),
        ("Cached", cached),
        ("SwapCached", 0),
        ("Active", new + new_files),
        ("Inactive", old + old_files),
        ("Active(anon)", new),
        ("Inactive(anon)", old),
        ("Active(file)", new_files),
        ("Inactive(file)", old_files),
        ("Unevictable", shared),
        ("Mlocked", shared),
        ("SwapTotal", total_swap),
        ("SwapFree", free_swap),
        ("Dirty", 0),
        ("Writeback", 0),
        ("AnonPages", programs),
        ("Mapped", cached / 3),
        ("Shmem", shared),
        ("KReclaimable", slab / 2),
        ("Slab", slab),
        ("SReclaimable", slab / 4),
        ("SUnreclaim", slab - slab / 4),
        ("KernelStack", used / 80),
        ("ShadowCallStack", used / 320),
        ("PageTables", used / 40),
        ("NFS_Unstable", 0),
        ("Bounce", 0),
        ("WritebackTmp", 0),
        ("CommitLimit", total / 2 + total_swap),
        ("Committed_AS", total * 12),
        ("VmallocTotal", ADDRESSES),
        ("VmallocUsed", used / 30),
        ("VmallocChunk", 0),
        ("Percpu", 1024 * os.cpu_count() as u64),
        ("AnonHugePages", 0),
        ("ShmemHugePages", 0),
        ("ShmemPmdMapped", 0),
        ("FileHugePages", 0),
        ("FilePmdMapped", 0),
        ("CmaTotal", 0),
        ("CmaFree", 0),
    ];
    let mut text = String::new();
    for (name, kilobytes) in all {
        let _ = writeln!(text, "{:<16}{kilobytes:8} kB", format!("{name}:"));
    }
    text
}

fn proc_stat(os: &Os) -> String {
    let cpus = os.cpu_count();
    let up = ticks_of(os, CLOCK_BOOTTIME);
    let busy = ticks_of(os, CLOCK_PROCESS_CPUTIME_ID);
    let idle = (up * cpus as i64 - busy).max(0);
    let mut s = format!("cpu  {busy} 0 0 {idle} 0 0 0 0 0 0\n");
    for c in 0..cpus {
        let _ = writeln!(s, "cpu{c} {} 0 0 {} 0 0 0 0 0 0", busy / cpus as i64, idle / cpus as i64);
    }
    let boot = os.started_at().div_euclid(NANOS);
    let _ = write!(s, "intr 0\nctxt 0\nbtime {boot}\nprocesses 1\nprocs_running 1\nprocs_blocked 0\n");
    s
}

/// What the memory has done. Nothing of it goes to a disk here.
fn vm_stat(os: &Os) -> String {
    let (info, usage) = (os.sysinfo(), os.own_memory());
    let (free, mapped) = (info.free_ram / 4096, usage.resident / 4096);
    format!(
        "nr_free_pages {free}\nnr_mapped {mapped}\npgpgin 0\npgpgout 0\npswpin 0\npswpout 0\npgfault 0\npgmajfault 0\n"
    )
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
    own(
        "environ",
        Item::text(|os| os.environment().iter().map(|(name, value)| format!("{name}={value}\0")).collect()),
    );
    own("exe", Item::Link("/system/bin/app_process64".to_owned()));
    own("root", Item::Link("/".to_owned()));
    own(
        "cgroup",
        Item::text(|os| {
            let Identity { uid, pid, .. } = os.identity;
            format!("4:memory:/\n3:cpuset:/top-app\n2:cpu:/top-app\n1:blkio:/\n0::/uid_{uid}/pid_{pid}\n")
        }),
    );
    own("limits", Item::text(limits));
    own("mounts", Item::text(crate::mounts::mounts));
    own("mountinfo", Item::text(crate::mounts::mountinfo));
    own("oom_score", Item::text(|os| format!("{}\n", oom_score(os))));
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
    // Android 10 and later do not show these to apps.
    own("net/arp", Item::Denied);
    own("net/unix", Item::ForShell(Arc::new(|os| os.net.names.table())));
    own("net/dev", Item::ForShell(Arc::new(|os| tables::devices(os).into_bytes())));
    own("net/if_inet6", Item::ForShell(Arc::new(|os| tables::addresses(os).into_bytes())));
    own("net/route", Item::ForShell(Arc::new(|os| tables::routes(os).into_bytes())));
    for (name, is_tcp, is_v6) in
        [("tcp", true, false), ("tcp6", true, true), ("udp", false, false), ("udp6", false, true)]
    {
        let table = Table { is_tcp, is_v6 };
        own(
            &format!("net/{name}"),
            Item::ForShell(Arc::new(move |os| tables::sockets(os, table).into_bytes())),
        );
    }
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
    fs.put("vmstat", Item::ForShell(Arc::new(|os| vm_stat(os).into_bytes())));
    fs.put(
        "version",
        Item::text(|os| {
            let u = os.uname();
            format!("{} version {} ({BUILDER}) ({COMPILER}) {}\n", u.sysname, u.release, u.version)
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
        "zoneinfo",
        "partitions",
        "diskstats",
        "modules",
        "interrupts",
        "asound/cards",
        "buddyinfo",
        "bus/input/devices",
        "cmdline",
        "config.gz",
        "consoles",
        "crypto",
        "devices",
        "iomem",
        "ioports",
        "keys",
        "locks",
        "misc",
        "pagetypeinfo",
        "slabinfo",
        "softirqs",
        "swaps",
        "timer_list",
        "vmallocinfo",
        "sys/vm/mmap_rnd_bits",
        "sys/vm/mmap_rnd_compat_bits",
    ] {
        fs.put(denied, Item::Denied);
    }
    fs
}

/// Parts of the hardware that an app knows to be there and that only the system looks into.
fn closed(os: &Os, path: &str) -> Option<Result<Item>> {
    const CLOSED: [&str; 5] = [
        "class/net/lo",
        "class/net/wlan0",
        "class/power_supply/battery",
        "class/thermal/thermal_zone0",
        "devices/soc0",
    ];
    os.hardware()?;
    let (closed, rest) = CLOSED.iter().find_map(|closed| Some((closed, path.strip_prefix(closed)?)))?;
    // A phone that has a file of its own there lets apps read it.
    if os.has_mounts_below(&format!("/sys/{closed}")) {
        return None;
    }
    match rest {
        "" => Some(Ok(Item::Closed)),
        _ => rest.starts_with('/').then_some(Err(Errno::EACCES)),
    }
}

pub(crate) fn sys_fs() -> Arc<SyntheticFs> {
    let fs = SyntheticFs::new(
        "sysfs",
        Some(|os, path| crate::processors::files(os, path).or_else(|| closed(os, path))),
    );
    let range = |os: &Os| format!("0-{}\n", os.cpu_count() - 1);
    for name in ["possible", "present", "online"] {
        fs.put(&format!("devices/system/cpu/{name}"), Item::text(range));
    }
    fs.put("devices/system/cpu/kernel_max", Item::fixed(&format!("{}\n", MOST_CORES - 1)));
    fs.put("kernel/mm/transparent_hugepage/enabled", Item::fixed("always [madvise] never\n"));
    fs.put("fs/selinux/enforce", Item::Denied);
    for folder in ["net", "power_supply", "thermal", "xt_idletimer"] {
        fs.put(&format!("class/{folder}"), Item::Dir(vec![]));
    }
    fs
}
