//! Talks to `bareapk driver`, which answers JSON lines, as the packages for other languages do.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Longer than any action waits.
const PATIENCE: Duration = Duration::from_secs(40);

/// A request that did not work.
#[derive(Clone, Debug)]
pub struct Refused {
    /// For example `timeout` or `ended`.
    pub kind: String,
    pub message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.kind)
    }
}

#[derive(Default)]
struct State {
    answers: Vec<Value>,
    events: Vec<Value>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until `look` finds something.
    fn wait<T>(&self, time: Duration, mut look: impl FnMut(&mut State) -> Option<T>) -> Option<T> {
        let end = Instant::now() + time;
        let mut state = self.state();
        loop {
            if let Some(found) = look(&mut state) {
                return Some(found);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || state.closed {
                return None;
            }
            state = self.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

pub struct Driver {
    child: Child,
    input: Option<ChildStdin>,
    shared: Arc<Shared>,
    last: u64,
}

impl Driver {
    /// `session_program` runs the apps in place of `program`.
    pub fn start(
        program: &Path,
        session_program: Option<&Path>,
        image: &Path,
        data: &Path,
    ) -> Result<Self, String> {
        let fail = |e: std::io::Error| format!("cannot run {}: {e}", program.display());
        let mut command = Command::new(program);
        command.arg("--image").arg(image).arg("--data").arg(data);
        if let Some(other) = session_program {
            command.arg("--session-program").arg(other);
        }
        command.arg("driver");
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(fail)?;
        let (input, output) = (child.stdin.take(), child.stdout.take());
        let output = output.ok_or("the driver has no output")?;
        let shared = Arc::new(Shared::default());
        let own = Arc::clone(&shared);
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                let mut state = own.state();
                match message.get("event") {
                    Some(event) => state.events.push(event.clone()),
                    None => state.answers.push(message),
                }
                drop(state);
                own.changed.notify_all();
            }
            own.state().closed = true;
            own.changed.notify_all();
        });
        Ok(Self { child, input, shared, last: 0 })
    }

    pub fn ask(&mut self, method: &str, params: &Value) -> Result<Value, Refused> {
        let gone = |message: &str| Refused { kind: "ended".into(), message: message.into() };
        self.last += 1;
        let id = self.last;
        let message = json!({ "id": id, "method": method, "params": params });
        let input = self.input.as_mut().ok_or_else(|| gone("the driver has ended"))?;
        writeln!(input, "{message}").map_err(|_| gone("the driver has ended"))?;
        // An action can wait longer by its own wish.
        let wished = params["arguments"]["timeout_ms"].as_u64().map_or(Duration::ZERO, Duration::from_millis);
        let patience = PATIENCE + wished;
        let answer = self.shared.wait(patience, |state| {
            let at = state.answers.iter().position(|a| a["id"] == id)?;
            Some(state.answers.swap_remove(at))
        });
        let mut answer = answer.ok_or_else(|| Refused {
            kind: "timeout".into(),
            message: format!("no answer to `{method}` after {} s", patience.as_secs()),
        })?;
        if let Some(error) = answer.get("error") {
            let text = |name: &str| error[name].as_str().unwrap_or_default().to_owned();
            return Err(Refused { kind: text("kind"), message: text("message") });
        }
        Ok(answer["result"].take())
    }

    /// How many events came until now.
    pub fn event_count(&self) -> usize {
        self.shared.state().events.len()
    }

    /// Waits for an event from number `from` on, and gives it with its number.
    pub fn event(
        &self,
        from: usize,
        time: Duration,
        fits: impl Fn(&Value) -> bool,
    ) -> Option<(usize, Value)> {
        self.shared.wait(time, |state| {
            let mut new = state.events.iter().enumerate().skip(from);
            new.find(|(_, event)| fits(event)).map(|(at, event)| (at, event.clone()))
        })
    }

    pub fn events(&self) -> Vec<Value> {
        self.shared.state().events.clone()
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        // The driver and its apps end when their input closes.
        self.input.take();
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
