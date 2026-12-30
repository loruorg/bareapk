//! `sun.nio.ch` for files, mapped memory, and `libcore.io.Memory`.

use bareapk_os::{Errno, Os, abi::*};

use crate::object::{JavaType, Ref, array_data};
use crate::{Env, Registry, Thrown};

/// What the Java code of channels expects in place of a count.
const END: i64 = -1;
pub(super) const NOT_READY: i64 = -2;
pub(super) const INTERRUPTED: i64 = -3;

pub(super) fn register(reg: &mut Registry) {
    dispatcher(reg);
    channel(reg);
    util(reg);
    memory(reg);
    reg.class("java/nio/MappedByteBuffer")
        .method("force0", "(Ljava/io/FileDescriptor;JJ)V", |env: &Env, _: Ref, _: Ref, at: i64, len: i64| {
            env.blocking(|| env.vm().os().msync(at as usize, len as usize, MS_SYNC))
                .map_err(|e| env.throw_io(e.message()))
        })
        // The host reads pages when they are used, and does not say which ones it has.
        .method("isLoaded0", "(JJI)Z", |_: &Env, _: Ref, _: i64, _: i64, _: i32| false)
        .method("load0", "(JJ)V", |_: &Env, _: Ref, _: i64, _: i64| ());
}

/// Turns a result into the number that channels expect. Errors become `IOException`.
pub(super) fn count(
    env: &Env,
    done: bareapk_os::Result<usize>,
    wanted: usize,
    reading: bool,
) -> Result<i64, Thrown> {
    match done {
        Ok(0) if reading && wanted > 0 => Ok(END),
        Ok(n) => Ok(n as i64),
        Err(Errno::EAGAIN) => Ok(NOT_READY),
        Err(Errno::EINTR) => Ok(INTERRUPTED),
        Err(e) => Err(env.throw_io(e.message())),
    }
}

/// Memory of the host that Java code names by its address.
///
/// # Safety
/// Direct buffers guarantee that the memory exists as long as the call runs.
pub(super) unsafe fn bytes<'a>(at: i64, len: usize) -> &'a mut [u8] {
    if len == 0 {
        return &mut [];
    }
    // SAFETY: passed on to the caller.
    unsafe { std::slice::from_raw_parts_mut(at as usize as *mut u8, len) }
}

/// The parts of an `iovec` array.
pub(super) fn vectors(at: i64, n: i32) -> Vec<(i64, usize)> {
    let row = |i: usize| {
        // SAFETY: the Java code has filled `n` pairs of address and length.
        unsafe { ((at as usize + i * 16) as *const [u64; 2]).read_unaligned() }
    };
    (0..n.max(0) as usize).map(|i| (row(i)[0] as i64, row(i)[1] as usize)).collect()
}

fn dispatcher(reg: &mut Registry) {
    let mut c = reg.class("sun/nio/ch/FileDispatcherImpl");
    c.method("read0", "(Ljava/io/FileDescriptor;JI)I", |env: &Env, fd: Ref, at: i64, n: i32| {
        let fd = env.descriptor(fd)?;
        // SAFETY: see `bytes`.
        let done = env.blocking(|| env.vm().os().read(fd, unsafe { bytes(at, n as usize) }));
        count(env, done, n as usize, true).map(|n| n as i32)
    })
    .method("write0", "(Ljava/io/FileDescriptor;JI)I", |env: &Env, fd: Ref, at: i64, n: i32| {
        let fd = env.descriptor(fd)?;
        // SAFETY: see `bytes`.
        let done = env.blocking(|| env.vm().os().write(fd, unsafe { bytes(at, n as usize) }));
        count(env, done, n as usize, false).map(|n| n as i32)
    })
    .method("pread0", "(Ljava/io/FileDescriptor;JIJ)I", |env: &Env, fd: Ref, at: i64, n: i32, offset: i64| {
        let fd = env.descriptor(fd)?;
        // SAFETY: see `bytes`.
        let done = env.blocking(|| env.vm().os().pread(fd, unsafe { bytes(at, n as usize) }, offset));
        count(env, done, n as usize, true).map(|n| n as i32)
    })
    .method(
        "pwrite0",
        "(Ljava/io/FileDescriptor;JIJ)I",
        |env: &Env, fd: Ref, at: i64, n: i32, offset: i64| {
            let fd = env.descriptor(fd)?;
            // SAFETY: see `bytes`.
            let done = env.blocking(|| env.vm().os().pwrite(fd, unsafe { bytes(at, n as usize) }, offset));
            count(env, done, n as usize, false).map(|n| n as i32)
        },
    );
    for (name, reading) in [("readv0", true), ("writev0", false)] {
        c.method(name, "(Ljava/io/FileDescriptor;JI)J", move |env: &Env, fd: Ref, at: i64, n: i32| {
            let fd = env.descriptor(fd)?;
            let parts = vectors(at, n);
            let wanted = parts.iter().map(|p| p.1).sum();
            let done = env.blocking(|| {
                let os = env.vm().os();
                let mut total = 0;
                for (at, len) in parts {
                    // SAFETY: see `bytes`.
                    let part = unsafe { bytes(at, len) };
                    match if reading { os.read(fd, part) } else { os.write(fd, part) } {
                        Ok(n) => total += n,
                        // What is done already counts more than an error in a later part.
                        Err(_) if total > 0 => break,
                        Err(e) => return Err(e),
                    }
                    if total < len {
                        break;
                    }
                }
                Ok(total)
            });
            count(env, done, wanted, reading)
        });
    }
    c.method("force0", "(Ljava/io/FileDescriptor;Z)I", |env: &Env, fd: Ref, metadata: bool| {
        let fd = env.descriptor(fd)?;
        env.blocking(|| env.vm().os().fsync(fd, !metadata)).map(|()| 0).map_err(|e| env.throw_io(e.message()))
    })
    .method("size0", "(Ljava/io/FileDescriptor;)J", |env: &Env, fd: Ref| {
        let fd = env.descriptor(fd)?;
        env.vm().os().fstat(fd).map(|s| s.size).map_err(|e| env.throw_io(e.message()))
    })
    .method("truncate0", "(Ljava/io/FileDescriptor;J)I", |env: &Env, fd: Ref, len: i64| {
        let fd = env.descriptor(fd)?;
        env.blocking(|| env.vm().os().ftruncate(fd, len)).map(|()| 0).map_err(|e| env.throw_io(e.message()))
    })
    .method(
        "lock0",
        "(Ljava/io/FileDescriptor;ZJJZ)I",
        |env: &Env, fd: Ref, wait: bool, at: i64, len: i64, shared: bool| {
            const NOT_LOCKED: i32 = -1;
            const LOCKED: i32 = 0;
            const STOPPED: i32 = 2;
            let fd = env.descriptor(fd)?;
            let kind = if shared { F_RDLCK } else { F_WRLCK };
            match env.blocking(|| env.vm().os().ofd_lock(fd, kind, at, whole(len), wait)) {
                Ok(()) => Ok(LOCKED),
                Err(Errno::EAGAIN | Errno::EACCES) if !wait => Ok(NOT_LOCKED),
                Err(Errno::EINTR) => Ok(STOPPED),
                Err(e) => Err(env.throw_io(e.message())),
            }
        },
    )
    .method("release0", "(Ljava/io/FileDescriptor;JJ)V", |env: &Env, fd: Ref, at: i64, len: i64| {
        let fd = env.descriptor(fd)?;
        env.vm().os().ofd_lock(fd, F_UNLCK, at, whole(len), false).map_err(|e| env.throw_io(e.message()))
    })
    .method("close0", "(Ljava/io/FileDescriptor;)V", |env: &Env, object: Ref| {
        let fd = env.descriptor(object)?;
        if fd >= 0 {
            env.set_field(object, "descriptor", -1)?;
            env.blocking(|| env.vm().os().close(fd)).map_err(|e| env.throw_io(e.message()))?;
        }
        Ok(())
    })
    .method("closeIntFD", "(I)V", |env: &Env, fd: i32| {
        env.blocking(|| env.vm().os().close(fd)).map_err(|e| env.throw_io(e.message()))
    })
    .method("preClose0", "(Ljava/io/FileDescriptor;)V", |env: &Env, fd: Ref| {
        // Ends calls that wait on the descriptor, before its number can belong to another file.
        env.vm().os().interrupt_fd(env.descriptor(fd)?);
        Ok::<_, Thrown>(())
    });
}

/// Java writes "to the end" as the largest number, and Linux as zero.
fn whole(len: i64) -> i64 {
    if len == i64::MAX { 0 } else { len }
}

fn channel(reg: &mut Registry) {
    reg.class("sun/nio/ch/FileChannelImpl")
        // The size of a page.
        .method("initIDs", "()J", |_: &Env| 4096i64)
        .method("position0", "(Ljava/io/FileDescriptor;J)J", |env: &Env, _: Ref, fd: Ref, at: i64| {
            let fd = env.descriptor(fd)?;
            let os = env.vm().os();
            let done = if at < 0 { os.lseek(fd, 0, SEEK_CUR) } else { os.lseek(fd, at, SEEK_SET) };
            done.map(|p| p as i64).map_err(|e| env.throw_io(e.message()))
        })
        .method("map0", "(IJJ)J", |env: &Env, this: Ref, mode: i32, at: i64, len: i64| {
            let fd = env.descriptor(env.field(this, "fd")?)?;
            let (prot, flags) = match mode {
                0 => (PROT_READ, MAP_SHARED),
                1 => (PROT_READ | PROT_WRITE, MAP_SHARED),
                _ => (PROT_READ | PROT_WRITE, MAP_PRIVATE),
            };
            // SAFETY: the system chooses the address, so nothing is replaced.
            let done = env.blocking(|| unsafe { env.vm().os().mmap(0, len as usize, prot, flags, fd, at) });
            done.map(|p| p as i64).map_err(|e| match e {
                Errno::ENOMEM => env.throw("java/lang/OutOfMemoryError", "Map failed"),
                e => env.throw_io(e.message()),
            })
        })
        .method("unmap0", "(JJ)I", |env: &Env, at: i64, len: i64| {
            // SAFETY: the buffer that used the memory is gone.
            unsafe { env.vm().os().munmap(at as usize, len as usize) }
                .map(|()| 0)
                .map_err(|e| env.throw_io(e.message()))
        })
        .method(
            "transferTo0",
            "(Ljava/io/FileDescriptor;JJLjava/io/FileDescriptor;)J",
            |env: &Env, _: Ref, from: Ref, at: i64, n: i64, to: Ref| {
                let (from, to) = (env.descriptor(from)?, env.descriptor(to)?);
                let mut offset = at;
                let done = env.blocking(|| env.vm().os().sendfile(to, from, Some(&mut offset), n as usize));
                match done {
                    // The Java code has another way for descriptors that cannot do this.
                    Err(Errno::EINVAL | Errno::ENOSYS) => Ok(-4),
                    done => count(env, done, n as usize, false),
                }
            },
        );
    reg.class("sun/nio/ch/FileKey").method(
        "init",
        "(Ljava/io/FileDescriptor;)V",
        |env: &Env, this: Ref, fd: Ref| {
            let s = env.vm().os().fstat(env.descriptor(fd)?).map_err(|e| env.throw_io(e.message()))?;
            env.set_field(this, "st_dev", s.dev as i64)?;
            env.set_field(this, "st_ino", s.ino as i64)
        },
    );
}

fn util(reg: &mut Registry) {
    let blocking = |os: &Os, fd: i32, on: bool| -> bareapk_os::Result<()> {
        let flags = os.fcntl(fd, F_GETFL, 0)?;
        let new = if on { flags & !O_NONBLOCK } else { flags | O_NONBLOCK };
        os.fcntl(fd, F_SETFL, new.into()).map(drop)
    };
    reg.class("sun/nio/ch/IOUtil")
        .method("configureBlocking", "(Ljava/io/FileDescriptor;Z)V", move |env: &Env, fd: Ref, on: bool| {
            blocking(env.vm().os(), env.descriptor(fd)?, on).map_err(|e| env.throw_io(e.message()))
        })
        .method("fdVal", "(Ljava/io/FileDescriptor;)I", |env: &Env, fd: Ref| env.descriptor(fd))
        .method("setfdVal", "(Ljava/io/FileDescriptor;I)V", |env: &Env, fd: Ref, v: i32| {
            env.set_field(fd, "descriptor", v)
        })
        .method("fdLimit", "()I", |env: &Env| {
            env.vm().os().getrlimit(7).map_or(1024, |l| l.0.min(i32::MAX as u64) as i32)
        })
        .method("iovMax", "()I", |_: &Env| 1024)
        .method("randomBytes", "([B)Z", |env: &Env, to: Ref| {
            let mut data = vec![0; env.array_len(to)];
            env.vm().os().getrandom(&mut data);
            env.elements::<i8>(to)?.write(0, bytemuck::cast_slice(&data));
            Ok::<_, Thrown>(true)
        })
        .method("makePipe", "(Z)J", |env: &Env, blocking: bool| {
            let flags = if blocking { O_CLOEXEC } else { O_NONBLOCK | O_CLOEXEC };
            let (a, b) = env.vm().os().pipe2(flags).map_err(|e| env.throw_io(e.message()))?;
            Ok::<_, Thrown>(i64::from(a) << 32 | i64::from(b))
        })
        .method("drain", "(I)Z", |env: &Env, fd: i32| {
            let mut buffer = [0; 128];
            let mut any = false;
            while env.vm().os().read(fd, &mut buffer).is_ok_and(|n| n > 0) {
                any = true;
            }
            any
        });
    reg.class("sun/nio/ch/NativeThread")
        .method("current", "()J", |env: &Env| i64::from(env.vm().os().gettid()))
        .method("signal", "(J)V", |env: &Env, tid: i64| {
            if let Some(t) = env.vm().os().thread(tid as i32) {
                t.interrupt();
            }
        });
}

/// Copies elements and turns the order of their bytes around if `swap` is set.
///
/// # Safety
/// Both places have `n` elements of `size` bytes.
unsafe fn copy_elements(from: *const u8, to: *mut u8, n: usize, size: usize, swap: bool) {
    // SAFETY: passed on to the caller.
    unsafe {
        if !swap || size == 1 {
            std::ptr::copy(from, to, n * size);
            return;
        }
        for i in 0..n {
            let (a, b) = (from.add(i * size), to.add(i * size));
            match size {
                2 => b.cast::<u16>().write_unaligned(a.cast::<u16>().read_unaligned().swap_bytes()),
                4 => b.cast::<u32>().write_unaligned(a.cast::<u32>().read_unaligned().swap_bytes()),
                _ => b.cast::<u64>().write_unaligned(a.cast::<u64>().read_unaligned().swap_bytes()),
            }
        }
    }
}

fn peek_array<T: JavaType>(
    env: &Env,
    at: i64,
    to: Ref,
    start: i32,
    n: i32,
    swap: bool,
) -> Result<(), Thrown> {
    let out = env.array_range::<T>(to, start, n)?;
    // SAFETY: the range of the array was checked, and the Java code owns the memory at `at`.
    unsafe { copy_elements(at as usize as *const u8, out.as_ptr().cast(), n as usize, 1 << T::SHIFT, swap) };
    Ok(())
}

fn poke_array<T: JavaType>(
    env: &Env,
    at: i64,
    from: Ref,
    start: i32,
    n: i32,
    swap: bool,
) -> Result<(), Thrown> {
    let data = env.array_range::<T>(from, start, n)?;
    // SAFETY: as above.
    unsafe {
        copy_elements(
            data.as_ptr().cast_const().cast(),
            at as usize as *mut u8,
            n as usize,
            1 << T::SHIFT,
            swap,
        )
    };
    Ok(())
}

/// The memory of an array of any primitive type, or of a direct buffer.
fn any_place(env: &Env, object: Ref) -> Result<*mut u8, Thrown> {
    if object.is_null() {
        return Err(env.throw_null("null memory"));
    }
    let class = env.class_of(object);
    if class.is_array() {
        return Ok(env.at(object.offset() + array_data(crate::object::shift_of(class.letter))));
    }
    Ok(env.field::<i64>(object, "address")? as usize as *mut u8)
}

fn memory(reg: &mut Registry) {
    for class in ["libcore/io/Memory", "com/android/i18n/timezone/internal/Memory"] {
        let mut c = reg.class(class);
        macro_rules! arrays {
            ($($name:literal $letter:literal $t:ty;)*) => {$(
                c.method(concat!("peek", $name, "Array"), concat!("(J[", $letter, "IIZ)V"), peek_array::<$t>)
                    .method(concat!("poke", $name, "Array"), concat!("(J[", $letter, "IIZ)V"), poke_array::<$t>);
            )*};
        }
        arrays! { "Char" "C" u16; "Short" "S" i16; "Int" "I" i32; "Long" "J" i64; "Float" "F" f32; "Double" "D" f64; }
        macro_rules! single {
            ($($peek:literal $poke:literal $letter:literal $t:ty;)*) => {$(
                c.method($peek, concat!("(J)", $letter), |_: &Env, at: i64| {
                    // SAFETY: the Java code owns the memory at `at`.
                    unsafe { (at as usize as *const $t).read_unaligned() }
                })
                .method($poke, concat!("(J", $letter, ")V"), |_: &Env, at: i64, v: $t| {
                    // SAFETY: as above.
                    unsafe { (at as usize as *mut $t).write_unaligned(v) }
                });
            )*};
        }
        single! {
            "peekByte" "pokeByte" "B" i8; "peekShortNative" "pokeShortNative" "S" i16;
            "peekIntNative" "pokeIntNative" "I" i32; "peekLongNative" "pokeLongNative" "J" i64;
        }
        c.method("peekByteArray", "(J[BII)V", |env: &Env, at: i64, to: Ref, start: i32, n: i32| {
            peek_array::<i8>(env, at, to, start, n, false)
        })
        .method("pokeByteArray", "(J[BII)V", |env: &Env, at: i64, from: Ref, start: i32, n: i32| {
            poke_array::<i8>(env, at, from, start, n, false)
        });
    }
    reg.class("libcore/io/Memory")
        .method(
            "memmove",
            "(Ljava/lang/Object;ILjava/lang/Object;IJ)V",
            |env: &Env, to: Ref, at: i32, from: Ref, start: i32, n: i64| {
                let (to, from) = (any_place(env, to)?, any_place(env, from)?);
                // SAFETY: the Java code has checked both ranges.
                unsafe { std::ptr::copy(from.offset(start as isize), to.offset(at as isize), n as usize) };
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "unsafeBulkGet",
            "(Ljava/lang/Object;II[BIIZ)V",
            |env: &Env, to: Ref, at: i32, bytes: i32, from: Ref, start: i32, size: i32, swap: bool| {
                let (to, from) = (any_place(env, to)?, any_place(env, from)?);
                let (n, size) = ((bytes / size.max(1)) as usize, size as usize);
                // SAFETY: as above.
                unsafe { copy_elements(from.offset(start as isize), to.offset(at as isize), n, size, swap) };
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "unsafeBulkPut",
            "([BIILjava/lang/Object;IIZ)V",
            |env: &Env, to: Ref, at: i32, bytes: i32, from: Ref, start: i32, size: i32, swap: bool| {
                let (to, from) = (any_place(env, to)?, any_place(env, from)?);
                let (n, size) = ((bytes / size.max(1)) as usize, size as usize);
                // SAFETY: as above.
                unsafe { copy_elements(from.offset(start as isize), to.offset(at as isize), n, size, swap) };
                Ok::<_, Thrown>(())
            },
        );
}
