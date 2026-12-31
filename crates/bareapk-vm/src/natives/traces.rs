//! The natives of `android.os.Debug` for method traces, see [`trace`](crate::debug::trace).

use std::io::Write;
use std::sync::Mutex;
use std::time::Duration;

use bareapk_os::Fd;
use bareapk_os::abi::{O_CLOEXEC, O_CREAT, O_TRUNC, O_WRONLY};

use crate::debug::trace::Mode;
use crate::hprof::ToDescriptor;
use crate::{Env, Registry, Thrown};

/// `MPSE`, the packet with a trace for the debugger.
const PROFILE: i32 = i32::from_be_bytes(*b"MPSE");

/// Where the trace goes that is made now.
#[derive(Default)]
struct Target(Mutex<Option<To>>);

enum To {
    File { path: String, fd: Fd, is_own: bool },
    Debugger,
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("dalvik/system/VMDebug")
        .method(
            "startMethodTracingFilename",
            "(Ljava/lang/String;IIZI)V",
            |env: &Env, path: String, size: i32, _: i32, samples: bool, every: i32| {
                // An app hears at once if the file cannot be written.
                let fd = create(env, &path)?;
                start(env, To::File { path, fd, is_own: true }, size, samples, every)
            },
        )
        .method(
            "startMethodTracingFd",
            "(Ljava/lang/String;IIIZIZ)V",
            |env: &Env, path: String, fd: i32, size: i32, _: i32, samples: bool, every: i32, _: bool| {
                start(env, To::File { path, fd, is_own: false }, size, samples, every)
            },
        )
        .method(
            "startMethodTracingDdmsImpl",
            "(IIZI)V",
            |env: &Env, size: i32, _: i32, samples: bool, every: i32| {
                start(env, To::Debugger, size, samples, every)
            },
        )
        .method("stopMethodTracing", "()V", stop);
}

/// Opens a new file for writing.
pub(super) fn create(env: &Env, path: &str) -> Result<Fd, Thrown> {
    let made = env.disk(|os| os.open(path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0o644));
    made.map_err(|e| env.throw_io(&format!("{path}: {}", e.message())))
}

fn start(env: &Env, to: To, size: i32, samples: bool, every: i32) -> Result<(), Thrown> {
    let every = Duration::from_micros(every.max(1) as u64);
    let mode = if samples { Mode::Samples(every) } else { Mode::Calls };
    *env.vm().extension::<Target>().0.lock().unwrap_or_else(|e| e.into_inner()) = Some(to);
    env.start_trace(mode, size.max(0) as usize).map_err(|e| env.throw_state(&format!("no trace: {e}")))
}

fn stop(env: &Env) -> Result<(), Thrown> {
    let to = env.vm().extension::<Target>().0.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(trace) = env.end_trace() else { return Ok(()) };
    let Some(To::File { path, fd, is_own }) = to else {
        env.vm().send_to_debugger(env, PROFILE, &trace);
        return Ok(());
    };
    let os = env.vm().os().clone();
    let done = ToDescriptor { os: &os, fd }.write_all(&trace);
    let closed = if is_own { os.close(fd) } else { Ok(()) };
    done.map_err(|e| env.throw_io(&format!("{path}: {e}")))?;
    closed.map_err(|e| env.throw_io(&format!("{path}: {}", e.message())))
}
