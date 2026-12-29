//! The session side of the control channel: what the child process runs.

use std::{
    io::{Read, Write},
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use bareapk_control::{
    Channel, Engine, EngineHost, Event, ExitReason, Failure, FailureKind, FrameBuffer, FrameView,
    FromController, FromSession, Reply, Request, Sender, SessionOptions,
};

/// Starts an engine. `bareapk_framework::start` is the real one.
pub type StartEngine = fn(SessionOptions, Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>, Failure>;

struct ToController<W: Write> {
    sender: Mutex<Sender<W>>,
    frames: Option<FrameBuffer>,
}

impl<W: Write> ToController<W> {
    /// A controller that is gone also closes our input, which ends the session. So a failed write needs no action.
    fn send(&self, message: &FromSession, payload: &[u8]) {
        let _ = self.sender.lock().unwrap_or_else(PoisonError::into_inner).send(message, payload);
    }
}

impl<W: Write + Send> EngineHost for ToController<W> {
    fn event(&self, event: Event) {
        self.send(&FromSession::Happened { event }, &[]);
    }

    fn present(&self, frame: FrameView<'_>) {
        if let Some(frames) = &self.frames {
            // A picture that is larger than the file stays invisible to the controller. Screenshots still work.
            let _ = frames.write(frame);
        }
    }
}

/// Runs a session over two byte streams until the controller stops it or goes away.
///
/// Every request has its own thread, so a request that waits does not hold back the others. Input is the exception: it
/// keeps its order.
pub fn serve<R, W>(input: R, output: W, start: StartEngine) -> Result<(), Failure>
where
    R: Read,
    W: Write + Send + 'static,
{
    let Channel { mut receiver, sender } = Channel::new(input, output);
    let lost = |error: std::io::Error| {
        Failure::new(FailureKind::Ended, format!("the controller sent something unknown: {error}"))
    };
    let Some((FromController::Start { options, frames }, _)) = receiver.receive().map_err(lost)? else {
        return Err(Failure::new(FailureKind::InvalidRequest, "the first message must say what to start"));
    };
    let frames = frames.map(|path| FrameBuffer::open(&path));
    let (frames, bad_frames) = match frames {
        Some(Err(error)) => (None, Some(error)),
        Some(Ok(frames)) => (Some(frames), None),
        None => (None, None),
    };
    let host = Arc::new(ToController { sender: Mutex::new(sender), frames });
    let engine = match bad_frames {
        Some(error) => {
            Err(Failure::new(FailureKind::InvalidRequest, format!("cannot open the screen file: {error}")))
        }
        None => start(*options, host.clone()),
    };
    let engine = match engine {
        Ok(engine) => engine,
        Err(failure) => {
            host.send(&FromSession::Refused { failure: failure.clone() }, &[]);
            return Err(failure);
        }
    };
    host.send(&FromSession::Ready, &[]);
    while let Some((message, _)) = receiver.receive().map_err(lost)? {
        let FromController::Ask { id, body } = message else { continue };
        if body == Request::Stop {
            break;
        }
        let ordered = matches!(
            body,
            Request::Pointer { .. } | Request::Key { .. } | Request::Text { .. } | Request::Scroll { .. }
        );
        let (engine, host) = (Arc::clone(&engine), Arc::clone(&host));
        let work = move || answer(&*engine, &*host, id, body);
        if ordered {
            work();
        } else {
            thread::spawn(work);
        }
    }
    let _ = engine.handle(Request::Stop);
    host.event(Event::Ended(ExitReason::Stopped));
    Ok(())
}

fn answer<W: Write>(engine: &dyn Engine, host: &ToController<W>, id: u64, body: Request) {
    let (body, payload) = match engine.handle(body) {
        Ok((reply, payload)) => (Ok::<Reply, Failure>(reply), payload),
        Err(failure) => (Err(failure), Vec::new()),
    };
    host.send(&FromSession::Answer { id, body }, &payload);
}
