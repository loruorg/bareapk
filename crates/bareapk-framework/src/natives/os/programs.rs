//! `Runtime.exec` and `ProcessBuilder`: programs that the app starts. They are those of the shell of the device and run on
//! threads of this process, with pipes to the app.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_os::abi::O_CLOEXEC;
use bareapk_os::{Errno, Fd, Os};
use bareapk_shell::{Stopper, Streams};
use bareapk_vm::{Env, Ref, Registry, Thrown};
use parking_lot::{Condvar, Mutex};

const CLASS: &str = "java/lang/UNIXProcess";
/// Exit code of a program that was killed: 128 and `SIGKILL`.
const KILLED: i32 = 137;

struct Program {
    stopper: Stopper,
    code: Mutex<Option<i32>>,
    ended: Condvar,
}

impl Program {
    /// Only the first exit code counts.
    fn end(&self, code: i32) {
        self.code.lock().get_or_insert(code);
        self.ended.notify_all();
    }
}

#[derive(Default)]
struct Programs {
    running: HashMap<i32, Arc<Program>>,
    last: i32,
}

#[derive(Default)]
struct Slot(Mutex<Programs>);

/// Texts with a zero behind each.
fn texts(env: &Env, bytes: Ref) -> Result<Vec<String>, Thrown> {
    if bytes.is_null() {
        return Ok(Vec::new());
    }
    let bytes: Vec<u8> = env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect();
    let bytes = bytes.strip_suffix(b"\0").unwrap_or(&bytes);
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    Ok(bytes.split(|b| *b == 0).map(|t| String::from_utf8_lossy(t).into_owned()).collect())
}

/// The end of the program and that of the app for one stream. A stream that the app gave itself has only the first.
fn stream(os: &Os, given: Fd, is_input: bool) -> Result<(Fd, Option<Fd>), Errno> {
    if given >= 0 {
        return Ok((os.dup(given)?, None));
    }
    let (read, write) = os.pipe2(O_CLOEXEC)?;
    Ok(if is_input { (read, Some(write)) } else { (write, Some(read)) })
}

#[allow(clippy::too_many_arguments)] // The method has them.
fn start(
    env: &Env,
    _this: Ref,
    program: Ref,
    arguments: Ref,
    _count: i32,
    values: Ref,
    _value_count: i32,
    folder: Ref,
    fds: Ref,
    same_error: bool,
) -> Result<i32, Thrown> {
    let fail = |e: Errno| env.throw_io(&format!("error={}, {}", e.raw(), e.message()));
    let program = texts(env, program)?.into_iter().next().unwrap_or_default();
    let mut words = vec![program.clone()];
    words.extend(texts(env, arguments)?);
    let shell = crate::engine::shell::of_app(env.vm()).ok_or_else(|| fail(Errno::ENOENT))?;
    if !shell.has(&program) {
        return Err(fail(Errno::ENOENT));
    }
    let has_values = !values.is_null();
    let values: Vec<(String, String)> = texts(env, values)?
        .into_iter()
        .filter_map(|v| v.split_once('=').map(|(n, v)| (n.to_owned(), v.to_owned())))
        .filter(|_| has_values)
        .collect();
    let folder = texts(env, folder)?.into_iter().next();
    if let Some(folder) = &folder
        && !env.vm().os().stat(folder).is_ok_and(|s| s.is_dir())
    {
        return Err(fail(Errno::ENOENT));
    }
    let fds = env.elements::<i32>(fds)?;
    let os = env.vm().os().clone();
    let mut own = Vec::new();
    for i in 0..3 {
        if i == 2 && same_error {
            fds.set(i, -1);
            own.push(os.dup(own[1]).map_err(fail)?);
            continue;
        }
        let (inner, outer) = stream(&os, fds.get(i), i == 0).map_err(fail)?;
        // Java makes a stream for each number that it finds, and closes it when the program ends. A file that it gave itself
        // is not for that.
        fds.set(i, outer.unwrap_or(-1));
        own.push(inner);
    }
    let streams = Streams::of_files(&os, own[0], own[1], own[2]);
    let slot = env.vm().extension::<Slot>();
    let running =
        Arc::new(Program { stopper: streams.stopper(), code: Mutex::default(), ended: Condvar::new() });
    let pid = {
        let mut all = slot.0.lock();
        all.last += 1;
        let pid = os.getpid() + all.last;
        all.running.insert(pid, running.clone());
        pid
    };
    let run = move || {
        let code = shell.exec(&words, folder.as_deref(), &values, streams);
        for fd in own {
            // The app reads the end of the stream now. An error of closing has nobody to hear it.
            let _ = os.close(fd);
        }
        running.end(code);
    };
    let thread = std::thread::Builder::new().name(program).stack_size(4 << 20);
    thread.spawn(run).map_err(|_| fail(Errno::EAGAIN))?;
    Ok(pid)
}

fn wait(env: &Env, _this: Ref, pid: i32) -> i32 {
    let slot = env.vm().extension::<Slot>();
    let Some(program) = slot.0.lock().running.get(&pid).cloned() else { return -1 };
    let code = env.blocking(|| {
        let mut code = program.code.lock();
        loop {
            match *code {
                Some(code) => return code,
                None => program.ended.wait(&mut code),
            }
        }
    });
    slot.0.lock().running.remove(&pid);
    code
}

fn stop(env: &Env, pid: i32) {
    if let Some(program) = env.vm().extension::<Slot>().0.lock().running.get(&pid) {
        program.stopper.stop();
        // A program that waits for input ends when the app closes the stream, which it does now.
        program.end(KILLED);
    }
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("forkAndExec", "([B[BI[BI[B[IZ)I", start)
        .method("waitForProcessExit", "(I)I", wait)
        .method("destroyProcess", "(I)V", stop);
}
