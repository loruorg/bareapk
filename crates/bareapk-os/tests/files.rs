//! Files, folders, links and permissions.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_os::abi::*;
use bareapk_os::{Actor, Child, Errno, Mount, MountSource, Obstacle, Os, Time, act_as};
use common::{APP, session};

fn put(os: &Os, path: &str, text: &str) {
    let fd = os.open(path, O_CREAT | O_TRUNC | O_WRONLY, 0o666).unwrap();
    assert_eq!(os.write(fd, text.as_bytes()).unwrap(), text.len());
    os.close(fd).unwrap();
}

fn get(os: &Os, path: &str) -> Result<String, Errno> {
    let fd = os.open(path, O_RDONLY, 0)?;
    let (mut all, mut buf) = (vec![], [0; 7]);
    loop {
        match os.read(fd, &mut buf)? {
            0 => break,
            n => all.extend_from_slice(&buf[..n]),
        }
    }
    os.close(fd)?;
    Ok(String::from_utf8(all).unwrap())
}

fn names(os: &Os, path: &str) -> Vec<String> {
    let mut all: Vec<String> = os.read_dir(path).unwrap().into_iter().map(|e| e.name).collect();
    all.sort();
    all
}

#[test]
fn read_write_seek_append() {
    let s = session();
    let path = format!("{APP}/a.txt");
    let fd = s.open(&path, O_CREAT | O_RDWR, 0o666).unwrap();
    assert_eq!(fd, 0);
    s.write(fd, b"hello world").unwrap();
    assert_eq!(s.lseek(fd, 6, SEEK_SET).unwrap(), 6);
    let mut b = [0; 32];
    assert_eq!(s.read(fd, &mut b).unwrap(), 5);
    assert_eq!(&b[..5], b"world");
    assert_eq!(s.read(fd, &mut b).unwrap(), 0);
    assert_eq!(s.pwrite(fd, b"J", 0).unwrap(), 1);
    assert_eq!(s.lseek(fd, 0, SEEK_CUR).unwrap(), 11);
    assert_eq!(s.lseek(fd, -1, SEEK_SET), Err(Errno::EINVAL));
    let again = s.open(&path, O_WRONLY | O_APPEND, 0).unwrap();
    s.write(again, b"!").unwrap();
    assert_eq!(s.read(again, &mut b), Err(Errno::EBADF));
    s.write(fd, b"?").unwrap();
    s.write(again, b".").unwrap();
    s.close(again).unwrap();
    s.close(fd).unwrap();
    assert_eq!(s.close(fd), Err(Errno::EBADF));
    assert_eq!(get(&s, &path).unwrap(), "Jello world?.");
    s.truncate(&path, 4).unwrap();
    assert_eq!(get(&s, &path).unwrap(), "Jell");
    let fd = s.open(&path, O_RDWR, 0).unwrap();
    s.fallocate(fd, 0, 0, 10).unwrap();
    assert_eq!(s.fstat(fd).unwrap().size, 10);
    s.lseek(fd, 1 << 33, SEEK_SET).unwrap();
    assert_eq!(s.ftruncate(fd, -1), Err(Errno::EINVAL));
}

#[test]
fn errors_are_those_of_linux() {
    let s = session();
    let at = |n: &str| format!("{APP}/{n}");
    put(&s, &at("f"), "x");
    s.mkdir(at("d"), 0o777).unwrap();
    assert_eq!(s.open(at("no"), O_RDONLY, 0), Err(Errno::ENOENT));
    assert_eq!(s.open(at("no/x"), O_CREAT | O_RDWR, 0o600), Err(Errno::ENOENT));
    assert_eq!(s.open(at("f/x"), O_RDONLY, 0), Err(Errno::ENOTDIR));
    assert_eq!(s.open(at("f/"), O_RDONLY, 0), Err(Errno::ENOTDIR));
    assert_eq!(s.open(at("f"), O_RDONLY | O_DIRECTORY, 0), Err(Errno::ENOTDIR));
    assert_eq!(s.open(at("d"), O_RDWR, 0), Err(Errno::EISDIR));
    assert_eq!(s.open(at("f"), O_CREAT | O_EXCL | O_RDWR, 0o600), Err(Errno::EEXIST));
    assert_eq!(s.mkdir(at("d"), 0o777), Err(Errno::EEXIST));
    assert_eq!(s.mkdir(at("f/d"), 0o777), Err(Errno::ENOTDIR));
    assert_eq!(s.rmdir(at("f")), Err(Errno::ENOTDIR));
    assert_eq!(s.unlink(at("d")), Err(Errno::EISDIR));
    put(&s, &at("d/inner"), "1");
    assert_eq!(s.rmdir(at("d")), Err(Errno::ENOTEMPTY));
    assert_eq!(s.rename(at("f"), at("d")), Err(Errno::EISDIR));
    assert_eq!(s.rename(at("d"), at("f")), Err(Errno::ENOTDIR));
    assert_eq!(s.rename(at("d"), at("d/deeper")), Err(Errno::EINVAL));
    assert_eq!(s.rename(at("gone"), at("x")), Err(Errno::ENOENT));
    assert_eq!(s.readlink(at("f")), Err(Errno::EINVAL));
    assert_eq!(s.open("", O_RDONLY, 0), Err(Errno::ENOENT));
    assert_eq!(s.open(format!("{APP}/{}", "n".repeat(256)), O_RDONLY, 0), Err(Errno::ENAMETOOLONG));
    let fd = s.open(at("d"), O_RDONLY, 0).unwrap();
    assert_eq!(s.read(fd, &mut [0; 4]), Err(Errno::EISDIR));
    assert_eq!(s.rename(at("f"), "/storage/emulated/0/f"), Err(Errno::EXDEV));
}

#[test]
fn the_system_is_read_only_and_data_is_closed() {
    let s = session();
    assert_eq!(get(&s, "/etc/fixed.txt").unwrap(), "platform");
    assert_eq!(s.open("/system/etc/fixed.txt", O_RDWR, 0), Err(Errno::EROFS));
    assert_eq!(s.open("/system/etc/new", O_CREAT | O_WRONLY, 0o600), Err(Errno::EROFS));
    assert_eq!(s.unlink("/system/etc/fixed.txt"), Err(Errno::EROFS));
    assert_eq!(s.open("/data/new", O_CREAT | O_WRONLY, 0o600), Err(Errno::EACCES));
    assert_eq!(s.access("/data", R_OK), Err(Errno::EACCES));
    assert_eq!(s.access("/data", X_OK), Ok(()));
    assert_eq!(s.access("/system/etc/fixed.txt", R_OK), Ok(()));
    assert!(matches!(s.access("/system/etc/fixed.txt", W_OK), Err(Errno::EACCES | Errno::EROFS)));
    let stat = s.stat("/system/etc/fixed.txt").unwrap();
    assert_eq!((stat.uid, stat.mode, stat.size), (0, S_IFREG | 0o644, 8));
    assert_eq!(s.stat("/").unwrap().mode, S_IFDIR | 0o755);
    assert_eq!(s.lstat("/sdcard").unwrap().mode & S_IFMT, S_IFLNK);
    assert_eq!(s.realpath("/sdcard").unwrap(), b"/storage/emulated/0");
}

#[test]
fn a_file_of_the_image_alone_is_not_there() {
    let s = session();
    let at = "/system/etc/fixed.txt";
    s.mount(Mount { at: at.to_owned(), source: MountSource::Nothing }).unwrap();
    assert_eq!(s.open(at, O_RDONLY, 0), Err(Errno::ENOENT));
    assert_eq!(s.stat(at), Err(Errno::ENOENT));
    assert!(s.read_dir("/system/etc").unwrap().iter().all(|entry| entry.name != "fixed.txt"));
    assert!(!get(&s, "/proc/self/mounts").unwrap().contains("fixed.txt"));
}

#[test]
fn shared_storage_has_the_names_of_the_app() {
    let s = session();
    const CARD: &str = "/storage/emulated/0";
    let all = ["10:30.png", "CON", "a", "dot.", "q?*<>|", "space "];
    for name in all {
        put(&s, &format!("{CARD}/{name}"), name);
    }
    assert_eq!(names(&s, CARD), all);
    for name in all {
        assert_eq!(get(&s, &format!("{CARD}/{name}")).unwrap(), name);
    }
    assert_eq!(get(&s, &format!("{CARD}/a/deeper")), Err(Errno::ENOTDIR));
    assert_eq!(get(&s, &format!("{CARD}/none/deeper")), Err(Errno::ENOENT));
}

#[test]
fn numbers_of_files_are_those_of_a_phone() {
    let s = session();
    let long = format!("{APP}/{}", "l".repeat(255));
    put(&s, &long, "x");
    assert_eq!(s.stat(&long).unwrap().size, 1);
    s.symlink("a", format!("{APP}/link")).unwrap();
    let folder = s.stat(APP).unwrap();
    assert!(folder.nlink >= 2 && folder.blocks == 8, "{folder:?}");
    for path in [APP, &long, "/proc/version", &format!("{APP}/link")] {
        assert!(s.lstat(path).unwrap().ino < 1 << 48, "{path}");
    }
    let fd = s.open(&long, O_RDONLY, 0).unwrap();
    s.unlink(&long).unwrap();
    let shown = s.readlink(format!("/proc/self/fd/{fd}")).unwrap();
    assert!(shown.ends_with(b"l (deleted)"), "{}", String::from_utf8_lossy(&shown));
}

#[test]
fn links_are_followed_in_the_guest() {
    let s = session();
    let at = |n: &str| format!("{APP}/{n}");
    s.mkdir(at("dir"), 0o700).unwrap();
    put(&s, &at("dir/f"), "deep");
    s.symlink("dir", at("l")).unwrap();
    s.symlink(at("dir/f"), at("abs")).unwrap();
    s.symlink("../../org.example/dir/../abs", at("dir/up")).unwrap();
    s.symlink("loop", at("loop")).unwrap();
    s.symlink("nowhere", at("dead")).unwrap();
    assert_eq!(get(&s, &at("l/f")).unwrap(), "deep");
    assert_eq!(get(&s, &at("abs")).unwrap(), "deep");
    assert_eq!(get(&s, &at("dir/up")).unwrap(), "deep");
    assert_eq!(get(&s, &at("loop")), Err(Errno::ELOOP));
    assert_eq!(get(&s, &at("dead")), Err(Errno::ENOENT));
    assert_eq!(s.open(at("abs"), O_RDONLY | O_NOFOLLOW, 0), Err(Errno::ELOOP));
    assert_eq!(s.readlink(at("l")).unwrap(), b"dir");
    assert_eq!(s.lstat(at("l")).unwrap().size, 3);
    assert!(s.lstat(at("l")).unwrap().is_symlink());
    assert!(s.stat(at("l")).unwrap().is_dir());
    assert_eq!(s.realpath(at("l/f")).unwrap(), at("dir/f").as_bytes());
    assert_eq!(names(&s, APP), ["abs", "dead", "dir", "l", "loop"]);
    assert_eq!(s.symlink("x", at("l")), Err(Errno::EEXIST));
    // A new file through a link whose target does not exist.
    put(&s, &at("dead"), "made");
    assert_eq!(get(&s, &at("nowhere")).unwrap(), "made");
    s.unlink(at("l")).unwrap();
    assert_eq!(s.lstat(at("l")), Err(Errno::ENOENT));
    s.rename(at("dir"), at("moved")).unwrap();
    assert_eq!(s.readlink(at("moved/up")).unwrap(), b"../../org.example/dir/../abs");
    s.unlink(at("moved/f")).unwrap();
    assert_eq!(s.rmdir(at("moved")), Err(Errno::ENOTEMPTY));
    s.unlink(at("moved/up")).unwrap();
    s.rmdir(at("moved")).unwrap();
}

#[test]
fn names_that_hosts_refuse() {
    let s = session();
    let all = ["Foo", "FOO", "foo", "a:b", "con", "x%2F", "q?", "dot.", "Ünï", "ünï", "tab\t", "back\\slash"];
    for n in all {
        put(&s, &format!("{APP}/{n}"), n);
    }
    for n in all {
        assert_eq!(get(&s, &format!("{APP}/{n}")).unwrap(), n);
    }
    let mut want = all.to_vec();
    want.sort();
    assert_eq!(names(&s, APP), want);
    s.unlink(format!("{APP}/FOO")).unwrap();
    assert_eq!(get(&s, &format!("{APP}/FOO")), Err(Errno::ENOENT));
    assert_eq!(get(&s, &format!("{APP}/Foo")).unwrap(), "Foo");
    s.rename(format!("{APP}/Foo"), format!("{APP}/fOO")).unwrap();
    assert_eq!(get(&s, &format!("{APP}/fOO")).unwrap(), "Foo");
    assert_eq!(get(&s, &format!("{APP}/Foo")), Err(Errno::ENOENT));
    s.mkdir(format!("{APP}/Dir"), 0o700).unwrap();
    s.mkdir(format!("{APP}/dir"), 0o700).unwrap();
    put(&s, &format!("{APP}/Dir/in"), "1");
    assert_eq!(names(&s, &format!("{APP}/dir")), Vec::<String>::new());
    let raw = [APP.as_bytes(), b"/\xff\xfe"].concat();
    s.close(s.open(&raw, O_CREAT | O_WRONLY, 0o600).unwrap()).unwrap();
    assert_eq!(s.stat(&raw).unwrap().size, 0);
}

#[test]
fn permission_bits_are_kept() {
    let s = session();
    let f = format!("{APP}/p");
    put(&s, &f, "1");
    assert_eq!(s.stat(&f).unwrap().mode, S_IFREG | 0o600);
    s.chmod(&f, 0o640).unwrap();
    assert_eq!(s.stat(&f).unwrap().mode, S_IFREG | 0o640);
    s.chmod(&f, 0o400).unwrap();
    assert_eq!(s.open(&f, O_RDWR, 0), Err(Errno::EACCES));
    assert_eq!(s.access(&f, W_OK), Err(Errno::EACCES));
    let fd = s.open(&f, O_RDONLY, 0).unwrap();
    s.fchmod(fd, 0o755).unwrap();
    assert_eq!(s.fstat(fd).unwrap().mode, S_IFREG | 0o755);
    assert_eq!(s.access(&f, X_OK), Ok(()));
    s.rename(&f, format!("{APP}/q")).unwrap();
    assert_eq!(s.stat(format!("{APP}/q")).unwrap().mode, S_IFREG | 0o755);
    assert_eq!(s.umask(Some(0o022)), 0o077);
    s.mkdir(format!("{APP}/open"), 0o777).unwrap();
    assert_eq!(s.stat(format!("{APP}/open")).unwrap().mode, S_IFDIR | 0o755);
    assert_eq!(s.fchown(fd, 0, 0), Err(Errno::EPERM));
    // Bits outlive the session.
    let dir = s.dir.clone();
    let os = Os::new(common::config(&dir)).unwrap();
    assert_eq!(os.stat(format!("{APP}/q")).unwrap().mode, S_IFREG | 0o755);
}

#[test]
fn a_file_without_a_name_lives_until_it_is_closed() {
    let s = session();
    let f = format!("{APP}/t");
    let fd = s.open(&f, O_CREAT | O_RDWR, 0o600).unwrap();
    s.write(fd, b"still here").unwrap();
    s.unlink(&f).unwrap();
    assert_eq!(s.stat(&f), Err(Errno::ENOENT));
    put(&s, &f, "other");
    let mut b = [0; 16];
    assert_eq!(s.pread(fd, &mut b, 0).unwrap(), 10);
    let again = s.open(format!("/proc/self/fd/{fd}"), O_RDONLY, 0).unwrap();
    assert_eq!(s.read(again, &mut b).unwrap(), 10);
    assert_eq!(&b[..10], b"still here");
    // A rename replaces a file that somebody reads.
    let old = s.open(&f, O_RDONLY, 0).unwrap();
    put(&s, &format!("{APP}/new"), "fresh");
    s.rename(format!("{APP}/new"), &f).unwrap();
    assert_eq!(s.read(old, &mut b).unwrap(), 5);
    assert_eq!(&b[..5], b"other");
    assert_eq!(get(&s, &f).unwrap(), "fresh");
}

#[test]
fn times_and_hard_links() {
    let s = session();
    let (f, l) = (format!("{APP}/f"), format!("{APP}/l"));
    put(&s, &f, "1");
    let (a, m) = (Time { sec: 1_000_000_000, nsec: 0 }, Time { sec: 1_500_000_000, nsec: 123_456_700 });
    s.utimensat(AT_FDCWD, &f, Some(a), Some(m), 0).unwrap();
    let stat = s.stat(&f).unwrap();
    assert_eq!((stat.atime, stat.mtime), (a, m));
    s.utimensat(AT_FDCWD, &f, None, Some(a), 0).unwrap();
    assert_eq!(s.stat(&f).unwrap().mtime, a);
    s.link(&f, &l).unwrap();
    assert_eq!(s.stat(&l).unwrap().ino, stat.ino);
    assert_eq!(s.stat(&l).unwrap().nlink, 2);
    assert_eq!(s.link(&f, &l), Err(Errno::EEXIST));
    let disk = s.statfs(&f).unwrap().blocks;
    assert!(disk > 0);
    // Apps ask these folders how much room there is.
    for folder in ["/data", "/data/local"] {
        assert_eq!(s.statfs(folder).map(|s| s.blocks), Ok(disk), "{folder}");
    }
    assert!(s.statfs("/").unwrap().blocks > 0);
}

#[test]
fn folders_list_names_and_mounts() {
    let s = session();
    let shell = Actor { uid: 2000, gid: 2000, groups: &[2000] };
    assert!(act_as(Some(shell), || names(&s, "/")).contains(&"proc".to_owned()));
    assert!(names(&s, "/system").contains(&"etc".to_owned()));
    for i in 0..300 {
        s.mkdir(format!("{APP}/d{i}"), 0o700).unwrap();
    }
    let fd = s.open(APP, O_RDONLY | O_DIRECTORY, 0).unwrap();
    let mut seen = 0;
    loop {
        let n = s.next_entries(fd, |e, _| e.len().min(7)).unwrap();
        seen += n;
        if n == 0 {
            break;
        }
    }
    assert_eq!(seen, 300);
    s.lseek(fd, 0, SEEK_SET).unwrap();
    s.rmdir(format!("{APP}/d0")).unwrap();
    assert_eq!(s.next_entries(fd, |e, _| e.len()).unwrap(), 299);
    s.fchdir(fd).unwrap();
    assert_eq!(s.getcwd(), APP.as_bytes());
    assert!(s.stat("d1").unwrap().is_dir());
    let sub = s.open("d1", O_RDONLY, 0).unwrap();
    s.mkdirat(sub, "deeper", 0o700).unwrap();
    assert!(s.stat("d1/deeper/..").unwrap().is_dir());
    assert_eq!(s.fstatat(sub, "", AT_EMPTY_PATH).unwrap(), s.fstat(sub).unwrap());
}

#[test]
fn proc_and_dev() {
    let s = session();
    let pid = s.getpid();
    assert_eq!(s.readlink("/proc/self").unwrap(), pid.to_string().as_bytes());
    assert!(get(&s, "/proc/self/status").unwrap().contains(&format!("Pid:\t{pid}\n")));
    assert!(get(&s, "/proc/meminfo").unwrap().starts_with("MemTotal:"));
    assert!(get(&s, "/proc/self/maps").unwrap().contains("rw-s"));
    assert_eq!(get(&s, "/proc/self/cmdline").unwrap(), "app\0");
    assert!(get(&s, "/proc/cpuinfo").unwrap().contains("processor\t: 0"));
    assert_eq!(s.open("/proc/1/status", O_RDONLY, 0), Err(Errno::ENOENT));
    assert_eq!(s.open("/proc/net/tcp", O_RDONLY, 0), Err(Errno::EACCES));
    let task = s.new_thread("worker");
    assert_eq!(get(&s, &format!("/proc/self/task/{}/comm", task.tid())).unwrap(), "worker\n");
    let fd = s.open("/dev/null", O_RDWR, 0).unwrap();
    assert_eq!(s.write(fd, b"gone").unwrap(), 4);
    assert_eq!(s.read(fd, &mut [1; 4]).unwrap(), 0);
    let fd = s.open("/dev/urandom", O_RDONLY, 0).unwrap();
    let mut b = [0; 32];
    assert_eq!(s.read(fd, &mut b).unwrap(), 32);
    assert_ne!(b, [0; 32]);
    assert_eq!(s.readlink(format!("/proc/self/fd/{fd}")).unwrap(), b"/dev/urandom");
    s.add_synthetic("/proc/cpuinfo", |os| format!("cores {}", os.cpu_count()).into_bytes()).unwrap();
    assert!(get(&s, "/proc/cpuinfo").unwrap().starts_with("cores "));
}

#[test]
fn processors_have_files() {
    let s = session();
    let (cpu, last) = ("/sys/devices/system/cpu", s.cpu_count() - 1);
    let all = names(&s, cpu);
    for name in ["cpu0", &format!("cpu{last}"), "possible", "present", "online", "kernel_max"] {
        assert_eq!(all.iter().filter(|n| *n == name).count(), 1, "{name} in {all:?}");
    }
    let mut own = names(&s, &format!("{cpu}/cpu{last}"));
    own.retain(|n| !n.starts_with('.'));
    own.sort();
    assert_eq!(own, ["cpu_capacity", "cpufreq", "online", "topology"]);
    assert_eq!(get(&s, &format!("{cpu}/cpu{last}/topology/core_id")).unwrap(), format!("{last}\n"));
    assert_eq!(get(&s, &format!("{cpu}/cpu0/topology/core_siblings_list")).unwrap(), format!("0-{last}\n"));
    assert_eq!(get(&s, &format!("{cpu}/cpu0/cpufreq/cpuinfo_max_freq")).unwrap(), "2800000\n");
    for wrong in [format!("cpu{}", last + 1), "cpu00".into(), "cpu0/none".into(), "cpufreq/policy01".into()] {
        assert_eq!(get(&s, &format!("{cpu}/{wrong}")), Err(Errno::ENOENT), "{wrong}");
    }
}

#[test]
fn descriptors() {
    let s = session();
    let f = format!("{APP}/d");
    let a = s.open(&f, O_CREAT | O_RDWR | O_CLOEXEC, 0o600).unwrap();
    let b = s.dup(a).unwrap();
    assert_eq!((s.fcntl(a, F_GETFD, 0), s.fcntl(b, F_GETFD, 0)), (Ok(1), Ok(0)));
    s.write(a, b"abc").unwrap();
    assert_eq!(s.lseek(b, 0, SEEK_CUR).unwrap(), 3);
    assert_eq!(s.fcntl(a, F_DUPFD, 100).unwrap(), 100);
    assert_eq!(s.dup2(a, 50, false).unwrap(), 50);
    assert_eq!(s.dup2(a, 50, false).unwrap(), 50);
    assert_eq!(s.fcntl(a, F_GETFL, 0).unwrap() & O_ACCMODE, O_RDWR);
    s.fcntl(a, F_SETFL, (O_NONBLOCK | O_APPEND) as i64).unwrap();
    assert_eq!(s.fcntl(b, F_GETFL, 0).unwrap(), O_RDWR | O_NONBLOCK | O_APPEND);
    s.close_range(3, 200, false).unwrap();
    assert_eq!(s.fstat(50), Err(Errno::EBADF));
    s.setrlimit(RLIMIT_NOFILE, 4, 32_768).unwrap();
    let mut last = Ok(0);
    for _ in 0..5 {
        last = s.dup(a);
    }
    assert_eq!(last, Err(Errno::EMFILE));
}

#[test]
fn locks() {
    let s = session();
    let f = format!("{APP}/lock");
    let a = s.open(&f, O_CREAT | O_RDWR, 0o600).unwrap();
    let b = s.open(&f, O_RDWR, 0).unwrap();
    s.flock(a, LOCK_EX).unwrap();
    assert_eq!(s.flock(b, LOCK_SH | LOCK_NB), Err(Errno::EAGAIN));
    let os = s.os.clone();
    let t = std::thread::spawn(move || os.flock(b, LOCK_EX));
    std::thread::sleep(std::time::Duration::from_millis(20));
    s.close(a).unwrap();
    t.join().unwrap().unwrap();
    let c = s.open(&f, O_RDWR, 0).unwrap();
    s.ofd_lock(b, F_WRLCK, 0, 10, false).unwrap();
    assert_eq!(s.ofd_lock(c, F_RDLCK, 5, 1, false), Err(Errno::EAGAIN));
    s.ofd_lock(c, F_RDLCK, 10, 0, false).unwrap();
    s.ofd_lock(b, F_UNLCK, 5, 5, false).unwrap();
    s.ofd_lock(c, F_WRLCK, 5, 5, false).unwrap();
}

#[test]
fn locks_of_a_process() {
    let s = session();
    let f = format!("{APP}/base.db");
    let (a, b) = (s.open(&f, O_CREAT | O_RDWR, 0o600).unwrap(), s.open(&f, O_RDWR, 0).unwrap());
    let (other, end) = s.child(Child { folder: "/".into(), ..Child::default() }).unwrap();
    let c = other.open(&f, O_RDWR, 0).unwrap();
    // Its own locks never stand in the way of a process.
    s.record_lock(a, F_WRLCK, 0, 10, false).unwrap();
    s.record_lock(b, F_WRLCK, 5, 10, false).unwrap();
    assert_eq!(s.find_lock(b, F_WRLCK, 0, 0, false), Ok(None));
    assert_eq!(other.record_lock(c, F_RDLCK, 14, 1, false), Err(Errno::EAGAIN));
    other.record_lock(c, F_RDLCK, 15, 0, false).unwrap();
    let found = other.find_lock(c, F_RDLCK, 0, 0, false).unwrap().unwrap();
    assert_eq!((found.exclusive, found.pid, found.start), (true, s.getpid(), 0));
    let found = s.find_lock(a, F_WRLCK, 0, 0, false).unwrap().unwrap();
    assert_eq!(found, Obstacle { exclusive: false, start: 15, len: 0, pid: other.getpid() });
    // Those of an open file count too.
    assert_eq!(s.ofd_lock(a, F_RDLCK, 0, 1, false), Err(Errno::EAGAIN));
    // Two that wait for each other.
    let waiter = std::thread::spawn({
        let other = other.clone();
        move || other.record_lock(c, F_WRLCK, 0, 1, true)
    });
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(s.record_lock(a, F_WRLCK, 20, 1, true), Err(Errno::EDEADLK));
    // The first descriptor that closes takes the locks of the process with it.
    s.close(b).unwrap();
    assert_eq!(waiter.join().unwrap(), Ok(()));
    assert_eq!(s.record_lock(a, F_RDLCK, 0, 1, false), Err(Errno::EAGAIN));
    let next = other.next_program(vec!["next".into()], vec![]);
    // SAFETY: the process has no memory.
    unsafe { other.release() };
    assert_eq!(s.record_lock(a, F_RDLCK, 0, 1, false), Err(Errno::EAGAIN), "the next program has it");
    // SAFETY: as above.
    unsafe { next.release() };
    end.tell(0);
    s.record_lock(a, F_WRLCK, 0, 0, false).unwrap();
    let reader = s.open(&f, O_RDONLY, 0).unwrap();
    assert_eq!(s.record_lock(reader, F_WRLCK, 0, 0, false), Err(Errno::EBADF));
}

#[test]
fn inotify_tells_about_changes() {
    let s = session();
    let i = s.inotify_init(O_NONBLOCK).unwrap();
    let w = s
        .inotify_add_watch(i, APP, IN_CREATE | IN_DELETE | IN_CLOSE_WRITE | IN_MOVED_TO | IN_MOVED_FROM)
        .unwrap();
    put(&s, &format!("{APP}/n"), "1");
    s.rename(format!("{APP}/n"), format!("{APP}/m")).unwrap();
    s.unlink(format!("{APP}/m")).unwrap();
    let mut b = [0u8; 1024];
    let n = s.read(i, &mut b).unwrap();
    let mut events = vec![];
    let mut rest = &b[..n];
    while !rest.is_empty() {
        let word = |k: usize| u32::from_le_bytes(rest[k * 4..k * 4 + 4].try_into().unwrap());
        assert_eq!(word(0) as i32, w);
        let len = word(3) as usize;
        let name = String::from_utf8_lossy(&rest[16..16 + len]).trim_end_matches('\0').to_owned();
        events.push((word(1), name));
        rest = &rest[16 + len..];
    }
    let want =
        [(IN_CREATE, "n"), (IN_CLOSE_WRITE, "n"), (IN_MOVED_FROM, "n"), (IN_MOVED_TO, "m"), (IN_DELETE, "m")];
    assert_eq!(events, want.map(|(m, n)| (m, n.to_owned())));
    assert_eq!(s.read(i, &mut b), Err(Errno::EAGAIN));
    s.inotify_rm_watch(i, w).unwrap();
    assert_eq!(s.read(i, &mut b), Ok(16));
    // A watch ends with its folder, also when nobody asked for that event.
    let folder = format!("{APP}/watched");
    s.mkdir(&folder, 0o700).unwrap();
    let w = s.inotify_add_watch(i, &folder, IN_CREATE).unwrap();
    s.rmdir(&folder).unwrap();
    assert_eq!(s.read(i, &mut b), Ok(16));
    assert_eq!(b[..8], [w.to_le_bytes(), IN_IGNORED.to_le_bytes()].concat());
    assert_eq!(s.inotify_rm_watch(i, w), Err(Errno::EINVAL));
}

#[test]
fn long_names_stand_beside_those_in_another_case() {
    let s = session();
    put(&s, &format!("{APP}/Note"), "1");
    put(&s, &format!("{APP}/note"), "2");
    for name in ["l".repeat(255), "\u{436}".repeat(120)] {
        let path = format!("{APP}/{name}");
        assert_eq!(s.stat(&path).unwrap_err(), Errno::ENOENT);
        put(&s, &path, "long");
        assert_eq!(get(&s, &path).unwrap(), "long");
        s.unlink(&path).unwrap();
    }
    assert_eq!(
        (get(&s, &format!("{APP}/Note")), get(&s, &format!("{APP}/note"))),
        (Ok("1".into()), Ok("2".into()))
    );
}

#[test]
fn the_shared_storage_ignores_case() {
    let s = session();
    s.mkdir("/sdcard/Download", 0o770).unwrap();
    assert_eq!(s.mkdir("/sdcard/download", 0o770), Err(Errno::EEXIST));
    put(&s, "/sdcard/download/Song.Mp3", "la");
    assert_eq!(get(&s, "/sdcard/DOWNLOAD/song.mp3").unwrap(), "la");
    assert_eq!(names(&s, "/sdcard/download"), ["Song.Mp3"]);
    put(&s, "/sdcard/Download/song.mp3", "li");
    assert_eq!(names(&s, "/sdcard/Download"), ["Song.Mp3"]);
    // Another case is another name, also for a folder that has something in it.
    s.rename("/sdcard/Download/Song.Mp3", "/sdcard/Download/SONG.mp3").unwrap();
    assert_eq!(names(&s, "/sdcard/Download"), ["SONG.mp3"]);
    s.rename("/sdcard/Download", "/sdcard/DownLoad").unwrap();
    assert!(names(&s, "/sdcard").contains(&"DownLoad".to_owned()));
    assert_eq!(get(&s, "/sdcard/Download/song.mp3").unwrap(), "li");
    s.unlink("/sdcard/download/song.MP3").unwrap();
    s.rmdir("/sdcard/DOWNLOAD").unwrap();
    assert_eq!(s.stat("/sdcard/DownLoad").unwrap_err(), Errno::ENOENT);
    // The files of an app keep their case.
    put(&s, &format!("{APP}/a"), "1");
    assert_eq!(s.stat(format!("{APP}/A")).unwrap_err(), Errno::ENOENT);
}

#[test]
fn the_shared_storage_keeps_its_modes() {
    let s = session();
    s.mkdir("/sdcard/saves", 0o770).unwrap();
    put(&s, "/sdcard/saves/one", "1");
    for path in ["/sdcard/saves", "/sdcard/saves/one"] {
        let before = s.stat(path).unwrap().mode;
        s.chmod(path, 0o700).unwrap();
        assert_eq!(s.stat(path).unwrap().mode, before, "{path}");
    }
    let fd = s.open("/sdcard/saves/one", O_RDONLY, 0).unwrap();
    s.fchmod(fd, 0o600).unwrap();
    s.close(fd).unwrap();
    assert_eq!(s.chmod("/sdcard/saves/two", 0o700), Err(Errno::ENOENT));
}

#[test]
fn the_shared_storage_counts_its_changes() {
    let s = session();
    s.mkdir("/sdcard/DCIM", 0o770).unwrap();
    let mut last = s.storage_changes();
    let mut has_changed = |what: &str, wanted: bool| {
        let now = s.storage_changes();
        assert_eq!(now != last, wanted, "{what}");
        last = now;
    };
    put(&s, "/sdcard/DCIM/a.jpg", "1");
    has_changed("a new file", true);
    let fd = s.open("/sdcard/DCIM/a.jpg", O_WRONLY, 0).unwrap();
    s.write(fd, b"22").unwrap();
    has_changed("an open file", false);
    s.close(fd).unwrap();
    has_changed("a file that was written", true);
    assert_eq!(get(&s, "/sdcard/DCIM/a.jpg").unwrap(), "22");
    has_changed("a file that was read", false);
    s.rename("/sdcard/DCIM/a.jpg", "/sdcard/DCIM/b.jpg").unwrap();
    has_changed("another name", true);
    s.unlink("/sdcard/DCIM/b.jpg").unwrap();
    has_changed("a file that is gone", true);
    for folder in ["Android", "Android/data", "Android/data/a.b"] {
        s.mkdir(format!("/sdcard/{folder}"), 0o770).unwrap();
    }
    has_changed("new folders", true);
    put(&s, "/sdcard/Android/data/a.b/log", "1");
    put(&s, &format!("{APP}/log"), "1");
    has_changed("files of an app", false);
}

#[test]
fn properties() {
    let s = session();
    s.set_property("ro.build.version.sdk", "34").unwrap();
    s.set_property("debug.x", "1").unwrap();
    s.set_property("debug.x", "22").unwrap();
    s.set_property("ro.long", &"v".repeat(200)).unwrap();
    assert_eq!(s.property("debug.x").as_deref(), Some("22"));
    assert_eq!(s.set_property("ro.long", "x"), Err(Errno::EPERM));
    let stat = s.stat("/dev/__properties__").unwrap();
    assert_eq!((stat.uid, stat.gid, stat.mode & 0o022), (0, 0, 0));
    let fd = s.open("/dev/__properties__", O_RDONLY, 0).unwrap();
    let mut head = [0; 16];
    s.read(fd, &mut head).unwrap();
    assert_eq!(&head[8..12], &0x504f_5250u32.to_le_bytes());
}

#[test]
fn a_file_in_memory_covers_one_of_a_mount() {
    let s = session();
    let before = get(&s, "/system/etc/fixed.txt").unwrap();
    s.add_file("/system/etc/fixed.txt", b"mine".to_vec(), 0o644).unwrap();
    s.add_file("/system/etc/new", b"more".to_vec(), 0o644).unwrap();
    assert_ne!(before, "mine");
    assert_eq!(get(&s, "/system/etc/fixed.txt").unwrap(), "mine");
    assert_eq!(get(&s, "/system/etc/../etc/new").unwrap(), "more");
    assert_eq!(s.stat("/system/etc/fixed.txt").unwrap().size, 4);
    let all = names(&s, "/system/etc");
    assert_eq!(all.iter().filter(|n| *n == "fixed.txt").count(), 1);
    assert!(all.contains(&"new".to_owned()));
}

#[test]
fn a_late_file_is_made_when_somebody_wants_it() {
    let s = session();
    let made = Arc::new(AtomicU32::new(0));
    let count = made.clone();
    let make = move || {
        count.fetch_add(1, Ordering::Relaxed);
        b"late".to_vec()
    };
    s.add_late_file("/system/etc/fixed.txt", make, 0o644).unwrap();
    s.add_late_file("/system/etc/never", || unreachable!("nobody opens it"), 0o644).unwrap();
    assert_eq!(made.load(Ordering::Relaxed), 0);
    std::thread::scope(|t| {
        for _ in 0..4 {
            t.spawn(|| assert_eq!(get(&s, "/system/etc/fixed.txt").unwrap(), "late"));
        }
    });
    assert_eq!(s.stat("/system/etc/fixed.txt").unwrap().size, 4);
    assert_eq!(made.load(Ordering::Relaxed), 1);
}

#[test]
fn extended_attributes() {
    let s = session();
    let path = format!("{APP}/a.txt");
    put(&s, &path, "a");
    assert_eq!(s.getxattr(&path, "user.a", true), Err(Errno::ENODATA));
    s.setxattr(&path, "user.a", b"\0one", 0, true).unwrap();
    assert_eq!(s.setxattr(&path, "user.a", b"two", 1, true), Err(Errno::EEXIST));
    assert_eq!(s.setxattr(&path, "user.b", b"two", 2, true), Err(Errno::ENODATA));
    assert_eq!(s.setxattr(&path, "trusted.a", b"", 0, true), Err(Errno::EPERM));
    assert_eq!(s.setxattr(&path, "other", b"", 0, true), Err(Errno::EOPNOTSUPP));
    assert_eq!(s.setxattr(format!("{APP}/none"), "user.a", b"", 0, true), Err(Errno::ENOENT));
    let moved = format!("{APP}/b.txt");
    s.rename(&path, &moved).unwrap();
    assert_eq!(s.getxattr(&moved, "user.a", true).unwrap(), b"\0one");
    assert_eq!(s.listxattr(&moved, true).unwrap(), ["user.a", "security.selinux"]);
    s.removexattr(&moved, "user.a", true).unwrap();
    assert_eq!(s.removexattr(&moved, "user.a", true), Err(Errno::ENODATA));
    // A new file with an old name has nothing of the old one.
    s.setxattr(&moved, "user.a", b"x", 0, true).unwrap();
    s.unlink(&moved).unwrap();
    put(&s, &moved, "b");
    assert_eq!(s.getxattr(&moved, "user.a", true), Err(Errno::ENODATA));
}

#[test]
fn files_go_with_the_app() {
    let s = session();
    let path = format!("{APP}/lock");
    let open = || s.open(&path, O_CREAT | O_RDWR, 0o600).unwrap();
    // A thread of the host, such as one of `adb`, stays what it is.
    let of_host = open();
    let (of_app, kept) = std::thread::scope(|scope| {
        let app = scope.spawn(|| {
            s.adopt_thread(s.new_thread("app"));
            let (of_app, kept) = (open(), open());
            s.keep_file(kept).unwrap();
            s.flock(of_app, LOCK_EX).unwrap();
            (of_app, kept)
        });
        app.join().unwrap()
    });
    assert_eq!(s.flock(of_host, LOCK_EX | LOCK_NB), Err(Errno::EAGAIN));
    s.close_files_of_app();
    assert_eq!(s.fstat(of_app).err(), Some(Errno::EBADF));
    assert!(s.fstat(kept).is_ok());
    assert_eq!(s.flock(of_host, LOCK_EX | LOCK_NB), Ok(()));
    assert_eq!(s.keep_file(of_app), Err(Errno::EBADF));
    // An object of the app closes its file late. The number belongs to nobody else before that.
    let next = open();
    assert_ne!(next, of_app);
    assert_eq!(s.close(of_app), Ok(()));
    assert_eq!(s.close(of_app), Err(Errno::EBADF));
    assert!(s.fstat(next).is_ok());
    assert_eq!(open(), of_app);
}

#[test]
fn threads_make_one_file_at_once() {
    let s = session();
    for round in 0..200 {
        let path = format!("{APP}/one-{round}.json");
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    let fd = s.open(&path, O_CREAT | O_TRUNC | O_WRONLY, 0o600).unwrap();
                    s.write(fd, b"{}").unwrap();
                    s.close(fd).unwrap();
                });
            }
        });
        assert_eq!(s.stat(&path).unwrap().size, 2);
    }
}

#[test]
fn a_phone_has_files_of_its_own() {
    use bareapk_os::{Given, GivenFile};
    let s = session();
    let host = tempfile::tempdir().unwrap();
    std::fs::write(host.path().join("x"), "of the computer").unwrap();
    let file = |path: &str, what: Given| GivenFile { path: path.into(), what, mode: None, modified: None };
    let text = |text: &str| Given::Bytes(text.into());
    let mut files = vec![
        file("/sys/class/thermal/thermal_zone0/temp", text("27500\n")),
        file("/proc/version", text("Linux of a phone\n")),
        file("/data/local/x", Given::Host(host.path().join("x"))),
        file("/proc/stat", Given::Missing),
        file("/sys/devices/system/cpu/cpu0/online", Given::Missing),
    ];
    files[0].mode = Some(0o444);
    files[2].modified = Some(Time { sec: 1_600_000_000, nsec: 0 });
    files[0].modified = Some(Time { sec: 1_700_000_000, nsec: 0 });
    let mounts = get(&s, "/proc/mounts").unwrap();
    s.set_given_files(&files).unwrap();
    assert_eq!(get(&s, "/sys/class/thermal/thermal_zone0/temp").unwrap(), "27500\n");
    let stat = s.stat("/sys/class/thermal/thermal_zone0/temp").unwrap();
    assert_eq!((stat.mode & 0o777, stat.uid, stat.size, stat.mtime.sec), (0o444, 0, 6, 1_700_000_000));
    assert!(s.stat("/sys/class/thermal/thermal_zone0").unwrap().is_dir());
    assert_eq!(get(&s, "/proc/version").unwrap(), "Linux of a phone\n");
    assert_eq!(get(&s, "/data/local/x").unwrap(), "of the computer");
    let time = |path: &str| {
        let fd = s.open(path, O_RDONLY, 0).unwrap();
        let both = (s.stat(path).unwrap().mtime.sec, s.fstat(fd).unwrap().mtime.sec);
        s.close(fd).unwrap();
        both
    };
    assert_eq!(time("/data/local/x"), (1_600_000_000, 1_600_000_000));
    assert_eq!(s.open("/proc/stat", O_RDONLY, 0), Err(Errno::ENOENT));
    assert!(!names(&s, "/sys/devices/system/cpu/cpu0").contains(&"online".to_owned()));
    // No trace of how this works.
    assert_eq!(get(&s, "/proc/mounts").unwrap(), mounts);
    // Another list takes the place of the first one.
    s.set_given_files(&[file("/data/local/y", text("y"))]).unwrap();
    assert_eq!(get(&s, "/data/local/y").unwrap(), "y");
    assert!(s.stat("/data/local/x").is_err() && s.stat("/sys/class/thermal/thermal_zone0").is_err());
    assert!(get(&s, "/proc/version").unwrap().starts_with("Linux version"));
    let (path, _) = s.set_given_files(&[file("/a", Given::Host(host.path().join("none")))]).unwrap_err();
    assert_eq!(path, "/a");
}

#[test]
fn photos_of_the_phone_are_files_like_others() {
    use bareapk_os::{Given, GivenFile};
    let s = session();
    let photo = |path: &str| GivenFile {
        path: path.into(),
        what: Given::Bytes(b"photo".into()),
        mode: None,
        modified: None,
    };
    let count = s.storage_changes();
    let (one, two) = ("/sdcard/DCIM/Trip/one.jpg", "/sdcard/DCIM/Trip/two.jpg");
    s.set_given_files(&[photo(one), photo(two)]).unwrap();
    assert!(s.storage_changes() > count);
    let real = "/storage/emulated/0/DCIM/Trip";
    assert_eq!(names(&s, real), ["one.jpg", "two.jpg"]);
    assert!(s.is_given(&format!("{real}/one.jpg")));
    // The app writes beside them, and its own file is none of the phone.
    put(&s, &format!("{real}/own.jpg"), "own");
    assert!(!s.is_given(&format!("{real}/own.jpg")));
    assert_eq!(s.rename(one, "/sdcard/DCIM/Trip/new.jpg"), Err(Errno::EXDEV));
    s.unlink(one).unwrap();
    assert_eq!(s.unlink(one), Err(Errno::ENOENT));
    assert_eq!(names(&s, real), ["own.jpg", "two.jpg"]);
    // A file that stays in the list keeps what the app has done with it.
    put(&s, two, "changed");
    s.set_given_files(&[photo(two), photo("/sdcard/Download/a.pdf")]).unwrap();
    assert_eq!(get(&s, two).unwrap(), "changed");
    assert_eq!(get(&s, "/sdcard/Download/a.pdf").unwrap(), "photo");
}
