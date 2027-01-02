//! The disks of a phone, as `/proc/self/mounts` has them. Where the files of a session really are is a matter of the computer, so
//! nothing of that is in the list.

use std::fmt::Write as _;

use crate::{Actor, Os, act_as};

/// The major number of the disks behind the partitions, and that of file systems without a disk.
const MAPPED: u64 = 254;
const NONE: u64 = 0;
/// The folder with the modules of the system.
const MODULES: &str = "/apex";
/// The system itself, which may look into that folder.
const ROOT: Actor = Actor { uid: 0, gid: 0, groups: &[] };

struct Disk {
    at: &'static str,
    /// Major and minor number.
    device: (u64, u64),
    source: &'static str,
    kind: &'static str,
    options: &'static str,
}

const fn disk(
    at: &'static str,
    device: (u64, u64),
    source: &'static str,
    kind: &'static str,
    options: &'static str,
) -> Disk {
    Disk { at, device, source, kind, options }
}

const PARTITION: &str = "ro,seclabel,relatime";
const IN_MEMORY: &str = "rw,seclabel,nosuid,nodev,noexec,relatime,mode=755";
const DATA: &str = "rw,lazytime,seclabel,nosuid,nodev,noatime,background_gc=on,discard,inline_xattr,inline_data,inline_dentry,\
                    flush_merge,extent_cache,mode=adaptive,active_logs=6,inlinecrypt,alloc_mode=default,fsync_mode=nobarrier";

/// All that every app sees, in the order in which a phone mounts them.
const DISKS: [Disk; 20] = [
    disk("/", (MAPPED, 6), "/dev/block/dm-6", "ext4", PARTITION),
    disk("/dev", (NONE, 17), "tmpfs", "tmpfs", "rw,seclabel,nosuid,relatime,mode=755"),
    disk("/dev/pts", (NONE, 18), "devpts", "devpts", "rw,seclabel,relatime,mode=600,ptmxmode=000"),
    disk("/proc", (NONE, 19), "proc", "proc", "rw,relatime,gid=3009,hidepid=invisible"),
    disk("/sys", (NONE, 20), "sysfs", "sysfs", "rw,seclabel,relatime"),
    disk("/sys/fs/selinux", (NONE, 16), "selinuxfs", "selinuxfs", "rw,relatime"),
    disk("/mnt", (NONE, 21), "tmpfs", "tmpfs", "rw,seclabel,nosuid,nodev,noexec,relatime,mode=755,gid=1000"),
    disk("/system_ext", (MAPPED, 7), "/dev/block/dm-7", "ext4", PARTITION),
    disk("/product", (MAPPED, 8), "/dev/block/dm-8", "ext4", PARTITION),
    disk("/vendor", (MAPPED, 9), "/dev/block/dm-9", "ext4", PARTITION),
    disk(MODULES, (NONE, 22), "tmpfs", "tmpfs", IN_MEMORY),
    disk("/dev/blkio", (NONE, 24), "none", "cgroup", "rw,nosuid,nodev,noexec,relatime,blkio"),
    disk("/dev/cpuctl", (NONE, 25), "none", "cgroup", "rw,nosuid,nodev,noexec,relatime,cpu"),
    disk(
        "/dev/cpuset",
        (NONE, 26),
        "none",
        "cgroup",
        "rw,nosuid,nodev,noexec,relatime,cpuset,noprefix,release_agent=/sbin/cpuset_release_agent",
    ),
    disk("/dev/memcg", (NONE, 27), "none", "cgroup", "rw,nosuid,nodev,noexec,relatime,memory"),
    disk(
        "/sys/fs/cgroup",
        (NONE, 28),
        "none",
        "cgroup2",
        "rw,nosuid,nodev,noexec,relatime,memory_recursiveprot",
    ),
    disk("/linkerconfig", (NONE, 29), "tmpfs", "tmpfs", IN_MEMORY),
    disk("/data", (MAPPED, 48), "/dev/block/dm-48", "f2fs", DATA),
    disk(
        "/storage",
        (NONE, 30),
        "tmpfs",
        "tmpfs",
        "rw,seclabel,nosuid,nodev,noexec,relatime,mode=755,gid=1000",
    ),
    disk(
        "/storage/emulated",
        (NONE, 90),
        "/dev/fuse",
        "fuse",
        "rw,lazytime,nosuid,nodev,noexec,noatime,user_id=0,group_id=0,allow_other",
    ),
];

/// Options of the place. The others belong to the file system behind it.
const OF_PLACE: [&str; 7] = ["ro", "rw", "nosuid", "nodev", "noexec", "noatime", "relatime"];

/// What is left of a path below a folder.
fn below<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(folder.trim_end_matches('/'))?;
    (rest.is_empty() || rest.starts_with('/')).then_some(rest)
}

/// The disk that has a path.
fn disk_of(path: &str) -> &'static Disk {
    let all = DISKS.iter().filter(|disk| below(path, disk.at).is_some());
    all.max_by_key(|disk| disk.at.trim_end_matches('/').len()).unwrap_or(&DISKS[0])
}

/// The disk behind a path as `df` names it, such as `/dev/block/dm-48`.
pub fn source_of(path: &str) -> &'static str {
    disk_of(path).source
}

/// `st_dev` of files at a path, as a program for 64 bits gets it.
pub(crate) fn device_of(path: &str) -> u64 {
    let (major, minor) = disk_of(path).device;
    major << 8 | minor
}

/// A line of the list: number of the disk, where it is, its source, its kind and its options.
struct Line {
    device: (u64, u64),
    at: String,
    source: String,
    kind: &'static str,
    options: &'static str,
}

fn lines(os: &Os) -> Vec<Line> {
    let mut all: Vec<Line> = Vec::new();
    for disk in &DISKS {
        let Disk { at, device, source, kind, options } = *disk;
        all.push(Line { device, at: at.to_owned(), source: source.to_owned(), kind, options });
        if at == MODULES {
            let mut names: Vec<String> =
                act_as(Some(ROOT), || os.read_dir(MODULES)).into_iter().flatten().map(|e| e.name).collect();
            names.sort();
            all.extend(names.iter().zip(5..).map(|(name, number)| Line {
                device: (7, number * 8),
                at: format!("{MODULES}/{name}"),
                source: format!("/dev/block/loop{number}"),
                kind: "ext4",
                options: "ro,dirsync,seclabel,nodev,noatime",
            }));
        }
    }
    // Each app gets empty folders in the place of those for all apps, and only its own one in them.
    for (at, number) in [("/data/user", 91), ("/data/user_de", 92), ("/data/data", 93)] {
        let options = "rw,seclabel,nosuid,nodev,noexec,relatime,mode=751";
        all.push(Line {
            device: (NONE, number),
            at: at.to_owned(),
            source: "tmpfs".to_owned(),
            kind: "tmpfs",
            options,
        });
    }
    let uid = os.identity().uid;
    for point in os.mounts.list().iter().rev() {
        let folder = ["/data/data", "/data/user_de/0"].into_iter().find(|folder| {
            let name = below(&point.at, folder).and_then(|rest| rest.strip_prefix('/'));
            name.is_some_and(|name| !name.is_empty() && !name.contains('/'))
        });
        let Some(folder) = folder.filter(|_| os.stat(&point.at).is_ok_and(|stat| stat.uid == uid)) else {
            continue;
        };
        let Disk { device, source, kind, options, .. } = *disk_of(folder);
        all.push(Line { device, at: point.at.clone(), source: source.to_owned(), kind, options });
    }
    all
}

/// The text of `/proc/self/mounts`.
pub(crate) fn mounts(os: &Os) -> String {
    let mut text = String::new();
    for Line { at, source, kind, options, .. } in lines(os) {
        let _ = writeln!(text, "{source} {at} {kind} {options} 0 0");
    }
    text
}

/// The text of `/proc/self/mountinfo`.
pub(crate) fn mountinfo(os: &Os) -> String {
    const FIRST: usize = 2301;
    let all = lines(os);
    let mut text = String::new();
    for (n, line) in all.iter().enumerate() {
        let above = all[..n].iter().rposition(|other| below(&line.at, &other.at).is_some());
        let parent = above.map_or(FIRST - 1, |n| n + FIRST);
        let (of_place, of_disk): (Vec<&str>, Vec<&str>) =
            line.options.split(',').partition(|option| OF_PLACE.contains(option));
        let access = of_place.first().copied().unwrap_or("rw");
        let of_disk = [&[access], &of_disk[..]].concat().join(",");
        let Line { device: (major, minor), at, source, kind, .. } = line;
        let _ = writeln!(
            text,
            "{} {parent} {major}:{minor} / {at} {} master:{} - {kind} {source} {of_disk}",
            n + FIRST,
            of_place.join(","),
            n + 1,
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_has_its_disk() {
        assert_eq!(source_of("/system/etc/fonts.xml"), "/dev/block/dm-6");
        assert_eq!(source_of("/data/data/org.example/files"), "/dev/block/dm-48");
        assert_eq!(source_of("/storage/emulated/0/DCIM"), "/dev/fuse");
        assert_eq!(source_of("/database"), "/dev/block/dm-6");
        assert_eq!(device_of("/data/app/x"), 0xfe30);
    }
}
