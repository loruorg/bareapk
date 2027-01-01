//! The session side of the control channel: what the child process runs.

use std::{
    io::{Read, Write},
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use bareapk_control::{
    Channel, Engine, EngineHost, Event, ExitReason, Failure, FailureKind, FrameBuffer, FrameView,
    FromController, FromSession, Payload, Receiver, Reply, Request, Sender, SessionOptions,
};

use crate::{
    lock::{self, Lock},
    window,
};

/// Starts an engine. `bareapk_framework::start` is the real one.
pub type StartEngine = fn(SessionOptions, Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>, Failure>;

struct ToController<W: Write> {
    sender: Mutex<Sender<W>>,
    frames: Option<FrameBuffer>,
    /// Whether the controller knows that the app runs. Before, it waits for that or for a refusal.
    ready: AtomicBool,
    /// Whether the last event was sent. Nothing comes after it.
    ended: AtomicBool,
    end: mpsc::Sender<Result<(), Failure>>,
}

impl<W: Write> ToController<W> {
    /// A controller that is gone also closes our input, which ends the session. So a failed write needs no action.
    fn send(&self, message: &FromSession, payload: &[u8]) {
        let _ = self.sender.lock().unwrap_or_else(PoisonError::into_inner).send(message, payload);
    }

    fn answer(&self, id: u64, answer: Result<(Reply, Payload), Failure>) {
        let (body, payload) = match answer {
            Ok((reply, payload)) => (Ok(reply), payload),
            Err(failure) => (Err(failure), Vec::new()),
        };
        self.send(&FromSession::Answer { id, body }, &payload);
    }
}

impl<W: Write + Send> EngineHost for ToController<W> {
    fn event(&self, event: Event) {
        let last = matches!(event, Event::Ended(_));
        if self.ended.fetch_or(last, Ordering::AcqRel) {
            return;
        }
        self.send(&FromSession::Happened { event }, &[]);
        if last {
            let _ = self.end.send(Ok(()));
        }
    }

    fn present(&self, frame: FrameView<'_>) {
        if let Some(frames) = &self.frames {
            // A picture that is larger than the file stays invisible to the controller. Screenshots still work.
            let _ = frames.show(frame);
        }
    }

    fn pass(&self) -> bool {
        self.frames.as_ref().is_none_or(FrameBuffer::pass)
    }

    fn rest(&self) -> bool {
        self.frames.as_ref().is_none_or(FrameBuffer::rest)
    }
}

/// Runs a session over two byte streams until the app ends, or the controller stops it or goes away.
///
/// A session with a window has to run on the main thread of its process. Every request has its own thread, so a request
/// that waits does not hold back the others. Input is the exception: it keeps its order.
///
/// The process has to end after this, and with it the threads of the app.
pub fn serve<R, W>(input: R, output: W, start: StartEngine) -> Result<(), Failure>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let Channel { mut receiver, sender } = Channel::new(input, output);
    let Some((FromController::Start { options, frames }, _)) = receiver.receive().map_err(lost)? else {
        return Err(Failure::new(FailureKind::InvalidRequest, "the first message must say what to start"));
    };
    let frames = frames.map(|path| FrameBuffer::open(&path));
    let (frames, bad_frames) = match frames {
        Some(Err(error)) => (None, Some(error)),
        Some(Ok(frames)) => (Some(frames), None),
        None => (None, None),
    };
    let (end, ended) = mpsc::channel();
    let controller = Arc::new(ToController {
        sender: Mutex::new(sender),
        frames,
        ready: AtomicBool::new(false),
        ended: AtomicBool::new(false),
        end,
    });
    let session = Session { receiver, controller: Arc::clone(&controller), ended };
    let ready = match bad_frames {
        Some(error) => {
            Err(Failure::new(FailureKind::InvalidRequest, format!("cannot open the screen file: {error}")))
        }
        // Before anything else looks into the profile.
        None => Lock::take(&options.profile).map(Lock::keep),
    };
    let result = ready.and_then(|()| {
        if options.window {
            let run =
                Box::new(move |options, host, opened: Opened| session.run(options, host, start, opened));
            window::run(*options, controller.clone(), run)
        } else {
            session.run(*options, controller.clone(), start, Box::new(|_| Ok(())))
        }
    });
    if let Err(failure) = &result
        && !controller.ready.load(Ordering::Acquire)
    {
        controller.send(&FromSession::Refused { failure: failure.clone() }, &[]);
    }
    result
}

fn lost(error: std::io::Error) -> Failure {
    Failure::new(FailureKind::Ended, format!("the controller sent something unknown: {error}"))
}

/// Gets the engine before the controller hears that the app runs.
type Opened = Box<dyn FnOnce(&Arc<dyn Engine>) -> Result<(), Failure> + Send>;

/// The app and its controller, from the start of the engine to its end.
struct Session<R: Read, W: Write> {
    receiver: Receiver<R>,
    controller: Arc<ToController<W>>,
    ended: mpsc::Receiver<Result<(), Failure>>,
}

impl<R: Read + Send + 'static, W: Write + Send + 'static> Session<R, W> {
    fn run(
        self,
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        start: StartEngine,
        opened: Opened,
    ) -> Result<(), Failure> {
        let Self { mut receiver, controller, ended } = self;
        let engine = start(options, Arc::clone(&host))?;
        if let Err(failure) = opened(&engine) {
            let _ = engine.handle(Request::Stop);
            return Err(failure);
        }
        controller.ready.store(true, Ordering::Release);
        controller.send(&FromSession::Ready, &[]);
        let (orders, answers) = (Arc::clone(&engine), Arc::clone(&controller));
        let end = controller.end.clone();
        // The input can stay open after the app has ended, so another thread waits for it.
        thread::spawn(move || {
            let _ = end.send(obey(&mut receiver, &orders, &host, &answers).map_err(lost));
        });
        // This thread has started the app and only waits from now on.
        bareapk_mem::empty_thread_cache();
        bareapk_mem::trim_stack();
        let result = ended.recv().unwrap_or(Ok(()));
        lock::ending();
        if !controller.ended.load(Ordering::Acquire) {
            let _ = engine.handle(Request::Stop);
            controller.event(Event::Ended(ExitReason::Stopped));
        }
        leave(engine);
        result
    }
}

/// The last use of an engine, in a process that ends.
fn leave(engine: Arc<dyn Engine>) {
    engine.leave();
    // The last owner would end the threads of the app one by one, and bring memory back that is packed. On a computer without
    // free memory that takes seconds.
    std::mem::forget(engine);
}

/// Does what the controller asks, until it says stop or closes the stream.
fn obey<R: Read, W: Write + Send + 'static>(
    receiver: &mut Receiver<R>,
    engine: &Arc<dyn Engine>,
    host: &Arc<dyn EngineHost>,
    controller: &Arc<ToController<W>>,
) -> std::io::Result<()> {
    while let Some((message, _)) = receiver.receive()? {
        let FromController::Ask { id, body } = message else { continue };
        if body == Request::Stop {
            break;
        }
        let is_input = body.is_input();
        let (engine, host, controller) = (Arc::clone(engine), Arc::clone(host), Arc::clone(controller));
        let work = move || {
            let answer = match body {
                Request::ShowWindow { activation_token } => {
                    host.show_window(activation_token).map(|()| (Reply::Done, Vec::new()))
                }
                body => engine.handle(body),
            };
            controller.answer(id, answer);
        };
        if is_input {
            work();
        } else {
            thread::spawn(work);
        }
    }
    Ok(())
}

/// The engine that runs in this process, for whoever hears its events.
#[derive(Clone, Default)]
pub struct Running(Arc<OnceLock<Weak<dyn Engine>>>);

impl Running {
    /// Runs `work` on another thread, because the one that tells an event may be the one that has to answer.
    pub fn later(&self, work: impl FnOnce(&dyn Engine) + Send + 'static) {
        let own = self.0.clone();
        // The first events can come before the start is over.
        let run = move || {
            if let Some(engine) = own.wait().upgrade() {
                work(&*engine);
            }
        };
        if let Err(error) = thread::Builder::new().name("answer".into()).spawn(run) {
            eprintln!("nobody answers the app: {error}");
        }
    }
}

/// The surroundings of an engine in this process: one function gets the events.
struct Here<F> {
    tell: F,
    running: Running,
    ended: AtomicBool,
    end: mpsc::Sender<ExitReason>,
}

impl<F: Fn(Event, &Running) + Send + Sync> EngineHost for Here<F> {
    fn event(&self, event: Event) {
        let reason = if let Event::Ended(reason) = &event { Some(reason.clone()) } else { None };
        if self.ended.fetch_or(reason.is_some(), Ordering::AcqRel) {
            return;
        }
        (self.tell)(event, &self.running);
        if let Some(reason) = reason {
            let _ = self.end.send(reason);
        }
    }

    // The window has the pictures, and without a window nobody wants them.
    fn present(&self, _: FrameView<'_>) {}

    fn pass(&self) -> bool {
        true
    }
}

/// Runs an app in this process, without a controller, until it ends. The function gets each event, with the engine to ask.
///
/// A session with a window has to run on the main thread. A process can have one session. It has to end after this, and with it
/// the threads of the app.
pub fn run_here(
    options: SessionOptions,
    start: StartEngine,
    events: impl Fn(Event, &Running) + Send + Sync + 'static,
) -> Result<ExitReason, Failure> {
    // A start that fails gives the profile back, because the caller can start the app again in another process.
    let lock = Lock::take(&options.profile)?;
    let (end, ended) = mpsc::channel();
    let (tell, reason) = mpsc::channel();
    let running = Running::default();
    let host = Arc::new(Here { tell: events, running: running.clone(), ended: AtomicBool::new(false), end });
    let run = move |options, host, opened: Opened| {
        let engine = start(options, host)?;
        // Nobody else sets it.
        let _ = running.0.set(Arc::downgrade(&engine));
        if let Err(failure) = opened(&engine) {
            let _ = engine.handle(Request::Stop);
            return Err(failure);
        }
        // The engine keeps the other end for as long as it lives.
        let reason = ended.recv().unwrap_or(ExitReason::Stopped);
        lock::ending();
        let _ = tell.send(reason);
        leave(engine);
        Ok(())
    };
    if options.window {
        window::run(options, host, Box::new(run))?;
    } else {
        run(options, host, Box::new(|_| Ok(())))?;
    }
    lock.keep();
    Ok(reason.try_recv().unwrap_or(ExitReason::Stopped))
}
