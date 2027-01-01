//! `libcore.io.Linux`: files, memory and facts about the process, by way of the session's Linux.

use bareapk_os::{Errno, Fd, Os, Stat, StatFs, abi::*};

use crate::object::Ref;
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    files(reg);
    descriptors(reg);
    process(reg);
    reg.class("libcore/io/AsynchronousCloseMonitor").method(
        "signalBlockedThreads",
        "(Ljava/io/FileDescriptor;)V",
        |env: &Env, fd: Ref| {
            let fd: i32 = env.field(fd, "descriptor")?;
            env.vm().os().interrupt_fd(fd);
            Ok(())
        },
    );
}

/// The whole contents of a file that guests see.
pub(super) fn read_file(os: &Os, path: &str) -> bareapk_os::Result<Vec<u8>> {
    let fd = os.open(path, O_RDONLY | O_CLOEXEC, 0)?;
    let mut data = vec![0; os.fstat(fd)?.size.max(0) as usize];
    let mut at = 0;
    let read = loop {
        // Files in `/proc` do not tell their size.
        if at == data.len() {
            data.resize(at + 4096, 0);
        }
        match os.read(fd, &mut data[at..]) {
            Ok(0) => break Ok(()),
            Ok(n) => at += n,
            Err(e) => break Err(e),
        }
    };
    os.close(fd)?;
    data.truncate(at);
    read.map(|()| data)
}

/// The calls that end with `Socket closed` when another thread closes the descriptor.
const OF_SOCKETS: [&str; 6] = ["accept", "connect", "sendto", "recvfrom", "sendmsg", "recvmsg"];

impl Env {
    /// Throws `android.system.ErrnoException` for a failed call of Linux.
    pub fn throw_errno(&self, function: &str, error: Errno) -> Thrown {
        let made = || {
            let name = self.new_string(function)?;
            self.new_object("android/system/ErrnoException", "(Ljava/lang/String;I)V", (name, error.raw()))
        };
        match made() {
            Ok(e) => self.throw_object(e),
            Err(t) => t,
        }
    }

    /// The number in a `java.io.FileDescriptor`. For null it is one that no file has, so the call gives `EBADF`.
    pub fn descriptor(&self, fd: Ref) -> Result<Fd, Thrown> {
        if fd.is_null() {
            return Ok(-1);
        }
        self.field(fd, "descriptor")
    }

    /// Makes a `java.io.FileDescriptor` for a number.
    pub fn new_descriptor(&self, fd: Fd) -> Result<Ref, Thrown> {
        let object = self.new_object("java/io/FileDescriptor", "()V", ())?;
        self.set_field(object, "descriptor", fd)?;
        Ok(object)
    }

    /// Runs a system call that cannot take long.
    pub(super) fn quick<T>(
        &self,
        name: &str,
        call: impl FnOnce(&Os) -> bareapk_os::Result<T>,
    ) -> Result<T, Thrown> {
        call(self.vm().os()).map_err(|e| self.throw_errno(name, e))
    }

    /// Runs a system call that touches a disk or waits. If another thread closes the descriptor meanwhile, the call ends
    /// with an exception about that.
    pub(super) fn waiting<T>(
        &self,
        name: &str,
        fd: Ref,
        mut call: impl FnMut(&Os) -> bareapk_os::Result<T>,
    ) -> Result<T, Thrown> {
        loop {
            match self.blocking(|| call(self.vm().os())) {
                Ok(v) => return Ok(v),
                Err(Errno::EINTR) => {
                    if !fd.is_null() && self.descriptor(fd)? == -1 {
                        let is_of_socket = OF_SOCKETS.contains(&name);
                        return Err(if is_of_socket {
                            self.throw("java/net/SocketException", "Socket closed")
                        } else {
                            self.throw("java/io/InterruptedIOException", &format!("{name} interrupted"))
                        });
                    }
                }
                Err(e) => return Err(self.throw_errno(name, e)),
            }
        }
    }

    /// The memory of a `byte[]` or of a direct `ByteBuffer`. Arrays do not move, so it can be used while others run.
    pub(super) fn bytes_place(&self, buffer: Ref, at: i32, count: i32) -> Result<*mut u8, Thrown> {
        if buffer.is_null() {
            return Err(self.throw_null("null buffer"));
        }
        if self.class_of(buffer).is_array() {
            let place = self.array_range::<i8>(buffer, at, count)?;
            self.lend(place.as_ptr().cast(), place.len());
            return Ok(place.as_ptr().cast());
        }
        let address: i64 = self.field(buffer, "address")?;
        Ok((address as usize as *mut u8).wrapping_offset(at as isize))
    }

    fn time_object(&self, t: bareapk_os::Time) -> Result<Ref, Thrown> {
        self.new_object("android/system/StructTimespec", "(JJ)V", (t.sec, t.nsec))
    }

    pub(super) fn stat_object(&self, s: &Stat) -> Result<Ref, Thrown> {
        let class = self.find_class_static("android/system/StructStat")?;
        let time = "Landroid/system/StructTimespec;";
        let init = self.method(class, "<init>", &format!("(JJIJIIJJ{time}{time}{time}JJ)V"))?;
        let object = self.alloc_object(class)?;
        // Each new object can lead to a collection, which does not look into `words`.
        let times = self.ref_vec();
        for t in [s.atime, s.mtime, s.ctime] {
            times.push(self.time_object(t)?);
        }
        let mut words = vec![object.offset()];
        let long = |words: &mut Vec<u32>, v: i64| words.extend([v as u32, (v >> 32) as u32]);
        long(&mut words, s.dev as i64);
        long(&mut words, s.ino as i64);
        words.push(s.mode);
        long(&mut words, s.nlink.into());
        words.extend([s.uid, s.gid]);
        long(&mut words, s.rdev as i64);
        long(&mut words, s.size);
        words.extend(times.iter().map(Ref::offset));
        long(&mut words, s.blksize);
        long(&mut words, s.blocks);
        self.invoke_raw(init, &words)?;
        Ok(object)
    }

    fn statvfs_object(&self, s: &StatFs) -> Result<Ref, Thrown> {
        let class = self.find_class_static("android/system/StructStatVfs")?;
        let init = self.method(class, "<init>", "(JJJJJJJJJJJ)V")?;
        let object = self.alloc_object(class)?;
        let values =
            [s.bsize, s.bsize, s.blocks, s.bfree, s.bavail, s.files, s.ffree, s.ffree, 0, s.flags, s.namemax];
        let mut words = vec![object.offset()];
        words.extend(values.iter().flat_map(|v| [*v as u32, (*v >> 32) as u32]));
        self.invoke_raw(init, &words)?;
        Ok(object)
    }
}

fn files(reg: &mut Registry) {
    let mut c = reg.class("libcore/io/Linux");
    macro_rules! on_path {
        ($($java:literal $sig:literal ($($a:ident: $t:ty),*) $call:expr;)*) => {$(
            c.method($java, $sig, |env: &Env, _: Ref, path: String, $($a: $t),*| {
                env.waiting($java, Ref::NULL, |os| {
                    let run: fn(&Os, &str, $($t),*) -> bareapk_os::Result<()> = $call;
                    run(os, &path, $($a.clone()),*)
                })
            });
        )*};
    }
    on_path! {
        "chmod" "(Ljava/lang/String;I)V" (mode: i32) |os, p, mode| os.chmod(p, mode as u32);
        "chown" "(Ljava/lang/String;II)V" (u: i32, g: i32) |os, p, u, g| os.fchownat(AT_FDCWD, p, u as u32, g as u32, 0);
        "lchown" "(Ljava/lang/String;II)V" (u: i32, g: i32) |os, p, u, g| {
            os.fchownat(AT_FDCWD, p, u as u32, g as u32, AT_SYMLINK_NOFOLLOW)
        };
        "mkdir" "(Ljava/lang/String;I)V" (mode: i32) |os, p, mode| os.mkdir(p, mode as u32);
        "mkfifo" "(Ljava/lang/String;I)V" (mode: i32) |os, p, mode| os.mkfifo(p, mode as u32);
        "remove" "(Ljava/lang/String;)V" () |os, p| os.remove(p);
        "unlink" "(Ljava/lang/String;)V" () |os, p| os.unlink(p);
        "rename" "(Ljava/lang/String;Ljava/lang/String;)V" (to: String) |os, p, to| os.rename(p, to);
        "link" "(Ljava/lang/String;Ljava/lang/String;)V" (to: String) |os, p, to| os.link(p, to);
        "symlink" "(Ljava/lang/String;Ljava/lang/String;)V" (to: String) |os, p, to| os.symlink(p, to);
    }
    c.method("access", "(Ljava/lang/String;I)Z", |env: &Env, _: Ref, path: String, mode: i32| {
        env.waiting("access", Ref::NULL, |os| os.access(&path, mode)).map(|()| true)
    })
    .method(
        "open",
        "(Ljava/lang/String;II)Ljava/io/FileDescriptor;",
        |env: &Env, _: Ref, path: String, flags: i32, mode: i32| {
            let fd = env.waiting("open", Ref::NULL, |os| os.open(&path, flags, mode as u32))?;
            env.new_descriptor(fd)
        },
    )
    .method("stat", "(Ljava/lang/String;)Landroid/system/StructStat;", |env: &Env, _: Ref, path: String| {
        let s = env.waiting("stat", Ref::NULL, |os| os.stat(&path))?;
        env.stat_object(&s)
    })
    .method("lstat", "(Ljava/lang/String;)Landroid/system/StructStat;", |env: &Env, _: Ref, path: String| {
        let s = env.waiting("lstat", Ref::NULL, |os| os.lstat(&path))?;
        env.stat_object(&s)
    })
    .method(
        "statvfs",
        "(Ljava/lang/String;)Landroid/system/StructStatVfs;",
        |env: &Env, _: Ref, path: String| {
            let s = env.waiting("statvfs", Ref::NULL, |os| os.statfs(&path))?;
            env.statvfs_object(&s)
        },
    )
    .method("readlink", "(Ljava/lang/String;)Ljava/lang/String;", |env: &Env, _: Ref, path: String| {
        let to = env.waiting("readlink", Ref::NULL, |os| os.readlink(&path))?;
        Ok::<_, Thrown>(String::from_utf8_lossy(&to).into_owned())
    })
    .method("realpath", "(Ljava/lang/String;)Ljava/lang/String;", |env: &Env, _: Ref, path: String| {
        let to = env.waiting("realpath", Ref::NULL, |os| os.realpath(&path))?;
        Ok::<_, Thrown>(String::from_utf8_lossy(&to).into_owned())
    })
    .method(
        "getxattr",
        "(Ljava/lang/String;Ljava/lang/String;)[B",
        |env: &Env, _: Ref, path: String, name: String| {
            let value = env.waiting("getxattr", Ref::NULL, |os| os.getxattr(&path, &name, true))?;
            env.new_array_from(bytemuck::cast_slice::<u8, i8>(&value))
        },
    )
    .method("listxattr", "(Ljava/lang/String;)[Ljava/lang/String;", |env: &Env, _: Ref, path: String| {
        let names = env.waiting("listxattr", Ref::NULL, |os| os.listxattr(&path, true))?;
        env.new_string_array(&names)
    })
    .method(
        "setxattr",
        "(Ljava/lang/String;Ljava/lang/String;[BI)V",
        |env: &Env, _: Ref, path: String, name: String, value: Ref, flags: i32| {
            let value = env.elements::<i8>(value)?.to_vec();
            let value = bytemuck::cast_slice::<i8, u8>(&value);
            env.waiting("setxattr", Ref::NULL, |os| os.setxattr(&path, &name, value, flags, true))
        },
    )
    .method(
        "removexattr",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        |env: &Env, _: Ref, path: String, name: String| {
            env.waiting("removexattr", Ref::NULL, |os| os.removexattr(&path, &name, true))
        },
    );
}

/// Reads or writes the parts of several buffers with one call for each.
fn vector(
    env: &Env,
    name: &str,
    fd: Ref,
    buffers: Ref,
    starts: Ref,
    counts: Ref,
    write: bool,
) -> Result<i32, Thrown> {
    let number = env.descriptor(fd)?;
    let (starts, counts) = (env.read_array::<i32>(starts)?, env.read_array::<i32>(counts)?);
    let mut total = 0;
    for (i, b) in env.read_array::<Ref>(buffers)?.into_iter().enumerate() {
        let p = env.bytes_place(b, starts[i], counts[i])? as usize;
        let n = counts[i] as usize;
        let done = env.waiting(name, fd, |os| transfer(os, number, p, n, write, None))?;
        total += done as i32;
        if done < n {
            break;
        }
    }
    Ok(total)
}

/// One transfer between a descriptor and memory that a Java object owns.
fn transfer(os: &Os, fd: Fd, p: usize, n: usize, write: bool, at: Option<i64>) -> bareapk_os::Result<usize> {
    if n == 0 {
        // The address can be null then, which no slice may have.
        return os.file(fd).map(|_| 0);
    }
    // SAFETY: the callers checked that the object has `n` bytes there. The object cannot go away, because the native
    // method that called has it as an argument. Java code that touches the bytes meanwhile sees any mix of them.
    unsafe {
        if write {
            let from = std::slice::from_raw_parts(p as *const u8, n);
            at.map_or_else(|| os.write(fd, from), |at| os.pwrite(fd, from, at))
        } else {
            let to = std::slice::from_raw_parts_mut(p as *mut u8, n);
            match at {
                Some(at) => os.pread(fd, to, at),
                None => os.read(fd, to),
            }
        }
    }
}

fn descriptors(reg: &mut Registry) {
    let mut c = reg.class("libcore/io/Linux");
    macro_rules! io {
        ($($name:literal $method:literal $write:literal;)*) => {$(
            c.method($method, "(Ljava/io/FileDescriptor;Ljava/lang/Object;II)I",
                |env: &Env, _: Ref, fd: Ref, b: Ref, at: i32, n: i32| {
                    let (number, p) = (env.descriptor(fd)?, env.bytes_place(b, at, n)? as usize);
                    env.waiting($name, fd, |os| transfer(os, number, p, n as usize, $write, None)).map(|n| n as i32)
                })
            .method(concat!("p", $method), "(Ljava/io/FileDescriptor;Ljava/lang/Object;IIJ)I",
                |env: &Env, _: Ref, fd: Ref, b: Ref, at: i32, n: i32, offset: i64| {
                    let (number, p) = (env.descriptor(fd)?, env.bytes_place(b, at, n)? as usize);
                    env.waiting(concat!("p", $name), fd, |os| {
                        transfer(os, number, p, n as usize, $write, Some(offset))
                    }).map(|n| n as i32)
                });
        )*};
    }
    io! { "read" "readBytes" false; "write" "writeBytes" true; }
    let buffers = "(Ljava/io/FileDescriptor;[Ljava/lang/Object;[I[I)I";
    c.method("readv", buffers, |env: &Env, _: Ref, fd: Ref, b: Ref, s: Ref, n: Ref| {
        vector(env, "readv", fd, b, s, n, false)
    })
    .method("writev", buffers, |env: &Env, _: Ref, fd: Ref, b: Ref, s: Ref, n: Ref| {
        vector(env, "writev", fd, b, s, n, true)
    })
    .method("close", "(Ljava/io/FileDescriptor;)V", |env: &Env, _: Ref, fd: Ref| {
        let number = env.descriptor(fd)?;
        // The object forgets the number first, so nobody can use one that belongs to another file by then.
        env.set_field(fd, "descriptor", -1)?;
        env.blocking(|| env.vm().os().close(number)).map_err(|e| env.throw_errno("close", e))
    })
    .method("dup", "(Ljava/io/FileDescriptor;)Ljava/io/FileDescriptor;", |env: &Env, _: Ref, fd: Ref| {
        let number = env.descriptor(fd)?;
        env.new_descriptor(env.quick("dup", |os| os.dup(number))?)
    })
    .method(
        "dup2",
        "(Ljava/io/FileDescriptor;I)Ljava/io/FileDescriptor;",
        |env: &Env, _: Ref, fd: Ref, to: i32| {
            let number = env.descriptor(fd)?;
            env.new_descriptor(env.quick("dup2", |os| os.dup2(number, to, false))?)
        },
    )
    .method(
        "fcntlInt",
        "(Ljava/io/FileDescriptor;II)I",
        |env: &Env, _: Ref, fd: Ref, command: i32, arg: i32| {
            let number = env.descriptor(fd)?;
            env.waiting("fcntl", fd, |os| os.fcntl(number, command, arg.into()))
        },
    )
    .method("fcntlVoid", "(Ljava/io/FileDescriptor;I)I", |env: &Env, _: Ref, fd: Ref, command: i32| {
        let number = env.descriptor(fd)?;
        env.waiting("fcntl", fd, |os| os.fcntl(number, command, 0))
    })
    .method("fchmod", "(Ljava/io/FileDescriptor;I)V", |env: &Env, _: Ref, fd: Ref, mode: i32| {
        let number = env.descriptor(fd)?;
        env.waiting("fchmod", fd, |os| os.fchmod(number, mode as u32))
    })
    .method("fchown", "(Ljava/io/FileDescriptor;II)V", |env: &Env, _: Ref, fd: Ref, u: i32, g: i32| {
        let number = env.descriptor(fd)?;
        env.waiting("fchown", fd, |os| os.fchown(number, u as u32, g as u32))
    })
    .method("fdatasync", "(Ljava/io/FileDescriptor;)V", |env: &Env, _: Ref, fd: Ref| {
        let number = env.descriptor(fd)?;
        env.waiting("fdatasync", fd, |os| os.fsync(number, true))
    })
    .method("fsync", "(Ljava/io/FileDescriptor;)V", |env: &Env, _: Ref, fd: Ref| {
        let number = env.descriptor(fd)?;
        env.waiting("fsync", fd, |os| os.fsync(number, false))
    })
    .method("fstat", "(Ljava/io/FileDescriptor;)Landroid/system/StructStat;", |env: &Env, _: Ref, fd: Ref| {
        let number = env.descriptor(fd)?;
        let s = env.quick("fstat", |os| os.fstat(number))?;
        env.stat_object(&s)
    })
    .method(
        "fstatvfs",
        "(Ljava/io/FileDescriptor;)Landroid/system/StructStatVfs;",
        |env: &Env, _: Ref, fd: Ref| {
            let number = env.descriptor(fd)?;
            let s = env.waiting("fstatvfs", fd, |os| os.fstatfs(number))?;
            env.statvfs_object(&s)
        },
    )
    .method("ftruncate", "(Ljava/io/FileDescriptor;J)V", |env: &Env, _: Ref, fd: Ref, len: i64| {
        let number = env.descriptor(fd)?;
        env.waiting("ftruncate", fd, |os| os.ftruncate(number, len))
    })
    .method(
        "posix_fallocate",
        "(Ljava/io/FileDescriptor;JJ)V",
        |env: &Env, _: Ref, fd: Ref, at: i64, len: i64| {
            let number = env.descriptor(fd)?;
            env.waiting("posix_fallocate", fd, |os| os.fallocate(number, 0, at, len))
        },
    )
    .method("lseek", "(Ljava/io/FileDescriptor;JI)J", |env: &Env, _: Ref, fd: Ref, at: i64, whence: i32| {
        let number = env.descriptor(fd)?;
        env.quick("lseek", |os| os.lseek(number, at, whence)).map(|p| p as i64)
    })
    .method("isatty", "(Ljava/io/FileDescriptor;)Z", |env: &Env, _: Ref, fd: Ref| {
        let number = env.descriptor(fd)?;
        // The size of `struct termios` of the kernel.
        let mut settings = [0; 36];
        Ok::<_, Thrown>(env.vm().os().ioctl(number, TCGETS, 0, &mut settings).is_ok())
    })
    .method(
        "memfd_create",
        "(Ljava/lang/String;I)Ljava/io/FileDescriptor;",
        |env: &Env, _: Ref, name: String, flags: i32| {
            env.new_descriptor(env.quick("memfd_create", |os| os.memfd_create(&name, flags))?)
        },
    )
    .method("pipe2", "(I)[Ljava/io/FileDescriptor;", |env: &Env, _: Ref, flags: i32| {
        let (a, b) = env.quick("pipe2", |os| os.pipe2(flags))?;
        let list = env.ref_vec();
        list.push(env.new_descriptor(a)?);
        list.push(env.new_descriptor(b)?);
        list.to_array(env.find_class_static("java/io/FileDescriptor")?)
    })
    .method("poll", "([Landroid/system/StructPollfd;I)I", poll)
    .method(
        "sendfile",
        "(Ljava/io/FileDescriptor;Ljava/io/FileDescriptor;Landroid/system/Int64Ref;J)J",
        sendfile,
    )
    .method("ioctlInt", "(Ljava/io/FileDescriptor;I)I", |env: &Env, _: Ref, fd: Ref, request: i32| {
        let number = env.descriptor(fd)?;
        let mut data = [0; 4];
        env.quick("ioctl", |os| os.ioctl(number, request as u32, 0, &mut data))?;
        Ok::<_, Thrown>(i32::from_le_bytes(data))
    })
    // The tags find descriptors that one part of a program closes while another uses them. Nothing here reads them.
    .method(
        "android_fdsan_exchange_owner_tag",
        "(Ljava/io/FileDescriptor;JJ)V",
        |_: &Env, _: Ref, _: Ref, _: i64, _: i64| (),
    )
    .method("android_fdsan_get_owner_tag", "(Ljava/io/FileDescriptor;)J", |_: &Env, _: Ref, _: Ref| 0i64)
    .method(
        "android_fdsan_get_tag_type",
        "(J)Ljava/lang/String;",
        |_: &Env, _: Ref, _: i64| "native object of unknown type",
    )
    .method("android_fdsan_get_tag_value", "(J)J", |_: &Env, _: Ref, tag: i64| tag & 0xff_ffff_ffff_ffff)
    .method(
        "mmap",
        "(JJIILjava/io/FileDescriptor;J)J",
        |env: &Env, _: Ref, at: i64, len: i64, prot: i32, flags: i32, fd: Ref, offset: i64| {
            let number = if fd.is_null() { -1 } else { env.descriptor(fd)? };
            env.waiting("mmap", fd, |os| {
                // SAFETY: a call with `MAP_FIXED` replaces what is there, which Java code asked for, as on a phone.
                unsafe { os.mmap(at as usize, len as usize, prot, flags, number, offset) }
            })
            .map(|p| p as i64)
        },
    )
    .method("munmap", "(JJ)V", |env: &Env, _: Ref, at: i64, len: i64| {
        env.waiting("munmap", Ref::NULL, |os| {
            // SAFETY: Java code gives up the range.
            unsafe { os.munmap(at as usize, len as usize) }
        })
    })
    .method("msync", "(JJI)V", |env: &Env, _: Ref, at: i64, len: i64, flags: i32| {
        env.waiting("msync", Ref::NULL, |os| os.msync(at as usize, len as usize, flags))
    })
    .method("mlock", "(JJ)V", |_: &Env, _: Ref, _: i64, _: i64| ())
    .method("munlock", "(JJ)V", |_: &Env, _: Ref, _: i64, _: i64| ());
}

fn poll(env: &Env, _: Ref, list: Ref, timeout: i32) -> Result<i32, Thrown> {
    let entries = env.read_array::<Ref>(list)?;
    let mut fds = Vec::with_capacity(entries.len());
    for e in entries.iter().filter(|e| !e.is_null()) {
        let fd: Ref = env.field(*e, "fd")?;
        if fd.is_null() {
            break;
        }
        fds.push(bareapk_os::PollFd {
            fd: env.descriptor(fd)?,
            events: env.field(*e, "events")?,
            revents: 0,
        });
    }
    let end = u64::try_from(timeout)
        .ok()
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    let ready = env.waiting("poll", Ref::NULL, |os| {
        os.poll(&mut fds, end.map(|e| e.saturating_duration_since(std::time::Instant::now())))
    })?;
    for (e, fd) in entries.iter().zip(&fds) {
        env.set_field(*e, "revents", fd.revents)?;
    }
    Ok(ready as i32)
}

fn sendfile(env: &Env, _: Ref, to: Ref, from: Ref, offset: Ref, count: i64) -> Result<i64, Thrown> {
    let (out, input) = (env.descriptor(to)?, env.descriptor(from)?);
    let mut at: Option<i64> = offset.non_null().map(|o| env.field(o, "value")).transpose()?;
    let n = env.waiting("sendfile", to, |os| os.sendfile(out, input, at.as_mut(), count as usize))?;
    if let (Some(o), Some(at)) = (offset.non_null(), at) {
        env.set_field(o, "value", at)?;
    }
    Ok(n as i64)
}

/// `sysconf` by the numbers of the platform's C library.
fn sysconf(env: &Env, name: i32) -> i64 {
    let os = env.vm().os();
    match name {
        0x00 => 131_072,
        0x05 => 999,
        0x06 => 100,
        0x09 => 2048,
        0x0a => 65_536,
        0x0b => os.getrlimit(7).map_or(1024, |l| l.0 as i64),
        0x17..=0x18 => 1,
        0x19 => 200_809,
        0x1b => 1024,
        0x26 => 1024,
        0x27 | 0x28 => 4096,
        0x47 | 0x48 => 1024,
        0x49 => 256,
        0x4a => 4,
        0x4b => 128,
        0x4c => 16_384,
        0x4d => 2048,
        0x4f..=0x55 | 0x46 => 200_809,
        0x60 | 0x61 => os.cpu_count() as i64,
        0x62 => (os.sysinfo().total_ram / 4096) as i64,
        0x63 => (os.sysinfo().available_ram / 4096) as i64,
        _ => -1,
    }
}

fn process(reg: &mut Registry) {
    let mut c = reg.class("libcore/io/Linux");
    c.method("getpid", "()I", |env: &Env, _: Ref| env.vm().os().getpid())
        .method("getppid", "()I", |env: &Env, _: Ref| env.vm().os().getppid())
        .method("gettid", "()I", |env: &Env, _: Ref| env.vm().os().gettid())
        .method("getpgid", "(I)I", |env: &Env, _: Ref, pid: i32| {
            env.vm().os().getpgid(pid).map_err(|e| env.throw_errno("getpgid", e))
        })
        .method("getuid", "()I", |env: &Env, _: Ref| env.vm().os().getuid() as i32)
        .method("geteuid", "()I", |env: &Env, _: Ref| env.vm().os().getuid() as i32)
        .method("getgid", "()I", |env: &Env, _: Ref| env.vm().os().identity().gid as i32)
        .method("getegid", "()I", |env: &Env, _: Ref| env.vm().os().identity().gid as i32)
        .method("getenv", "(Ljava/lang/String;)Ljava/lang/String;", |env: &Env, _: Ref, name: String| {
            env.vm()
                .environment
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|v| v.0 == name)
                .map(|v| v.1.clone())
        })
        .method(
            "setenv",
            "(Ljava/lang/String;Ljava/lang/String;Z)V",
            |env: &Env, _: Ref, name: String, value: String, over: bool| {
                if name.is_empty() || name.contains('=') {
                    return Err(env.throw_errno("setenv", Errno::EINVAL));
                }
                let mut all = env.vm().environment.lock().unwrap_or_else(|e| e.into_inner());
                match all.iter_mut().find(|v| v.0 == name) {
                    Some(v) if over => v.1.clone_from(&value),
                    Some(_) => return Ok(()),
                    None => all.push((name.clone(), value.clone())),
                }
                drop(all);
                if let Some(linker) = env.vm().linker.get() {
                    linker.variable_changed(env, &name, Some(&value));
                }
                Ok(())
            },
        )
        .method("unsetenv", "(Ljava/lang/String;)V", |env: &Env, _: Ref, name: String| {
            if name.is_empty() || name.contains('=') {
                return Err(env.throw_errno("unsetenv", Errno::EINVAL));
            }
            env.vm().environment.lock().unwrap_or_else(|e| e.into_inner()).retain(|v| v.0 != name);
            if let Some(linker) = env.vm().linker.get() {
                linker.variable_changed(env, &name, None);
            }
            Ok(())
        })
        .method("environ", "()[Ljava/lang/String;", |env: &Env, _: Ref| {
            let all: Vec<String> = env
                .vm()
                .environment
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            env.new_string_array(&all)
        })
        .method("uname", "()Landroid/system/StructUtsname;", |env: &Env, _: Ref| {
            let u = env.vm().os().uname();
            let s = |t: &str| env.new_string(t);
            let args = (s(&u.sysname)?, s(&u.nodename)?, s(&u.release)?, s(&u.version)?, s(&u.machine)?);
            let string = "Ljava/lang/String;";
            env.new_object("android/system/StructUtsname", &format!("({})V", string.repeat(5)), args)
        })
        .method("getpwuid", "(I)Landroid/system/StructPasswd;", |env: &Env, _: Ref, uid: i32| {
            password(env, uid)
        })
        .method(
            "getpwnam",
            "(Ljava/lang/String;)Landroid/system/StructPasswd;",
            |env: &Env, _: Ref, name: String| match (
                &name[..],
                name.strip_prefix("u0_a").and_then(|n| n.parse::<i32>().ok()),
            ) {
                ("root", _) => password(env, 0),
                ("system", _) => password(env, 1000),
                ("shell", _) => password(env, 2000),
                (_, Some(n)) => password(env, 10_000 + n),
                _ => Err(env.throw_errno("getpwnam", Errno::ENOENT)),
            },
        )
        .method("getrlimit", "(I)Landroid/system/StructRlimit;", |env: &Env, _: Ref, what: i32| {
            let (soft, hard) = env.quick("getrlimit", |os| os.getrlimit(what))?;
            env.new_object("android/system/StructRlimit", "(JJ)V", (soft as i64, hard as i64))
        })
        .method("umaskImpl", "(I)I", |env: &Env, _: Ref, mask: i32| {
            env.vm().os().umask(Some(mask as u32)) as i32
        })
        .method("sysconf", "(I)J", |env: &Env, _: Ref, name: i32| sysconf(env, name))
        .method("strerror", "(I)Ljava/lang/String;", |_: &Env, _: Ref, code: i32| {
            let e = Errno::from_raw(code);
            if e.name() == "EUNKNOWN" { format!("Unknown error {code}") } else { e.message().to_string() }
        })
        .method("strsignal", "(I)Ljava/lang/String;", |_: &Env, _: Ref, signal: i32| {
            const NAMES: [&str; 32] = [
                "Signal 0",
                "Hangup",
                "Interrupt",
                "Quit",
                "Illegal instruction",
                "Trap",
                "Aborted",
                "Bus error",
                "Floating point exception",
                "Killed",
                "User signal 1",
                "Segmentation fault",
                "User signal 2",
                "Broken pipe",
                "Alarm clock",
                "Terminated",
                "Stack fault",
                "Child exited",
                "Continue",
                "Stopped (signal)",
                "Stopped",
                "Stopped (tty input)",
                "Stopped (tty output)",
                "Urgent I/O condition",
                "CPU time limit exceeded",
                "File size limit exceeded",
                "Virtual timer expired",
                "Profiling timer expired",
                "Window size changed",
                "I/O possible",
                "Power failure",
                "Bad system call",
            ];
            NAMES.get(signal as usize).map_or(format!("Unknown signal {signal}"), |n| n.to_string())
        })
        .method("prctl", "(IJJJJ)I", |env: &Env, _: Ref, option: i32, _: i64, _: i64, _: i64, _: i64| {
            const GET_DUMPABLE: i32 = 3;
            const SET_DUMPABLE: i32 = 4;
            match option {
                GET_DUMPABLE | SET_DUMPABLE => Ok(0),
                _ => Err(env.throw_errno("prctl", Errno::EINVAL)),
            }
        })
        .method("kill", "(II)V", |env: &Env, _: Ref, pid: i32, signal: i32| {
            let os = env.vm().os();
            if pid > 0 && pid != os.getpid() {
                return os.signal_child(pid, signal).map_err(|e| env.throw_errno("kill", e));
            }
            if pid <= 0 {
                let (others, has_own) = os.group_members(-pid);
                // One that has ended meanwhile does not hold up the others.
                others.iter().for_each(|pid| _ = os.signal_child(*pid, signal));
                if !has_own {
                    return if others.is_empty() {
                        Err(env.throw_errno("kill", Errno::ESRCH))
                    } else {
                        Ok(())
                    };
                }
            }
            if signal != 0 {
                env.vm().exit(128 + signal);
                env.stay();
            }
            Ok(())
        });
    // An app has no right to become somebody else.
    for (name, sig) in [("setuid", 1), ("seteuid", 1), ("setgid", 1), ("setegid", 1)] {
        debug_assert_eq!(sig, 1);
        c.method(name, "(I)V", move |env: &Env, _: Ref, id: i32| {
            if id == env.vm().os().getuid() as i32 {
                Ok(())
            } else {
                Err(env.throw_errno(name, Errno::EPERM))
            }
        });
    }
}

fn password(env: &Env, uid: i32) -> Result<Ref, Thrown> {
    let (name, home) = match uid {
        0 => ("root".to_string(), "/"),
        1000 => ("system".to_string(), "/"),
        2000 => ("shell".to_string(), "/"),
        10_000..=19_999 => (format!("u0_a{}", uid - 10_000), "/data"),
        _ => return Err(env.throw_errno("getpwuid", Errno::ENOENT)),
    };
    let string = "Ljava/lang/String;";
    let args = (env.new_string(&name)?, uid, uid, env.new_string(home)?, env.new_string("/bin/sh")?);
    env.new_object("android/system/StructPasswd", &format!("({string}II{string}{string})V"), args)
}
