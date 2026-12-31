//! `Runtime.exec` and `ProcessBuilder`: programs that the app starts, with pipes to the app.

use std::sync::Arc;

use bareapk_native::program::{Call, Program};
use bareapk_os::abi::{O_CLOEXEC, O_RDONLY};
use bareapk_os::{Errno, Fd, Os};
use bareapk_vm::{Env, Ref, Registry, Thrown, Vm};

use crate::engine::programs;

const CLASS: &str = "java/lang/UNIXProcess";
const SIGTERM: i32 = 15;
const SHELL: &str = "/system/bin/sh";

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

/// The streams of a new program: its own ends, which close when they go away, and those of the app.
struct Pipes<'a> {
    os: &'a Os,
    own: Vec<Fd>,
    /// None for a file that the app gave itself.
    app: Vec<Option<Fd>>,
}

impl Pipes<'_> {
    fn add(&mut self, given: Fd, is_input: bool) -> Result<(), Errno> {
        if given >= 0 {
            self.own.push(self.os.dup(given)?);
            self.app.push(None);
            return Ok(());
        }
        let (read, write) = self.os.pipe2(O_CLOEXEC)?;
        let (own, app) = if is_input { (read, write) } else { (write, read) };
        self.own.push(own);
        self.app.push(Some(app));
        Ok(())
    }

    fn give_up(self) {
        self.close(self.app.iter().flatten());
    }

    /// An error of closing has nobody to hear it.
    fn close<'f>(&self, fds: impl Iterator<Item = &'f Fd>) {
        for fd in fds {
            let _ = self.os.close(*fd);
        }
    }
}

impl Drop for Pipes<'_> {
    fn drop(&mut self) {
        self.close(self.own.iter());
    }
}

/// True for a file with machine code.
fn is_machine_code(os: &Os, path: &str) -> bool {
    let mut head = [0; 4];
    let Ok(fd) = os.open(path, O_RDONLY | O_CLOEXEC, 0) else { return false };
    let read = os.read(fd, &mut head);
    let _ = os.close(fd);
    read == Ok(4) && head == *b"\x7fELF"
}

/// Starts a program. A text without a first line that names its interpreter is one for the shell.
fn run(vm: &Arc<Vm>, mut program: Program) -> Result<i32, Errno> {
    let result = programs::start(vm, program.clone());
    let path = &program.call.path;
    let from = if path.starts_with('/') { String::new() } else { format!("{}/", program.folder) };
    if result != Err(Errno::ENOEXEC) || is_machine_code(vm.os(), &format!("{from}{path}")) {
        return result;
    }
    let script = std::mem::replace(&mut program.call.path, SHELL.to_owned());
    drop(program.call.arguments.splice(..1, [SHELL.to_owned(), script]));
    programs::start(vm, program)
}

/// The path of a program, for one that starts in `folder`.
fn find(vm: &Arc<Vm>, name: String, folder: &str) -> Result<String, Errno> {
    if !vm.os().stat(folder).is_ok_and(|s| s.is_dir()) {
        return Err(Errno::ENOENT);
    }
    // A name with a slash counts from the folder of the program.
    if name.contains('/') {
        return Ok(name);
    }
    crate::engine::shell::of_app(vm).and_then(|shell| shell.find(&name)).ok_or(Errno::ENOENT)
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
    let os = env.vm().os().clone();
    let name = texts(env, program)?.into_iter().next().unwrap_or_default();
    let mut words = vec![name.clone()];
    words.extend(texts(env, arguments)?);
    let environment = if values.is_null() {
        env.vm().variables()
    } else {
        let pair = |v: String| v.split_once('=').map(|(n, v)| (n.to_owned(), v.to_owned()));
        texts(env, values)?.into_iter().filter_map(pair).collect()
    };
    let folder = texts(env, folder)?
        .into_iter()
        .next()
        .unwrap_or_else(|| String::from_utf8_lossy(&os.getcwd()).into_owned());
    // Nobody else waits while the disk is slow.
    let path = env.blocking(|| find(env.vm(), name, &folder)).map_err(fail)?;
    let fds = env.elements::<i32>(fds)?;
    let mut pipes = Pipes { os: &os, own: Vec::new(), app: Vec::new() };
    let streams = if same_error { 2 } else { 3 };
    let made = (0..streams).try_for_each(|i| pipes.add(fds.get(i), i == 0));
    let mut files = pipes.own.clone();
    if same_error {
        files.extend(files.last().copied());
    }
    let call = Call { path, arguments: words, environment };
    let program = Program { call, folder, files, user: None };
    let started = made.and_then(|()| env.blocking(|| run(env.vm(), program)));
    let pid = match started {
        Ok(pid) => pid,
        Err(e) => {
            pipes.give_up();
            return Err(fail(e));
        }
    };
    // Java makes a stream for each number that it finds, and closes it when the program ends. A file that it gave itself is
    // not for that.
    for i in 0..3 {
        fds.set(i, pipes.app.get(i).copied().flatten().unwrap_or(-1));
    }
    Ok(pid)
}

fn wait(env: &Env, _this: Ref, pid: i32) -> i32 {
    env.blocking(|| programs::wait(env.vm().os(), pid))
}

fn stop(env: &Env, pid: i32) {
    // A program that has ended already does not mind.
    let _ = env.vm().os().signal_child(pid, SIGTERM);
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("forkAndExec", "([B[BI[BI[B[IZ)I", start)
        .method("waitForProcessExit", "(I)I", wait)
        .method("destroyProcess", "(I)V", stop);
}
