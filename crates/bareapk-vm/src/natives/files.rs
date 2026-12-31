//! `java.io` where it does not go through `libcore.io`.

use std::time::Duration;

use bareapk_os::{Errno, Os, abi::*};

use crate::object::Ref;
use crate::{Env, Registry, Thrown};

/// The main thread of an app waits until its settings are on the disk before the screen changes. A phone needs some
/// milliseconds for that.
const DISK_PATIENCE: Duration = Duration::from_millis(100);

pub(super) fn register(reg: &mut Registry) {
    let file = "(Ljava/lang/String;)Z";
    reg.class("java/io/UnixFileSystem")
        .method("initIDs", "()V", |_: &Env| ())
        .method(
            "canonicalize0",
            "(Ljava/lang/String;)Ljava/lang/String;",
            |env: &Env, _: Ref, path: String| env.blocking(|| canonical(env.vm().os(), &path)),
        )
        .method("createDirectory0", "(Ljava/io/File;)Z", |env: &Env, _: Ref, f: Ref| {
            let path = path_of(env, f)?;
            Ok::<_, Thrown>(env.blocking(|| env.vm().os().mkdir(&path, 0o777).is_ok()))
        })
        .method("createFileExclusively0", file, |env: &Env, _: Ref, path: String| {
            let made = env.blocking(|| {
                let os = env.vm().os();
                os.open(&path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0o600).and_then(|fd| os.close(fd))
            });
            match made {
                Ok(()) => Ok(true),
                Err(bareapk_os::Errno::EEXIST) => Ok(false),
                Err(e) => Err(env.throw_io(e.message())),
            }
        })
        .method("getBooleanAttributes0", "(Ljava/lang/String;)I", |env: &Env, _: Ref, path: String| {
            const EXISTS: i32 = 1;
            const REGULAR: i32 = 2;
            const DIRECTORY: i32 = 4;
            env.blocking(|| env.vm().os().stat(&path)).map_or(0, |s| {
                EXISTS | if s.is_file() { REGULAR } else { 0 } | if s.is_dir() { DIRECTORY } else { 0 }
            })
        })
        .method("getLastModifiedTime0", "(Ljava/io/File;)J", |env: &Env, _: Ref, f: Ref| {
            let path = path_of(env, f)?;
            Ok::<_, Thrown>(
                env.blocking(|| env.vm().os().stat(&path))
                    .map_or(0, |s| s.mtime.sec * 1000 + s.mtime.nsec / 1_000_000),
            )
        })
        .method("setLastModifiedTime0", "(Ljava/io/File;J)Z", |env: &Env, _: Ref, f: Ref, ms: i64| {
            let path = path_of(env, f)?;
            let time = bareapk_os::Time { sec: ms.div_euclid(1000), nsec: ms.rem_euclid(1000) * 1_000_000 };
            Ok::<_, Thrown>(env.blocking(|| {
                let os = env.vm().os();
                os.stat(&path)
                    .and_then(|s| os.utimensat(AT_FDCWD, &path, Some(s.atime), Some(time), 0))
                    .is_ok()
            }))
        })
        .method(
            "setPermission0",
            "(Ljava/io/File;IZZ)Z",
            |env: &Env, _: Ref, f: Ref, access: i32, on: bool, owner: bool| {
                let path = path_of(env, f)?;
                let bits = (access as u32 & 7) << 6;
                let bits = if owner { bits } else { bits | bits >> 3 | bits >> 6 };
                Ok::<_, Thrown>(change_mode(env, &path, |m| if on { m | bits } else { m & !bits }))
            },
        )
        .method("setReadOnly0", "(Ljava/io/File;)Z", |env: &Env, _: Ref, f: Ref| {
            let path = path_of(env, f)?;
            Ok::<_, Thrown>(change_mode(env, &path, |m| m & !0o222))
        })
        .method("getSpace0", "(Ljava/io/File;I)J", |env: &Env, _: Ref, f: Ref, what: i32| {
            let path = path_of(env, f)?;
            Ok::<_, Thrown>(env.blocking(|| env.vm().os().statfs(&path)).map_or(0, |s| {
                let blocks = [s.blocks, s.bfree, s.bavail].get(what as usize).copied().unwrap_or(0);
                (blocks * s.bsize) as i64
            }))
        })
        .method("getNameMax0", "(Ljava/lang/String;)J", |_: &Env, _: Ref, _: Ref| 255i64)
        .method("list0", "(Ljava/io/File;)[Ljava/lang/String;", |env: &Env, _: Ref, f: Ref| {
            let path = path_of(env, f)?;
            match env.blocking(|| env.vm().os().read_dir(&path)) {
                Ok(list) => {
                    let names: Vec<&str> =
                        list.iter().map(|e| &*e.name).filter(|n| !matches!(*n, "." | "..")).collect();
                    env.new_string_array(&names)
                }
                Err(_) => Ok(Ref::NULL),
            }
        });
    reg.class("java/io/FileDescriptor")
        .method("sync", "()V", |env: &Env, this: Ref| {
            let fd = env.descriptor(this)?;
            env.blocking(|| env.vm().os().fsync_within(fd, DISK_PATIENCE))
                .map_err(|_| env.throw("java/io/SyncFailedException", "sync failed"))
        })
        .method("isSocket", "(I)Z", |env: &Env, fd: i32| {
            env.vm().os().fstat(fd).is_ok_and(|s| s.mode & S_IFMT == S_IFSOCK)
        });
    reg.class("java/io/FileInputStream")
        .method("available0", "()I", |env: &Env, this: Ref| {
            let number = env.descriptor(env.field(this, "fd")?)?;
            let os = env.vm().os();
            let left = || -> bareapk_os::Result<i64> {
                let s = os.fstat(number)?;
                if s.is_file() {
                    return Ok((s.size - os.lseek(number, 0, SEEK_CUR)? as i64).max(0));
                }
                let mut data = [0; 4];
                match os.ioctl(number, FIONREAD, 0, &mut data) {
                    // Files that the system writes when somebody reads them do not know their length.
                    Err(Errno::ENOTTY | Errno::EINVAL) => Ok(0),
                    done => done.map(|_| i32::from_le_bytes(data).into()),
                }
            };
            env.blocking(left).map(|n| n.min(i32::MAX.into()) as i32).map_err(|e| env.throw_io(e.message()))
        })
        .method("skip0", "(J)J", |env: &Env, this: Ref, n: i64| {
            let number = env.descriptor(env.field(this, "fd")?)?;
            let os = env.vm().os();
            let before = os.lseek(number, 0, SEEK_CUR).map_err(|_| {
                let e = env.new_object("java/io/FileInputStream$UseManualSkipException", "()V", ());
                e.map_or_else(|t| t, |e| env.throw_object(e))
            })?;
            let after = os.lseek(number, n, SEEK_CUR).map_err(|e| env.throw_io(e.message()))?;
            Ok::<_, Thrown>(after as i64 - before as i64)
        });
    reg.class("java/io/Console")
        .method("istty", "()Z", |_: &Env| false)
        .method("encoding", "()Ljava/lang/String;", |_: &Env| Ref::NULL)
        .method("echo", "(Z)Z", |_: &Env, _: bool| false);
}

fn path_of(env: &Env, file: Ref) -> Result<String, Thrown> {
    if file.is_null() {
        return Err(env.throw_null("file == null"));
    }
    env.string(env.field(file, "path")?)
}

fn change_mode(env: &Env, path: &str, change: impl Fn(u32) -> u32) -> bool {
    env.blocking(|| {
        let os = env.vm().os();
        os.stat(path).and_then(|s| os.chmod(path, change(s.mode & 0o7777))).is_ok()
    })
}

/// The path without `.`, `..` and links. The end of the path need not exist.
fn canonical(os: &Os, path: &str) -> String {
    let mut rest = Vec::new();
    let mut head = path.to_string();
    loop {
        if let Ok(real) = os.realpath(&head) {
            let mut out = String::from_utf8_lossy(&real).into_owned();
            for part in rest.iter().rev() {
                match *part {
                    "" | "." => {}
                    ".." => out.truncate(out.rfind('/').unwrap_or(0).max(1)),
                    name => {
                        if !out.ends_with('/') {
                            out.push('/');
                        }
                        out.push_str(name);
                    }
                }
            }
            return out;
        }
        let Some(cut) = head.trim_end_matches('/').rfind('/') else { return path.to_string() };
        rest.push(&path[cut + 1..head.trim_end_matches('/').len()]);
        head.truncate(cut.max(1));
        if cut == 0 && os.realpath("/").is_err() {
            return path.to_string();
        }
    }
}
