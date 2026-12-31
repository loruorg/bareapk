//! `FileObserver`: tells an app when files change.

use bareapk_os::abi::O_CLOEXEC;
use bareapk_vm::{Env, Ref, Registry, Thrown};

const CLASS: &str = "android/os/FileObserver$ObserverThread";

fn init(env: &Env, _this: Ref) -> i32 {
    env.vm().os().inotify_init(O_CLOEXEC).unwrap_or(-1)
}

/// Reads events and hands them out, for as long as the app runs.
fn observe(env: &Env, this: Ref, fd: i32) -> Result<(), Thrown> {
    let mut buffer = vec![0u8; 16 << 10];
    loop {
        let read = env.blocking(|| env.vm().os().read(fd, &mut buffer));
        let Ok(length) = read else { return Ok(()) };
        let mut rest = &buffer[..length];
        while let Some((head, more)) = rest.split_first_chunk::<16>() {
            let word = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
            let (watch, mask, size) = (word(0) as i32, word(4) as i32, word(12) as usize);
            let name = more.get(..size).unwrap_or_default();
            let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
            env.round(|| {
                let name =
                    if name.is_empty() { Ref::NULL } else { env.new_string(&String::from_utf8_lossy(name))? };
                env.call::<()>(this, "onEvent", "(IILjava/lang/String;)V", (watch, mask, name))
            })?;
            rest = more.get(size..).unwrap_or_default();
        }
    }
}

fn start(env: &Env, _this: Ref, fd: i32, paths: Ref, mask: i32, watches: Ref) -> Result<(), Thrown> {
    if fd < 0 {
        return Ok(());
    }
    let numbers = env.elements::<i32>(watches)?;
    for (at, path) in env.elements::<Ref>(paths)?.iter().enumerate().filter(|(at, _)| *at < numbers.len()) {
        let path = if path.is_null() { String::new() } else { env.string(path)? };
        numbers.set(at, env.disk(|os| os.inotify_add_watch(fd, &path, mask as u32)).unwrap_or(-1));
    }
    Ok(())
}

fn stop(env: &Env, _this: Ref, fd: i32, watches: Ref) -> Result<(), Thrown> {
    if fd >= 0 {
        for watch in env.elements::<i32>(watches)?.iter() {
            // A watch of a file that is gone has ended by itself.
            let _ = env.vm().os().inotify_rm_watch(fd, watch);
        }
    }
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("init", "()I", init)
        .method("observe", "(I)V", observe)
        .method("startWatching", "(I[Ljava/lang/String;I[I)V", start)
        .method("stopWatching", "(I[I)V", stop);
}
