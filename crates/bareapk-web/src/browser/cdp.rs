//! The DevTools protocol: JSON messages with a zero byte after each.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

/// The answer to a command when nobody is there to answer it.
pub(super) const ENDED: &str = "the browser has ended";
/// A browser that is silent for so long has hung.
pub(super) const PATIENCE: Duration = Duration::from_secs(60);
/// The buffer for messages is given back above this size.
const KEPT: usize = 256 << 10;

/// The answer to a command, or the text of an error.
pub type Outcome = Result<Value, String>;
type Waiter = Box<dyn FnOnce(Outcome) + Send>;

#[derive(Deserialize)]
struct Head<'a> {
    id: Option<u64>,
    method: Option<&'a str>,
    #[serde(borrow, rename = "sessionId")]
    session: Option<&'a str>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    error: Option<ErrorText>,
}

#[derive(Deserialize)]
struct ErrorText {
    message: String,
}

/// Hears what the browser reports. It runs on the thread that reads, so it must not wait for the browser.
pub trait Listener: Send + Sync {
    fn event(&self, session: Option<&str>, method: &str, params: &RawValue);
    /// The browser is gone.
    fn closed(&self);
}

pub struct Connection {
    writer: Mutex<Option<std::io::PipeWriter>>,
    next: AtomicU64,
    waiting: Mutex<Option<HashMap<u64, Waiter>>>,
    /// The browser stands still, and it answers when it goes on.
    pub is_still: AtomicBool,
}

impl Connection {
    /// Starts to read. The thread ends with the browser.
    pub fn new(
        mut reader: std::io::PipeReader,
        writer: std::io::PipeWriter,
        listener: Weak<dyn Listener>,
    ) -> std::io::Result<Arc<Self>> {
        let own = Arc::new(Self {
            writer: Mutex::new(Some(writer)),
            next: AtomicU64::new(1),
            waiting: Mutex::new(Some(HashMap::new())),
            is_still: AtomicBool::new(false),
        });
        let me = own.clone();
        std::thread::Builder::new().name("web-read".into()).stack_size(512 << 10).spawn(move || {
            me.read(&mut reader, &listener);
            // Nobody gets an answer any more.
            let waiting = me.waiting.lock().take().unwrap_or_default();
            me.writer.lock().take();
            for (_, waiter) in waiting {
                waiter(Err(ENDED.into()));
            }
            if let Some(listener) = listener.upgrade() {
                listener.closed();
            }
        })?;
        Ok(own)
    }

    /// A connection to nothing, whose commands all fail.
    pub fn dead() -> Arc<Self> {
        Arc::new(Self {
            writer: Mutex::new(None),
            next: AtomicU64::new(1),
            waiting: Mutex::new(None),
            is_still: AtomicBool::new(false),
        })
    }

    fn read(&self, reader: &mut std::io::PipeReader, listener: &Weak<dyn Listener>) {
        let mut buffer: Vec<u8> = Vec::new();
        let mut part = vec![0; 64 << 10];
        loop {
            let count = match reader.read(&mut part) {
                Ok(0) => return,
                Ok(count) => count,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            };
            // Only the new part can have the end of a message.
            let mut rest = &part[..count];
            while let Some(end) = rest.iter().position(|b| *b == 0) {
                buffer.extend_from_slice(&rest[..end]);
                self.message(&buffer, listener);
                buffer.clear();
                buffer.shrink_to(KEPT);
                rest = &rest[end + 1..];
            }
            buffer.extend_from_slice(rest);
        }
    }

    fn message(&self, bytes: &[u8], listener: &Weak<dyn Listener>) {
        let Ok(head) = serde_json::from_slice::<Head>(bytes) else { return };
        if let Some(id) = head.id {
            let waiter = self.waiting.lock().as_mut().and_then(|w| w.remove(&id));
            if let Some(waiter) = waiter {
                waiter(match head.error {
                    Some(error) => Err(error.message),
                    None => head
                        .result
                        .map_or(Ok(Value::Null), |r| serde_json::from_str(r.get()))
                        .map_err(|e| e.to_string()),
                });
            }
        } else if let (Some(method), Some(params), Some(listener)) =
            (head.method, head.params, listener.upgrade())
        {
            listener.event(head.session, method, params);
        }
    }

    /// Sends a command. `waiter` gets the answer on the thread that reads.
    pub fn send(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        waiter: Option<impl FnOnce(Outcome) + Send + 'static>,
    ) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut message = serde_json::json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        if let Some(waiter) = waiter {
            let mut waiting = self.waiting.lock();
            let Some(waiting) = waiting.as_mut() else {
                drop(waiting);
                return waiter(Err(ENDED.into()));
            };
            waiting.insert(id, Box::new(waiter));
        }
        let sent = self.writer.lock().as_mut().map(|w| w.write_all(&bytes));
        if !matches!(sent, Some(Ok(()))) {
            let waiter = self.waiting.lock().as_mut().and_then(|w| w.remove(&id));
            if let Some(waiter) = waiter {
                waiter(Err(ENDED.into()));
            }
        }
    }

    /// Sends a command and waits for its answer. Not for the thread that reads.
    pub fn call(&self, session: Option<&str>, method: &str, params: Value) -> Outcome {
        self.call_within(PATIENCE, session, method, params)
    }

    pub fn call_within(
        &self,
        patience: Duration,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Outcome {
        let (tell, told) = sync_channel(1);
        self.send(
            session,
            method,
            params,
            Some(move |outcome| {
                // The caller may have given up.
                let _ = tell.send(outcome);
            }),
        );
        loop {
            match told.recv_timeout(patience) {
                Ok(outcome) => return outcome,
                Err(RecvTimeoutError::Timeout) if self.is_still.load(Ordering::Acquire) => {}
                Err(_) => return Err(format!("the browser does not answer {method}")),
            }
        }
    }

    /// Ends the browser. Its pipe closes, and that is its order to stop.
    pub fn close(&self) {
        self.writer.lock().take();
    }
}

/// Reads the parameters of an event. None if the browser has another form for them.
pub fn read<'a, T: Deserialize<'a>>(params: &'a RawValue) -> Option<T> {
    serde_json::from_str(params.get()).ok()
}
