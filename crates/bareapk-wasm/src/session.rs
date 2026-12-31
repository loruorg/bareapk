//! An app on a page. The page says what to start and what to do, and hears what happens. The messages are those of a session
//! process of the native program.

use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, mpsc};

use bareapk_control::{
    Beat, Engine, EngineHost, Event, ExitReason, Failure, FailureKind, FrameView, FromController,
    FromSession, Payload, Reply, Request,
};

use crate::{host, screen::SCREEN};

/// The way to the page.
struct Page {
    has_ended: AtomicBool,
    end: mpsc::Sender<()>,
}

fn send(message: &FromSession, payload: &[u8]) {
    match serde_json::to_vec(message) {
        Ok(text) => host::tell(&text, payload),
        Err(error) => eprintln!("a message for the page is lost: {error}"),
    }
}

impl EngineHost for Page {
    fn event(&self, event: Event) {
        let is_last = matches!(event, Event::Ended(_));
        if self.has_ended.fetch_or(is_last, AcqRel) {
            return;
        }
        send(&FromSession::Happened { event }, &[]);
        if is_last {
            let _ = self.end.send(());
        }
    }

    fn present(&self, frame: FrameView<'_>) {
        SCREEN.present(frame);
    }

    fn beat(&self) -> Option<Beat> {
        SCREEN.beat()
    }

    fn pass(&self) -> bool {
        !SCREEN.looks()
    }
}

/// The next message, or an error for a text that is none.
fn next() -> Result<FromController, Failure> {
    serde_json::from_slice(&host::take()).map_err(|error| {
        Failure::new(FailureKind::InvalidRequest, format!("the page has sent something unknown: {error}"))
    })
}

/// Runs the app that the first message names, until it ends or the page stops it.
pub fn run() -> Result<(), String> {
    let (end, ended) = mpsc::channel();
    let page = Arc::new(Page { has_ended: AtomicBool::new(false), end: end.clone() });
    let start = || {
        let FromController::Start { options, .. } = next()? else {
            return Err(Failure::new(
                FailureKind::InvalidRequest,
                "the first message must say what to start",
            ));
        };
        bareapk_framework::start(*options, page.clone())
    };
    let engine = match start() {
        Ok(engine) => engine,
        Err(failure) => {
            send(&FromSession::Refused { failure: failure.clone() }, &[]);
            return Err(failure.to_string());
        }
    };
    send(&FromSession::Ready, &[]);
    let orders = engine.clone();
    // The page can be silent after the app has ended, so another thread waits for it.
    bareapk_mem::spawn("requests", bareapk_mem::STACK, move || {
        obey(&orders);
        let _ = end.send(());
    })
    .map_err(|error| error.to_string())?;
    let _ = ended.recv();
    if !page.has_ended.load(Acquire) {
        let _ = engine.handle(Request::Stop);
        page.event(Event::Ended(ExitReason::Stopped));
    }
    Ok(())
}

/// Does what the page asks until it says stop. Input keeps its order. Every other request has its own thread, so one that waits
/// does not hold back the others.
fn obey(engine: &Arc<dyn Engine>) {
    loop {
        let (id, body) = match next() {
            Ok(FromController::Ask { body: Request::Stop, .. }) => return,
            Ok(FromController::Ask { id, body }) => (id, body),
            Ok(FromController::Start { .. }) => continue,
            Err(failure) => {
                eprintln!("{failure}");
                continue;
            }
        };
        let is_input = matches!(
            body,
            Request::Pointer { .. }
                | Request::Key { .. }
                | Request::Text { .. }
                | Request::Scroll { .. }
                | Request::CapturedMouse { .. }
        );
        let engine = engine.clone();
        let work = move || answer(id, engine.handle(body));
        if is_input {
            work();
        } else if let Err(error) = bareapk_mem::spawn("request", bareapk_mem::STACK, work) {
            answer(id, Err(Failure::new(FailureKind::Internal, format!("no thread for a request: {error}"))));
        }
    }
}

fn answer(id: u64, answer: Result<(Reply, Payload), Failure>) {
    let (body, payload) = match answer {
        Ok((reply, payload)) => (Ok(reply), payload),
        Err(failure) => (Err(failure), Vec::new()),
    };
    send(&FromSession::Answer { id, body }, &payload);
}
