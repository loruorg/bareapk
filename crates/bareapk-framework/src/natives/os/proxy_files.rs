//! `StorageManager.openProxyFileDescriptor`: files whose contents the app gives itself, such as those of a server. On a phone a
//! file system in user space lies between the two, and `FuseAppLoop` speaks with it. Here a [`Bridge`] is in its place.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use bareapk_os::abi::{EFD_CLOEXEC, O_CLOEXEC, O_RDONLY, O_RDWR, O_WRONLY};
use bareapk_os::{Errno, Remote};
use bareapk_vm::{Env, Global, Ref, Registry, Thrown};
use parking_lot::{Condvar, Mutex};

use super::parcel::new_descriptor;

const CLASS: &str = "com/android/internal/os/FuseAppLoop";
/// The numbers of the commands in `FuseAppLoop`.
const GETATTR: i32 = 3;
const OPEN: i32 = 14;
const READ: i32 = 15;
const WRITE: i32 = 16;
const RELEASE: i32 = 18;
const FSYNC: i32 = 20;
/// The largest part of a read or a write. The app gets a buffer of this size.
const MOST: usize = 128 << 10;
/// The number of a command whose answer nobody waits for.
const NOBODY: i64 = 0;

struct Command {
    number: i64,
    kind: i32,
    file: i32,
    at: u64,
    length: usize,
    data: Vec<u8>,
}

enum Answer {
    /// A size, or an error as a negative number.
    Number(i64),
    Data(Vec<u8>),
}

#[derive(Default)]
struct State {
    commands: VecDeque<Command>,
    answers: HashMap<i64, Answer>,
    last: i64,
    is_over: bool,
}

/// Commands for the callbacks of the app, and their answers.
#[derive(Default)]
struct Bridge {
    state: Mutex<State>,
    changed: Condvar,
}

impl Bridge {
    fn send(&self, state: &mut State, command: Command) {
        state.commands.push_back(command);
        self.changed.notify_all();
    }

    /// Sends a command and waits for its answer.
    fn ask(&self, kind: i32, file: i32, at: u64, length: usize, data: Vec<u8>) -> Result<Answer, Errno> {
        let mut state = self.state.lock();
        state.last += 1;
        let number = state.last;
        self.send(&mut state, Command { number, kind, file, at, length, data });
        loop {
            match state.answers.remove(&number) {
                Some(Answer::Number(error)) if error < 0 => return Err(Errno::from_raw(-error as i32)),
                Some(answer) => return Ok(answer),
                None if state.is_over => return Err(Errno::EIO),
                None => self.changed.wait(&mut state),
            }
        }
    }

    fn number(&self, kind: i32, file: i32, at: u64, data: Vec<u8>) -> Result<u64, Errno> {
        match self.ask(kind, file, at, data.len(), data)? {
            Answer::Number(number) => Ok(number as u64),
            Answer::Data(_) => Err(Errno::EIO),
        }
    }

    fn answer(&self, number: i64, answer: Answer) {
        if number != NOBODY {
            self.state.lock().answers.insert(number, answer);
            self.changed.notify_all();
        }
    }

    /// The next command, or None at the end.
    fn next(&self) -> Option<Command> {
        let mut state = self.state.lock();
        loop {
            if state.is_over {
                return None;
            }
            if let Some(command) = state.commands.pop_front() {
                return Some(command);
            }
            self.changed.wait(&mut state);
        }
    }

    fn end(&self) {
        self.state.lock().is_over = true;
        self.changed.notify_all();
    }
}

/// An open file of a bridge.
struct ProxyFile {
    bridge: Arc<Bridge>,
    file: i32,
    /// As the app said it at the start, and larger after a write behind the end.
    size: Mutex<u64>,
    /// The app has one buffer for each file, so transfers go one after the other.
    turn: Mutex<()>,
}

impl Remote for ProxyFile {
    fn size(&self) -> Result<u64, Errno> {
        Ok(*self.size.lock())
    }

    fn read(&self, buf: &mut [u8], at: u64) -> Result<usize, Errno> {
        let _turn = self.turn.lock();
        // The kernel of a phone asks for nothing behind the end.
        let left = usize::try_from(self.size.lock().saturating_sub(at)).unwrap_or(usize::MAX);
        let length = buf.len().min(left);
        let mut done = 0;
        for part in buf[..length].chunks_mut(MOST) {
            let data = match self.bridge.ask(READ, self.file, at + done as u64, part.len(), Vec::new()) {
                Ok(Answer::Data(data)) => data,
                Ok(Answer::Number(_)) => return Err(Errno::EIO),
                // What has come is not lost. The next call gets the error.
                Err(_) if done > 0 => break,
                Err(error) => return Err(error),
            };
            let length = data.len().min(part.len());
            part[..length].copy_from_slice(&data[..length]);
            done += length;
            if length < part.len() {
                break;
            }
        }
        Ok(done)
    }

    fn write(&self, buf: &[u8], at: u64) -> Result<usize, Errno> {
        let _turn = self.turn.lock();
        let mut done = 0;
        for part in buf.chunks(MOST) {
            let written = match self.bridge.number(WRITE, self.file, at + done as u64, part.to_vec()) {
                Ok(written) => (written as usize).min(part.len()),
                Err(_) if done > 0 => break,
                Err(error) => return Err(error),
            };
            done += written;
            if written < part.len() {
                break;
            }
        }
        let mut size = self.size.lock();
        *size = (*size).max(at + done as u64);
        Ok(done)
    }

    fn sync(&self) -> Result<(), Errno> {
        self.bridge.number(FSYNC, self.file, 0, Vec::new()).map(drop)
    }

    fn close(&self) {
        // The thread that closes can be the one of the callback, so it must not wait.
        let command =
            Command { number: NOBODY, kind: RELEASE, file: self.file, at: 0, length: 0, data: Vec::new() };
        self.bridge.send(&mut self.bridge.state.lock(), command);
    }
}

/// The bridges of the app. The number of a bridge is its place here and one more.
#[derive(Default)]
struct Bridges(Mutex<Vec<Arc<Bridge>>>);

fn bridge(env: &Env, number: i64) -> Option<Arc<Bridge>> {
    let at = usize::try_from(number).ok()?.checked_sub(1)?;
    env.vm().extension::<Bridges>().0.lock().get(at).cloned()
}

fn parcel_descriptor(env: &Env, fd: bareapk_os::Fd) -> Result<Ref, Thrown> {
    let object = new_descriptor(env, fd)?;
    env.new_object("android/os/ParcelFileDescriptor", "(Ljava/io/FileDescriptor;)V", (object,))
}

/// Makes a bridge. The app gets an `AppFuseMount` with its number, also inside of the descriptor.
pub(crate) fn mount(env: &Env) -> Result<Ref, Thrown> {
    let number = {
        let all = env.vm().extension::<Bridges>();
        let mut all = all.0.lock();
        all.push(Arc::default());
        all.len()
    };
    let Ok(fd) = env.vm().os().eventfd(number as u32, EFD_CLOEXEC) else { return Ok(Ref::NULL) };
    let types = "(ILandroid/os/ParcelFileDescriptor;)V";
    env.new_object(
        "com/android/internal/os/AppFuseMount",
        types,
        (number as i32, parcel_descriptor(env, fd)?),
    )
}

/// Opens a file that the app has registered at a bridge. Null when the app refuses it.
pub(crate) fn open(env: &Env, mount: i32, file: i32, mode: i32) -> Result<Ref, Thrown> {
    let Some(bridge) = bridge(env, i64::from(mount)) else { return Ok(Ref::NULL) };
    let size = env.blocking(|| {
        bridge.ask(OPEN, file, 0, 0, Vec::new())?;
        bridge.number(GETATTR, file, 0, Vec::new())
    });
    let Ok(size) = size else { return Ok(Ref::NULL) };
    // `ParcelFileDescriptor.MODE_READ_ONLY`, `MODE_WRITE_ONLY` and both.
    let flags = match mode >> 28 & 3 {
        1 => O_RDONLY,
        2 => O_WRONLY,
        _ => O_RDWR,
    };
    let file = ProxyFile { bridge, file, size: Mutex::new(size), turn: Mutex::new(()) };
    match env.vm().os().open_remote(Box::new(file), flags | O_CLOEXEC) {
        Ok(fd) => parcel_descriptor(env, fd),
        Err(_) => Ok(Ref::NULL),
    }
}

/// `native_new`: the instance is the number of the bridge, which the descriptor has.
fn new(env: &Env, _this: Ref, fd: i32) -> i64 {
    let mut number = [0; 8];
    let os = env.vm().os();
    let read = os.read(fd, &mut number);
    // The descriptor has done its work, and nobody else has it.
    let _ = os.close(fd);
    if read.is_ok() { i64::from_le_bytes(number) } else { 0 }
}

fn delete(env: &Env, _this: Ref, number: i64) {
    if let Some(bridge) = bridge(env, number) {
        bridge.end();
    }
}

/// Hands a command to the app. `buffers` has the buffer of each open file.
fn hand_over(
    env: &Env,
    this: Ref,
    buffers: &mut HashMap<i32, Global>,
    command: &Command,
) -> Result<(), Thrown> {
    let file = i64::from(command.file);
    if command.kind == OPEN {
        let buffer: Ref = env.call(this, "onOpen", "(JJ)[B", (command.number, file))?;
        if !buffer.is_null() {
            buffers.insert(command.file, env.global(buffer));
        }
        return Ok(());
    }
    let buffer = match command.kind {
        READ | WRITE => buffers.get(&command.file).map_or(Ref::NULL, |b| b.get(env)),
        _ => Ref::NULL,
    };
    if command.kind == WRITE && !buffer.is_null() {
        env.elements::<i8>(buffer)?.write(0, bytemuck::cast_slice(&command.data));
    }
    if command.kind == RELEASE {
        buffers.remove(&command.file);
    }
    let arguments = (command.kind, command.number, file, command.at as i64, command.length as i32, buffer);
    env.call(this, "onCommand", "(IJJJI[B)V", arguments)
}

/// Works until the bridge ends.
fn start(env: &Env, this: Ref, number: i64) {
    let Some(bridge) = bridge(env, number) else { return };
    let mut buffers = HashMap::new();
    let next = || {
        let own = bridge.clone();
        env.wait_outside(move || own.end(), || bridge.next())
    };
    while let Some(command) = next() {
        let done = env.round(|| env.ignore(hand_over(env, this, &mut buffers, &command)));
        if done.is_none() {
            bridge.answer(command.number, Answer::Number(-i64::from(Errno::EIO.raw())));
        }
    }
}

fn reply(env: &Env, bridge_number: i64, number: i64, answer: Answer) {
    if let Some(bridge) = bridge(env, bridge_number) {
        bridge.answer(number, answer);
    }
}

fn reply_read(env: &Env, _: Ref, on: i64, number: i64, size: i32, bytes: Ref) -> Result<(), Thrown> {
    let bytes = env.elements::<i8>(bytes)?;
    let length = bytes.len().min(size.max(0) as usize);
    let data = bytes.iter().take(length).map(|b| b as u8).collect();
    reply(env, on, number, Answer::Data(data));
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    let sized = |env: &Env, _: Ref, on: i64, number: i64, _file: i64, size: i64| {
        reply(env, on, number, Answer::Number(size));
    };
    let short = |env: &Env, _: Ref, on: i64, number: i64, result: i32| {
        reply(env, on, number, Answer::Number(i64::from(result)));
    };
    reg.class(CLASS)
        .method("native_new", "(I)J", new)
        .method("native_delete", "(J)V", delete)
        .method("native_start", "(J)V", start)
        .method("native_replySimple", "(JJI)V", short)
        .method("native_replyWrite", "(JJI)V", short)
        .method("native_replyLookup", "(JJJJ)V", sized)
        .method("native_replyGetAttr", "(JJJJ)V", sized)
        .method("native_replyRead", "(JJI[B)V", reply_read)
        .method("native_replyOpen", "(JJJ)V", |env: &Env, _: Ref, on: i64, number: i64, _handle: i64| {
            reply(env, on, number, Answer::Number(0));
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers the commands as an app with a file in memory does it.
    fn serve(bridge: &Bridge, data: &mut Vec<u8>) {
        while let Some(command) = bridge.next() {
            let at = command.at as usize;
            let answer = match command.kind {
                READ => {
                    let rest = data.get(at..).unwrap_or_default();
                    Answer::Data(rest[..rest.len().min(command.length)].to_vec())
                }
                WRITE => {
                    data.truncate(at);
                    data.extend(&command.data);
                    Answer::Number(command.length as i64)
                }
                FSYNC => Answer::Number(-i64::from(Errno::ENOSPC.raw())),
                RELEASE => return bridge.end(),
                _ => Answer::Number(0),
            };
            bridge.answer(command.number, answer);
        }
    }

    #[test]
    fn files_go_over_the_bridge() {
        let bridge = Arc::new(Bridge::default());
        let own = bridge.clone();
        let app = std::thread::spawn(move || {
            let mut data = b"start".to_vec();
            serve(&own, &mut data);
            data.len()
        });
        let file = ProxyFile { bridge, file: 2, size: Mutex::new(5), turn: Mutex::new(()) };
        let mut buf = [0; 9];
        assert_eq!((file.read(&mut buf, 1), &buf[..4]), (Ok(4), &b"tart"[..]));
        let long = vec![7; 2 * MOST + 3];
        assert_eq!((file.write(&long, 5), file.size()), (Ok(long.len()), Ok(5 + long.len() as u64)));
        let mut all = vec![0; long.len() + 100];
        assert_eq!(file.read(&mut all, 5), Ok(long.len()));
        assert!(all[..long.len()] == long);
        assert_eq!(file.sync(), Err(Errno::ENOSPC));
        file.close();
        assert_eq!(app.join().unwrap(), 5 + long.len());
        assert_eq!(file.read(&mut buf, 0), Err(Errno::EIO));
    }
}
