//! `vmstat`, which reads `/proc/stat`, `/proc/meminfo` and `/proc/vmstat`. An app may not read the first one, as on a phone.

use std::time::Duration;

use super::network::read;
use super::system::rest;
use crate::io::{Done, Stop};
use crate::options::Options;
use crate::run::Env;

const TITLES: &str = "procs ------------memory------------ ---swap-- -----io---- --system- ----cpu----";
/// The columns with their width.
const COLUMNS: [(&str, usize); 16] = [
    ("r", 2),
    ("b", 2),
    ("swpd", 7),
    ("free", 7),
    ("buff", 6),
    ("cache", 7),
    ("si", 4),
    ("so", 4),
    ("bi", 5),
    ("bo", 5),
    ("in", 4),
    ("cs", 4),
    ("us", 2),
    ("sy", 2),
    ("id", 2),
    ("wa", 2),
];

/// What the files say at one moment.
#[derive(Clone, Copy, Default)]
struct Moment {
    running: u64,
    blocked: u64,
    /// kB: swapped, free, buffers, cache.
    memory: [u64; 4],
    /// Pages swapped in and out, blocks read and written, interrupts, changes between threads.
    counts: [u64; 6],
    /// Ticks for programs, for the system, without work, and waiting for a disk.
    ticks: [u64; 4],
}

/// The numbers behind a name at the start of a line.
fn numbers<'a>(text: &'a str, name: &str) -> impl Iterator<Item = u64> + 'a {
    let line = text.lines().find_map(|line| line.strip_prefix(name)).unwrap_or_default();
    line.split_whitespace().map_while(|word| word.parse().ok())
}

fn look(env: &Env) -> Result<Moment, Stop> {
    // The first file that an app may not read ends the command.
    let text = |name: &str| read(env, "vmstat", &format!("/proc/{name}"));
    let (cpu, memory, pages) = (text("stat")?, text("meminfo")?, text("vmstat")?);
    let one = |text: &str, name: &str| numbers(text, name).next().unwrap_or(0);
    let of_memory = |name: &str| one(&memory, name);
    let ticks: Vec<u64> = numbers(&cpu, "cpu ").collect();
    let tick = |at: usize| ticks.get(at).copied().unwrap_or(0);
    Ok(Moment {
        // This program is no work.
        running: one(&cpu, "procs_running ").saturating_sub(1),
        blocked: one(&cpu, "procs_blocked "),
        memory: [
            of_memory("SwapTotal:").saturating_sub(of_memory("SwapFree:")),
            of_memory("MemFree:"),
            of_memory("Buffers:"),
            of_memory("Cached:") + of_memory("SReclaimable:"),
        ],
        counts: [
            one(&pages, "pswpin ") * 4,
            one(&pages, "pswpout ") * 4,
            one(&pages, "pgpgin "),
            one(&pages, "pgpgout "),
            one(&cpu, "intr "),
            one(&cpu, "ctxt "),
        ],
        ticks: [tick(0) + tick(1), tick(2) + tick(5) + tick(6), tick(3), tick(4)],
    })
}

fn row(now: &Moment, before: &Moment, seconds: u64) -> String {
    let passed: [u64; 4] = std::array::from_fn(|at| now.ticks[at].saturating_sub(before.ticks[at]));
    let all = passed.iter().sum::<u64>().max(1);
    let rates = now
        .counts
        .iter()
        .zip(before.counts)
        .map(|(now, before)| now.saturating_sub(before).div_ceil(seconds));
    let shares = passed.iter().map(|ticks| (ticks * 100 + all / 2) / all);
    let values = [now.running, now.blocked].into_iter().chain(now.memory).chain(rates).chain(shares);
    let (mut out, mut wanted) = (String::new(), 0);
    for (at, (value, (_, width))) in values.zip(COLUMNS).enumerate() {
        let gap = usize::from(at > 0);
        wanted += width + gap;
        // A number that is too long takes its room from the next ones.
        let width = wanted.saturating_sub(out.len() + gap);
        out += &format!("{:gap$}{value:>width$}", "");
    }
    out + "\n"
}

pub(super) fn vmstat(env: &mut Env, arguments: &[String]) -> Done {
    let options = Options::read(env, "vmstat", arguments, "n", &[])?;
    let number = |at: usize| options.rest.get(at).map(|text| text.parse::<u64>().map_err(|_| text.clone()));
    let (wait, count) = match (number(0).transpose(), number(1).transpose()) {
        (Ok(wait), Ok(count)) => (wait.unwrap_or(0), count),
        (Err(bad), _) | (_, Err(bad)) => return env.fail(1, format!("vmstat: not a number: {bad}")),
    };
    let names: Vec<String> = COLUMNS.iter().map(|(name, width)| format!("{name:>width$}")).collect();
    let (mut before, mut seconds) = (Moment::default(), env.os().sysinfo().uptime.max(1) as u64);
    for turn in 0.. {
        if count.is_some_and(|count| turn >= count) {
            break;
        }
        if turn > 0 {
            rest(env, Duration::from_secs(wait))?;
            seconds = wait.max(1);
        }
        let now = look(env)?;
        if turn == 0 {
            env.print(format!("{TITLES}\n{}\n", names.join(" ")))?;
        }
        env.print(row(&now, &before, seconds))?;
        before = now;
        if wait == 0 {
            break;
        }
    }
    Ok(0)
}
