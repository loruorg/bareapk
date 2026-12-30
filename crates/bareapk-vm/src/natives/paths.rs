//! `java.nio.file`: the calls of `sun.nio.fs.UnixNativeDispatcher`. Paths come as addresses of texts that end with zero.

use std::sync::Mutex;

use bareapk_os::{Errno, Os, Stat, Time, abi::*};

use super::nio::bytes;
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

/// An open directory: its names, and how many of them were given out.
struct Folder(Mutex<std::vec::IntoIter<bareapk_os::DirEntry>>);

/// An open file with lines, which only the list of mounts uses.
struct Lines(Mutex<std::vec::IntoIter<Vec<u8>>>);

fn path(at: i64) -> Vec<u8> {
    if at == 0 {
        return Vec::new();
    }
    // SAFETY: the Java code keeps a buffer with a text that ends with zero there.
    unsafe { std::ffi::CStr::from_ptr(at as usize as *const std::ffi::c_char) }.to_bytes().to_vec()
}

fn call<T>(env: &Env, f: impl FnOnce(&Os) -> bareapk_os::Result<T>) -> Result<T, Thrown> {
    env.blocking(|| f(env.vm().os())).map_err(|e| throw(env, e))
}

fn attribute_name(at: i64) -> String {
    String::from_utf8_lossy(&path(at)).into_owned()
}

/// Copies the value of an attribute to a buffer of Java code. A buffer of size 0 only asks for the length.
fn give_value(env: &Env, value: &[u8], at: i64, size: i32) -> Result<i32, Thrown> {
    if size > 0 {
        if value.len() > size as usize {
            return Err(throw(env, Errno::ERANGE));
        }
        if !value.is_empty() {
            // SAFETY: the Java code has a buffer there that is at least as long.
            unsafe { bytes(at, value.len()) }.copy_from_slice(value);
        }
    }
    Ok(value.len() as i32)
}

fn throw(env: &Env, e: Errno) -> Thrown {
    match env.new_object("sun/nio/fs/UnixException", "(I)V", (e.raw(),)) {
        Ok(e) => env.throw_object(e),
        Err(t) => t,
    }
}

fn array(env: &Env, data: &[u8]) -> Result<Ref, Thrown> {
    env.new_array_from(bytemuck::cast_slice::<u8, i8>(data))
}

fn fill(env: &Env, to: Ref, s: &Stat) -> Result<(), Thrown> {
    env.set_field(to, "st_mode", s.mode as i32)?;
    env.set_field(to, "st_nlink", s.nlink as i32)?;
    env.set_field(to, "st_uid", s.uid as i32)?;
    env.set_field(to, "st_gid", s.gid as i32)?;
    for (name, value) in [
        ("st_ino", s.ino as i64),
        ("st_dev", s.dev as i64),
        ("st_rdev", s.rdev as i64),
        ("st_size", s.size),
        ("st_atime_sec", s.atime.sec),
        ("st_atime_nsec", s.atime.nsec),
        ("st_mtime_sec", s.mtime.sec),
        ("st_mtime_nsec", s.mtime.nsec),
        ("st_ctime_sec", s.ctime.sec),
        ("st_ctime_nsec", s.ctime.nsec),
    ] {
        env.set_field(to, name, value)?;
    }
    Ok(())
}

fn micros(t: i64) -> Option<Time> {
    Some(Time { sec: t.div_euclid(1_000_000), nsec: t.rem_euclid(1_000_000) * 1000 })
}

/// Names of users and groups that apps meet.
fn user_name(id: i32) -> Option<String> {
    Some(match id {
        0 => "root".into(),
        1000 => "system".into(),
        2000 => "shell".into(),
        9997 => "everybody".into(),
        3003 => "inet".into(),
        10_000..=19_999 => format!("u0_a{}", id - 10_000),
        _ => return None,
    })
}

fn user_id(name: &[u8]) -> i32 {
    let name = String::from_utf8_lossy(name);
    if let Some(n) = name.strip_prefix("u0_a").and_then(|n| n.parse::<i32>().ok()) {
        return 10_000 + n;
    }
    [0, 1000, 2000, 9997, 3003].into_iter().find(|id| user_name(*id).as_deref() == Some(&*name)).unwrap_or(-1)
}

pub(super) fn register(reg: &mut Registry) {
    let attributes = "(JLsun/nio/fs/UnixFileAttributes;)V";
    let mut c = reg.class("sun/nio/fs/UnixNativeDispatcher");
    // openat, futimes and fdopendir work.
    c.method("init", "()I", |_: &Env| 1 << 1 | 1 << 2 | 1 << 3)
        .method("getcwd", "()[B", |env: &Env| array(env, &env.vm().os().getcwd()))
        .method("dup", "(I)I", |env: &Env, fd: i32| call(env, |os| os.dup(fd)))
        .method("open0", "(JII)I", |env: &Env, p: i64, flags: i32, mode: i32| {
            let p = path(p);
            call(env, |os| os.open(&p, flags, mode as u32))
        })
        .method("openat0", "(IJII)I", |env: &Env, dir: i32, p: i64, flags: i32, mode: i32| {
            let p = path(p);
            call(env, |os| os.openat(dir, &p, flags, mode as u32))
        })
        .method("close", "(I)V", |env: &Env, fd: i32| call(env, |os| os.close(fd)))
        .method("read", "(IJI)I", |env: &Env, fd: i32, at: i64, n: i32| {
            // SAFETY: the Java code has a buffer of this size there.
            call(env, |os| os.read(fd, unsafe { bytes(at, n as usize) })).map(|n| n as i32)
        })
        .method("write", "(IJI)I", |env: &Env, fd: i32, at: i64, n: i32| {
            // SAFETY: as above.
            call(env, |os| os.write(fd, unsafe { bytes(at, n as usize) })).map(|n| n as i32)
        })
        .method("access0", "(JI)V", |env: &Env, p: i64, mode: i32| {
            let p = path(p);
            call(env, |os| os.access(&p, mode))
        })
        .method("exists0", "(J)Z", |env: &Env, p: i64| {
            let p = path(p);
            env.blocking(|| env.vm().os().stat(&p).is_ok())
        })
        .method("stat0", attributes, |env: &Env, p: i64, to: Ref| {
            let p = path(p);
            let s = call(env, |os| os.stat(&p))?;
            fill(env, to, &s)
        })
        .method("stat1", "(J)I", |env: &Env, p: i64| {
            let p = path(p);
            env.blocking(|| env.vm().os().stat(&p)).map_or(0, |s| s.mode as i32)
        })
        .method("lstat0", attributes, |env: &Env, p: i64, to: Ref| {
            let p = path(p);
            let s = call(env, |os| os.lstat(&p))?;
            fill(env, to, &s)
        })
        .method("fstat", "(ILsun/nio/fs/UnixFileAttributes;)V", |env: &Env, fd: i32, to: Ref| {
            let s = call(env, |os| os.fstat(fd))?;
            fill(env, to, &s)
        })
        .method(
            "fstatat0",
            "(IJILsun/nio/fs/UnixFileAttributes;)V",
            |env: &Env, dir: i32, p: i64, flags: i32, to: Ref| {
                let p = path(p);
                let s = call(env, |os| os.fstatat(dir, &p, flags))?;
                fill(env, to, &s)
            },
        )
        .method("chmod0", "(JI)V", |env: &Env, p: i64, mode: i32| {
            let p = path(p);
            call(env, |os| os.chmod(&p, mode as u32))
        })
        .method("fchmod", "(II)V", |env: &Env, fd: i32, mode: i32| call(env, |os| os.fchmod(fd, mode as u32)))
        .method("chown0", "(JII)V", |env: &Env, p: i64, u: i32, g: i32| {
            let p = path(p);
            call(env, |os| os.fchownat(AT_FDCWD, &p, u as u32, g as u32, 0))
        })
        .method("lchown0", "(JII)V", |env: &Env, p: i64, u: i32, g: i32| {
            let p = path(p);
            call(env, |os| os.fchownat(AT_FDCWD, &p, u as u32, g as u32, AT_SYMLINK_NOFOLLOW))
        })
        .method("fchown", "(III)V", |env: &Env, fd: i32, u: i32, g: i32| {
            call(env, |os| os.fchown(fd, u as u32, g as u32))
        })
        .method("utimes0", "(JJJ)V", |env: &Env, p: i64, access: i64, modified: i64| {
            let p = path(p);
            call(env, |os| os.utimensat(AT_FDCWD, &p, micros(access), micros(modified), 0))
        })
        .method("futimes", "(IJJ)V", |env: &Env, fd: i32, access: i64, modified: i64| {
            call(env, |os| os.futimens(fd, micros(access), micros(modified)))
        })
        .method("link0", "(JJ)V", |env: &Env, from: i64, to: i64| {
            let (from, to) = (path(from), path(to));
            call(env, |os| os.link(&from, &to))
        })
        .method("symlink0", "(JJ)V", |env: &Env, target: i64, link: i64| {
            let (target, link) = (path(target), path(link));
            call(env, |os| os.symlink(&target, &link))
        })
        .method("rename0", "(JJ)V", |env: &Env, from: i64, to: i64| {
            let (from, to) = (path(from), path(to));
            call(env, |os| os.rename(&from, &to))
        })
        .method("renameat0", "(IJIJ)V", |env: &Env, a: i32, from: i64, b: i32, to: i64| {
            let (from, to) = (path(from), path(to));
            call(env, |os| os.renameat2(a, &from, b, &to, 0))
        })
        .method("mkdir0", "(JI)V", |env: &Env, p: i64, mode: i32| {
            let p = path(p);
            call(env, |os| os.mkdir(&p, mode as u32))
        })
        .method("mknod0", "(JIJ)V", |env: &Env, p: i64, mode: i32, _: i64| {
            let p = path(p);
            call(env, |os| os.mknodat(AT_FDCWD, &p, mode as u32))
        })
        .method("rmdir0", "(J)V", |env: &Env, p: i64| {
            let p = path(p);
            call(env, |os| os.rmdir(&p))
        })
        .method("unlink0", "(J)V", |env: &Env, p: i64| {
            let p = path(p);
            call(env, |os| os.unlink(&p))
        })
        .method("unlinkat0", "(IJI)V", |env: &Env, dir: i32, p: i64, flags: i32| {
            let p = path(p);
            call(env, |os| os.unlinkat(dir, &p, flags))
        })
        .method("readlink0", "(J)[B", |env: &Env, p: i64| {
            let p = path(p);
            let to = call(env, |os| os.readlink(&p))?;
            array(env, &to)
        })
        .method("realpath0", "(J)[B", |env: &Env, p: i64| {
            let p = path(p);
            let to = call(env, |os| os.realpath(&p))?;
            array(env, &to)
        })
        .method("opendir0", "(J)J", |env: &Env, p: i64| {
            let p = path(p);
            let names = call(env, |os| os.read_dir(&p))?;
            Ok::<_, Thrown>(Peer::new(env, Folder(Mutex::new(names.into_iter()))))
        })
        .method("fdopendir", "(I)J", |env: &Env, fd: i32| {
            let names = call(env, |os| {
                let mut all = Vec::new();
                loop {
                    let n = os.next_entries(fd, |entries, _| {
                        all.extend(entries.iter().cloned());
                        entries.len()
                    })?;
                    if n == 0 {
                        break;
                    }
                }
                // The directory owns the descriptor from now on.
                os.close(fd)?;
                Ok(all)
            })?;
            Ok::<_, Thrown>(Peer::new(env, Folder(Mutex::new(names.into_iter()))))
        })
        .method("readdir", "(J)[B", |env: &Env, dir: Peer<Folder>| {
            let next = dir.0.lock().unwrap_or_else(|e| e.into_inner()).next();
            next.map_or(Ok(Ref::NULL), |e| array(env, e.name.as_bytes()))
        })
        .method("closedir", "(J)V", |_: &Env, dir: Peer<Folder>| dir.free())
        .method("statvfs0", "(JLsun/nio/fs/UnixFileStoreAttributes;)V", |env: &Env, p: i64, to: Ref| {
            let p = path(p);
            let s = call(env, |os| os.statfs(&p))?;
            for (name, v) in
                [("f_frsize", s.bsize), ("f_blocks", s.blocks), ("f_bfree", s.bfree), ("f_bavail", s.bavail)]
            {
                env.set_field(to, name, v as i64)?;
            }
            Ok(())
        })
        .method("pathconf0", "(JI)J", |_: &Env, _: i64, name: i32| if name == 3 { 255 } else { 4096i64 })
        .method("fpathconf", "(II)J", |_: &Env, _: i32, name: i32| if name == 3 { 255 } else { 4096i64 })
        .method("getpwuid", "(I)[B", |env: &Env, id: i32| match user_name(id) {
            Some(n) => array(env, n.as_bytes()),
            None => Err(throw(env, Errno::ENOENT)),
        })
        .method("getgrgid", "(I)[B", |env: &Env, id: i32| match user_name(id) {
            Some(n) => array(env, n.as_bytes()),
            None => Err(throw(env, Errno::ENOENT)),
        })
        .method("getpwnam0", "(J)I", |_: &Env, name: i64| user_id(&path(name)))
        .method("getgrnam0", "(J)I", |_: &Env, name: i64| user_id(&path(name)))
        .method("strerror", "(I)[B", |env: &Env, code: i32| {
            array(env, Errno::from_raw(code).message().as_bytes())
        })
        .method("fopen0", "(JJ)J", |env: &Env, p: i64, _: i64| open_lines(env, p))
        .method("fclose", "(J)V", |_: &Env, f: Peer<Lines>| f.free());
    let mut c = reg.class("sun/nio/fs/LinuxNativeDispatcher");
    c.method("init", "()V", |_: &Env| ())
        .method("setmntent0", "(JJ)J", |env: &Env, p: i64, _: i64| open_lines(env, p))
        .method("endmntent", "(J)V", |_: &Env, f: Peer<Lines>| f.free())
        .method("getmntent", "(JLsun/nio/fs/UnixMountEntry;)I", |env: &Env, f: Peer<Lines>, to: Ref| {
            let line = f.0.lock().unwrap_or_else(|e| e.into_inner()).next();
            let Some(line) = line else { return Ok(-1) };
            let mut parts = line.split(|b| *b == b' ');
            for name in ["name", "dir", "fstype", "opts"] {
                env.set_field(to, name, array(env, parts.next().unwrap_or(b""))?)?;
            }
            Ok::<_, Thrown>(0)
        })
        .method("fgetxattr0", "(IJJI)I", |env: &Env, fd: i32, name: i64, at: i64, size: i32| {
            let name = attribute_name(name);
            let value = call(env, |os| os.getxattr(os.file(fd)?.path(), &name, true))?;
            give_value(env, &value, at, size)
        })
        .method("flistxattr", "(IJI)I", |env: &Env, fd: i32, at: i64, size: i32| {
            let names = call(env, |os| os.listxattr(os.file(fd)?.path(), true))?;
            let all: Vec<u8> = names.iter().flat_map(|n| n.bytes().chain([0])).collect();
            give_value(env, &all, at, size)
        })
        .method("fremovexattr0", "(IJ)V", |env: &Env, fd: i32, name: i64| {
            let name = attribute_name(name);
            call(env, |os| os.removexattr(os.file(fd)?.path(), &name, true))
        })
        .method("fsetxattr0", "(IJJI)V", |env: &Env, fd: i32, name: i64, at: i64, size: i32| {
            let name = attribute_name(name);
            // SAFETY: the Java code has a buffer with as many bytes there.
            let value = if size > 0 { unsafe { bytes(at, size as usize) }.to_vec() } else { Vec::new() };
            call(env, |os| os.setxattr(os.file(fd)?.path(), &name, &value, 0, true))
        });
    reg.class("sun/nio/fs/UnixCopyFile").method(
        "transfer",
        "(IIJ)V",
        |env: &Env, to: i32, from: i32, cancel: i64| {
            call(env, |os| {
                let mut buffer = vec![0; 64 << 10];
                loop {
                    // SAFETY: the Java code has a flag there, or there is none.
                    if cancel != 0 && unsafe { (cancel as usize as *const i32).read_volatile() } != 0 {
                        return Err(Errno::ECANCELED);
                    }
                    let n = os.read(from, &mut buffer)?;
                    if n == 0 {
                        return Ok(());
                    }
                    let mut done = 0;
                    while done < n {
                        done += os.write(to, &buffer[done..n])?;
                    }
                }
            })
        },
    );
}

fn open_lines(env: &Env, p: i64) -> Result<Peer<Lines>, Thrown> {
    let p = String::from_utf8_lossy(&path(p)).into_owned();
    // The Java code asks for the list by its old name.
    let p = if p == "/etc/mtab" { "/proc/self/mounts".to_string() } else { p };
    let data = env.blocking(|| super::posix::read_file(env.vm().os(), &p)).map_err(|e| throw(env, e))?;
    let lines: Vec<Vec<u8>> =
        data.split(|b| *b == b'\n').filter(|l| !l.is_empty()).map(<[u8]>::to_vec).collect();
    Ok(Peer::new(env, Lines(Mutex::new(lines.into_iter()))))
}
