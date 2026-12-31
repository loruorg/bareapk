//! `java.nio.file.WatchService` over inotify, and the locks of `java.util.prefs`.

use bareapk_os::abi::*;
use bareapk_os::{Errno, PollFd};

use crate::object::Ref;
use crate::{Env, Registry, Thrown};

fn unix<T>(env: &Env, done: bareapk_os::Result<T>) -> Result<T, Thrown> {
    done.map_err(|e| {
        let made = env.new_object("sun/nio/fs/UnixException", "(I)V", (e.raw(),));
        made.map_or_else(|t| t, |o| env.throw_object(o))
    })
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("sun/nio/fs/LinuxWatchService")
        // `struct inotify_event`: the watch, the mask, the cookie, the length of the name, and the name.
        .method("eventSize", "()I", |_: &Env| 16)
        .method("eventOffsets", "()[I", |env: &Env| env.new_array_from(&[0, 4, 8, 12, 16]))
        .method("inotifyInit", "()I", |env: &Env| unix(env, env.vm().os().inotify_init(0)))
        .method("inotifyAddWatch", "(IJI)I", |env: &Env, fd: i32, path: i64, mask: i32| {
            // SAFETY: the Java code keeps a buffer with a zero at the end while the call runs.
            let path = unsafe { std::ffi::CStr::from_ptr(path as usize as *const std::ffi::c_char) };
            unix(env, env.vm().os().inotify_add_watch(fd, path.to_bytes(), mask as u32))
        })
        .method("inotifyRmWatch", "(II)V", |env: &Env, fd: i32, watch: i32| {
            unix(env, env.vm().os().inotify_rm_watch(fd, watch))
        })
        .method("configureBlocking", "(IZ)V", |env: &Env, fd: i32, on: bool| {
            let os = env.vm().os();
            let flags = unix(env, os.fcntl(fd, F_GETFL, 0))?;
            let new = if on { flags & !O_NONBLOCK } else { flags | O_NONBLOCK };
            unix(env, os.fcntl(fd, F_SETFL, new.into())).map(drop)
        })
        .method("socketpair", "([I)V", |env: &Env, out: Ref| {
            let (a, b) = unix(env, env.vm().os().socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0))?;
            env.elements::<i32>(out)?.write(0, &[a, b]);
            Ok::<_, Thrown>(())
        })
        .method("poll", "(II)I", |env: &Env, a: i32, b: i32| {
            let mut fds = [a, b].map(|fd| PollFd { fd, events: POLLIN as i16, revents: 0 });
            match env.blocking(|| env.vm().os().poll(&mut fds, None)) {
                Err(Errno::EINTR) => Ok(0),
                done => unix(env, done).map(|n| n as i32),
            }
        });
    reg.class("java/util/prefs/FileSystemPreferences")
        .method("chmod", "(Ljava/lang/String;I)I", |env: &Env, path: String, mode: i32| {
            env.disk(|os| os.chmod(&path, mode as u32)).map_or_else(Errno::raw, |()| 0)
        })
        // Gives the descriptor and the error.
        .method(
            "lockFile0",
            "(Ljava/lang/String;IZ)[I",
            |env: &Env, path: String, mode: i32, shared: bool| {
                let os = env.vm().os();
                let (flags, kind) = if shared { (O_RDONLY, F_RDLCK) } else { (O_RDWR | O_CREAT, F_WRLCK) };
                let opened = os.open(&path, flags | O_CLOEXEC, mode as u32);
                let locked = opened.and_then(|fd| match os.ofd_lock(fd, kind, 0, 0, false) {
                    Ok(()) => Ok(fd),
                    Err(e) => os.close(fd).and(Err(e)),
                });
                env.new_array_from(&locked.map_or_else(|e| [0, e.raw()], |fd| [fd, 0]))
            },
        )
        .method("unlockFile0", "(I)I", |env: &Env, fd: i32| {
            // The lock ends with its descriptor.
            env.vm().os().close(fd).map_or_else(Errno::raw, |()| 0)
        });
}
