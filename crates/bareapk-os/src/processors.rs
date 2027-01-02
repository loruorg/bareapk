//! The files about the processors below `/sys/devices/system/cpu`.

use crate::abi::{S_IFDIR, S_IFREG};
use crate::errno::Result;
use crate::fs::synthetic::Item;
use crate::{Core, Os};

const FOLDER: &str = "devices/system/cpu";

/// One file of a core: its name and what it says.
type File = (&'static str, fn(&Group, usize) -> String);

/// Files of a core below `cpu<n>`, beside `cpufreq`.
const OF_CORE: [File; 8] = [
    ("cpu_capacity", |group, _| group.capacity.to_string()),
    ("online", |_, _| "1".to_owned()),
    ("topology/core_cpus_list", |_, core| core.to_string()),
    ("topology/core_id", |_, core| core.to_string()),
    ("topology/core_siblings_list", |group, _| format!("0-{}", group.count - 1)),
    ("topology/package_cpus_list", |group, _| format!("0-{}", group.count - 1)),
    ("topology/physical_package_id", |_, _| "0".to_owned()),
    ("topology/thread_siblings_list", |_, core| core.to_string()),
];

/// Files about the speed of a group, which `cpu<n>/cpufreq` and `cpufreq/policy<first>` have.
const OF_GROUP: [File; 8] = [
    ("affected_cpus", |group, _| group.names()),
    ("cpuinfo_max_freq", |group, _| group.fastest.to_string()),
    ("cpuinfo_min_freq", |group, _| group.slowest.to_string()),
    ("related_cpus", |group, _| group.names()),
    ("scaling_cur_freq", |group, _| group.fastest.to_string()),
    ("scaling_governor", |_, _| "schedutil".to_owned()),
    ("scaling_max_freq", |group, _| group.fastest.to_string()),
    ("scaling_min_freq", |group, _| group.slowest.to_string()),
];

/// Cores of one kind that stand side by side. They have one speed.
struct Group {
    first: usize,
    last: usize,
    /// In kHz.
    slowest: u64,
    fastest: u64,
    /// How much such a core can do. The fastest one has 1024.
    capacity: u64,
    /// The number of all cores.
    count: usize,
}

impl Group {
    fn names(&self) -> String {
        (self.first..=self.last).map(|core| core.to_string()).collect::<Vec<_>>().join(" ")
    }
}

/// The group that has a core.
fn group_of(os: &Os, core: usize) -> Group {
    let count = os.cpu_count();
    let kind = |n: usize| {
        let Core { part, min_khz, max_khz, .. } = os.core(n);
        (part, min_khz, max_khz)
    };
    let own = kind(core);
    let first = (0..core).rev().take_while(|n| kind(*n) == own).last().unwrap_or(core);
    let last = (core + 1..count).take_while(|n| kind(*n) == own).last().unwrap_or(core);
    let (slowest, fastest) = os.speeds(core);
    let most = (0..count).map(|n| os.speeds(n).1).max().unwrap_or(fastest).max(1);
    Group { first, last, slowest, fastest, capacity: fastest * 1024 / most, count }
}

/// A file of a list, or the folder that its names make.
fn item(files: &[File], group: &Group, core: usize, below: &str, more: &[&str]) -> Option<Result<Item>> {
    if let Some((_, text)) = files.iter().find(|(name, _)| *name == below) {
        return Some(Ok(Item::fixed(&(text(group, core) + "\n"))));
    }
    let folder = if below.is_empty() { String::new() } else { format!("{below}/") };
    let mut names: Vec<(String, u32)> = Vec::new();
    for name in files.iter().filter_map(|(name, _)| name.strip_prefix(&*folder)) {
        let (name, kind) = name.split_once('/').map_or((name, S_IFREG), |(first, _)| (first, S_IFDIR));
        if !names.iter().any(|(known, _)| known == name) {
            names.push((name.to_owned(), kind));
        }
    }
    if names.is_empty() {
        return None;
    }
    names.extend(more.iter().map(|name| ((*name).to_owned(), S_IFDIR)));
    Some(Ok(Item::Dir(names)))
}

/// A number without zeros before it.
fn number(text: &str) -> Option<usize> {
    text.parse::<usize>().ok().filter(|n| n.to_string() == text)
}

/// Files and folders of the processors, made when somebody asks, because a computer can have hundreds.
pub(crate) fn files(os: &Os, path: &str) -> Option<Result<Item>> {
    let count = os.cpu_count();
    let folders = |names: Vec<String>| Some(Ok(Item::Dir(names.into_iter().map(|n| (n, S_IFDIR)).collect())));
    let rest = path.strip_prefix(FOLDER)?;
    let Some(rest) = rest.strip_prefix('/') else {
        let mut names: Vec<String> = (0..count).map(|core| format!("cpu{core}")).collect();
        names.push("cpufreq".to_owned());
        return if rest.is_empty() { folders(names) } else { None };
    };
    let (name, below) = rest.split_once('/').unwrap_or((rest, ""));
    if name == "cpufreq" {
        if below.is_empty() {
            let first = (0..count).filter(|core| group_of(os, *core).first == *core);
            return folders(first.map(|core| format!("policy{core}")).collect());
        }
        let (name, below) = below.split_once('/').unwrap_or((below, ""));
        let core = number(name.strip_prefix("policy")?).filter(|core| *core < count)?;
        let group = group_of(os, core);
        return if group.first == core { item(&OF_GROUP, &group, core, below, &[]) } else { None };
    }
    let core = number(name.strip_prefix("cpu")?).filter(|core| *core < count)?;
    let group = group_of(os, core);
    match below.strip_prefix("cpufreq") {
        Some("") => item(&OF_GROUP, &group, core, "", &[]),
        Some(below) => item(&OF_GROUP, &group, core, below.strip_prefix('/')?, &[]),
        None => {
            let more: &[&str] = if below.is_empty() { &["cpufreq"] } else { &[] };
            item(&OF_CORE, &group, core, below, more)
        }
    }
}
