use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use bareapk_control::{
    Channel, Event, ExitReason, Failure, FailureKind, Frame, FrameBuffer, FromController, FromSession,
    Payload, Receiver, Reply, Request, Sender, SessionOptions,
};

use crate::Result;

/// Pixels that the frame file can hold at least, so that a session can get a larger screen later.
const FRAME_PIXELS: u32 = 1600 * 2560;
const STDERR_TAIL: usize = 16 << 10;
/// How long the last event of an app can take after its end.
const LAST_WORD: Duration = Duration::from_secs(1);
/// A session has 2 seconds for the last words of its app and 5 for files that a busy disk has not taken yet.
const STOP_TIME: Duration = Duration::from_secs(10);

type Answer = (Result<Reply>, Payload);

/// The child process of an app and the threads that read from it.
#[derive(Debug)]
pub(super) struct Process {
    child: Arc<Mutex<Child>>,
    id: u32,
    sender: Mutex<Option<Sender<ChildStdin>>>,
    shared: Arc<Shared>,
    next: AtomicU64,
    frames: Option<FrameBuffer>,
    frames_path: PathBuf,
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    ended: Condvar,
}

#[derive(Debug, Default)]
struct State {
    waiting: HashMap<u64, mpsc::Sender<Answer>>,
    listeners: Vec<mpsc::Sender<Event>>,
    /// Events before the first listener, so that nobody misses the start.
    early: Option<Vec<Event>>,
    reason: Option<ExitReason>,
    closed: bool,
    stderr: Vec<u8>,
    /// All of `stderr` is there.
    stderr_closed: bool,
    /// The process has ended, and nothing of it is left in the system.
    gone: bool,
}

/// Tells when nothing of a session is left. It does not keep the app.
#[derive(Debug)]
pub(crate) struct End(Arc<Shared>);

impl End {
    pub fn wait(&self) {
        drop(self.0.ended.wait_while(self.0.state(), |state| !state.gone));
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until all of the error output is there. A program that the session has started can keep it open.
    fn wait_for_errors(&self) {
        drop(self.ended.wait_timeout_while(self.state(), STOP_TIME, |state| !state.stderr_closed));
    }
}

/// Settings of the GNU C library for a program that starts.
const TUNABLES: &str = "GLIBC_TUNABLES";

fn failed(action: &str, error: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::Internal, format!("cannot {action}: {error}"))
}

impl Process {
    pub fn start(program: &Path, options: SessionOptions) -> Result<Self> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let name = format!("bareapk-{}-{}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed));
        let pixels = options.display.width.saturating_mul(options.display.height).max(FRAME_PIXELS);
        let frames = FrameBuffer::share(&name, pixels, 1)
            .map_err(|error| failed("make room for the pictures of the screen", error))?;
        let frames_path = frames.path().to_owned();

        let mut command = Command::new(program);
        command.arg("session").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // The GNU C library keeps the stacks of threads that have ended, up to 40 MB.
        if cfg!(all(target_os = "linux", target_env = "gnu")) && std::env::var_os(TUNABLES).is_none() {
            command.env(TUNABLES, "glibc.pthread.stack_cache_size=0");
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        }
        let since = SystemTime::now();
        let mut child = command.spawn().map_err(|error| {
            let _ = std::fs::remove_file(&frames_path);
            Failure::new(FailureKind::NotFound, format!("cannot start `{}`: {error}", program.display()))
        })?;
        let (Some(input), Some(output), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(failed("talk to the session", "its streams are missing"));
        };
        let browser = Leftover { profile: options.profile.clone(), session: child.id(), since };
        let shared = Arc::new(Shared::default());
        shared.state().early = Some(Vec::new());
        {
            let shared = Arc::clone(&shared);
            thread::spawn(move || collect_errors(errors, &shared));
        }
        let Channel { receiver, sender } = Channel::new(output, input);
        let process = Self {
            id: child.id(),
            child: Arc::new(Mutex::new(child)),
            sender: Mutex::new(Some(sender)),
            shared: Arc::clone(&shared),
            next: AtomicU64::new(1),
            frames: Some(frames),
            frames_path: frames_path.clone(),
        };
        let order = FromController::Start { options: Box::new(options), frames: Some(frames_path) };
        if process.write(&order).is_err() {
            // Nobody reads, so nobody else says that it is over.
            shared.wait_for_errors();
            finish(&shared, &process.child);
            return Err(process.end_failure());
        }

        let (ready, started) = mpsc::channel();
        let child = Arc::clone(&process.child);
        thread::spawn(move || {
            read(receiver, &shared, &ready);
            shared.wait_for_errors();
            browser.end();
            finish(&shared, &child);
            // Whoever holds the app may not come back for a long time. Without this the process stays in the list of the system.
            end(&child);
            shared.state().gone = true;
            shared.ended.notify_all();
        });
        match started.recv() {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => return Err(failure),
            Err(_) => {
                process.wait();
                return Err(process.end_failure());
            }
        }
        // Both sides have mapped the file. Unix forgets its name now, Windows when the app has ended. One in memory has no name to
        // forget.
        let _ = std::fs::remove_file(&process.frames_path);
        Ok(process)
    }

    fn write(&self, message: &FromController) -> Result<()> {
        let mut sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sender) = sender.as_mut() else { return Err(self.end_failure()) };
        sender.send(message, &[]).map_err(|_| self.end_failure())
    }

    pub fn request(&self, body: Request) -> Result<(Reply, Payload)> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, answers) = mpsc::channel();
        {
            let mut state = self.shared.state();
            if state.closed {
                drop(state);
                return Err(self.end_failure());
            }
            state.waiting.insert(id, answer);
        }
        if let Err(failure) = self.write(&FromController::Ask { id, body }) {
            self.shared.state().waiting.remove(&id);
            return Err(failure);
        }
        let (reply, payload) = answers.recv().map_err(|_| self.end_failure())?;
        match reply {
            Ok(reply) => Ok((reply, payload)),
            // The engine only knows that the app is gone. The reason comes as the last event.
            Err(failure) if failure.kind == FailureKind::Ended => {
                self.wait_within(LAST_WORD);
                Err(if self.shared.state().closed { self.end_failure() } else { failure })
            }
            Err(failure) => Err(failure),
        }
    }

    pub fn subscribe(&self) -> mpsc::Receiver<Event> {
        let (sender, receiver) = mpsc::channel();
        let mut state = self.shared.state();
        for event in state.early.take().unwrap_or_default() {
            let _ = sender.send(event);
        }
        if !state.closed {
            state.listeners.push(sender);
        }
        receiver
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn frame(&self) -> Option<Frame> {
        let frames = self.frames.as_ref()?;
        if !frames.look() {
            // The session has written no pictures while nobody looked. Without an answer it is gone, and the file has the
            // last picture that somebody saw.
            let _ = self.request(Request::Redraw);
        }
        frames.read()
    }

    pub fn frame_sequence(&self) -> u64 {
        self.frames.as_ref().map_or(0, FrameBuffer::sequence)
    }

    pub fn exit_reason(&self) -> Option<ExitReason> {
        let state = self.shared.state();
        state.closed.then(|| state.reason.clone()).flatten()
    }

    pub fn wait(&self) -> ExitReason {
        let state = self.shared.state();
        let state = self
            .shared
            .ended
            .wait_while(state, |state| !state.closed)
            .unwrap_or_else(PoisonError::into_inner);
        state.reason.clone().unwrap_or(ExitReason::Stopped)
    }

    fn wait_within(&self, time: Duration) {
        let state = self.shared.state();
        drop(self.shared.ended.wait_timeout_while(state, time, |state| !state.closed));
    }

    pub fn stop(&self) -> Result<()> {
        if !self.shared.state().closed {
            let _ = self.write(&FromController::Ask { id: 0, body: Request::Stop });
            self.sender.lock().unwrap_or_else(PoisonError::into_inner).take();
        }
        self.reap();
        Ok(())
    }

    /// Waits for the end of the process and of what the session has left behind. The thread that reads takes care of that.
    fn reap(&self) {
        end(&self.child);
        self.wait_within(STOP_TIME);
    }

    pub fn end(&self) -> End {
        End(Arc::clone(&self.shared))
    }

    fn end_failure(&self) -> Failure {
        let state = self.shared.state();
        let text = match &state.reason {
            Some(ExitReason::Crashed { trace }) => format!("the app has crashed:\n{trace}"),
            Some(ExitReason::Finished { code }) => format!("the app has ended with code {code}"),
            Some(ExitReason::Stopped) | None => "the app has ended".to_owned(),
        };
        Failure::new(FailureKind::Ended, text)
    }
}

/// The browsers of a session that was killed. A session that ends by itself leaves none.
struct Leftover {
    profile: PathBuf,
    session: u32,
    since: SystemTime,
}

impl Leftover {
    fn end(&self) {
        for folder in bareapk_framework::browser_folders(&self.profile) {
            bareapk_web::browser::end_leftover(&folder, self.session, self.since);
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // The session ends by itself when its input closes.
        self.sender.get_mut().unwrap_or_else(PoisonError::into_inner).take();
        self.reap();
        self.frames.take();
        let _ = std::fs::remove_file(&self.frames_path);
    }
}

fn read(mut receiver: Receiver<ChildStdout>, shared: &Shared, ready: &mpsc::Sender<Result<()>>) {
    while let Ok(Some((message, payload))) = receiver.receive::<FromSession>() {
        match message {
            FromSession::Ready => {
                let _ = ready.send(Ok(()));
            }
            FromSession::Refused { failure } => {
                let _ = ready.send(Err(failure));
            }
            FromSession::Answer { id, body } => {
                if let Some(waiting) = shared.state().waiting.remove(&id) {
                    let _ = waiting.send((body, payload));
                }
            }
            FromSession::Happened { event } => publish(shared, event),
        }
    }
}

fn publish(shared: &Shared, event: Event) {
    let mut state = shared.state();
    if let Event::Ended(reason) = &event {
        state.reason = Some(reason.clone());
    }
    if let Some(early) = &mut state.early {
        early.push(event);
        return;
    }
    state.listeners.retain(|listener| listener.send(event.clone()).is_ok());
}

/// Waits for the end of a process. `None` when it takes longer. Others can ask at the same time.
fn exit_status(child: &Mutex<Child>, time: Duration) -> Option<ExitStatus> {
    let end = Instant::now() + time;
    loop {
        let now = child.lock().unwrap_or_else(PoisonError::into_inner).try_wait();
        match now {
            Ok(Some(status)) => return Some(status),
            _ if Instant::now() >= end => return None,
            _ => thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// Waits for the end of a process that has been told to end, and kills it when it takes too long. The system forgets it then.
fn end(child: &Mutex<Child>) {
    if exit_status(child, STOP_TIME).is_none() {
        let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// What the system tells about a session that ended without a last word.
fn silent_end(status: Option<ExitStatus>) -> String {
    const TEXT: &str = "the session process ended without a message";
    let Some(status) = status else { return TEXT.to_owned() };
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        const KILLED: i32 = 9;
        let why = if signal == KILLED {
            ": another program has killed it, or the computer had no memory left"
        } else {
            ""
        };
        return format!("{TEXT}, signal {signal}{why}");
    }
    match status.code() {
        // Windows gives large numbers for faults, which everybody writes this way.
        Some(code) if cfg!(windows) => format!("{TEXT}, exit code {code:#x}"),
        Some(code) => format!("{TEXT}, exit code {code}"),
        None => TEXT.to_owned(),
    }
}

/// The stream has closed. Without a last word of the session, its error output or the system says why.
fn finish(shared: &Shared, child: &Mutex<Child>) {
    if shared.state().reason.is_none() {
        let trace = String::from_utf8_lossy(&shared.state().stderr).trim().to_owned();
        let trace = if trace.is_empty() { silent_end(exit_status(child, LAST_WORD)) } else { trace };
        publish(shared, Event::Ended(ExitReason::Crashed { trace }));
    }
    let mut state = shared.state();
    state.closed = true;
    state.waiting.clear();
    state.listeners.clear();
    drop(state);
    shared.ended.notify_all();
}

fn collect_errors(mut errors: impl Read, shared: &Shared) {
    let mut part = [0; 4096];
    while let Ok(count @ 1..) = errors.read(&mut part) {
        let tail = &mut shared.state().stderr;
        tail.extend_from_slice(&part[..count]);
        let extra = tail.len().saturating_sub(STDERR_TAIL);
        tail.drain(..extra);
    }
    shared.state().stderr_closed = true;
    shared.ended.notify_all();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// How a session looks from outside whose program is this script.
    fn end_of(script: &str) -> String {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("session");
        // Another program writes it. A file that is open here would also be open for a moment in a child that another test starts,
        // and the system starts no program that somebody can still write.
        let write = r#"printf '#!/bin/sh\n%s\n' "$1" >"$0" && chmod 755 "$0""#;
        assert!(
            Command::new("sh").arg("-c").arg(write).arg(&program).arg(script).status().unwrap().success()
        );
        let options = SessionOptions::new("/no/image", "/no/app.apk", folder.path().join("profile"));
        Process::start(&program, options).unwrap_err().message
    }

    #[test]
    fn a_silent_end_tells_its_signal_or_code() {
        assert!(end_of("kill -9 $$").contains("signal 9: another program has killed it"));
        assert!(end_of("kill -6 $$").ends_with("ended without a message, signal 6"));
        assert!(end_of("exit 7").ends_with("ended without a message, exit code 7"));
        // The error text can come later than the end of the other streams.
        assert!(end_of("exec <&- >&-; sleep 0.2; echo the reason >&2; exit 7").ends_with("the reason"));
    }
}
