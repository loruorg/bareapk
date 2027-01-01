//! JSON lines over standard input and output. The packages for other languages talk to this.
//!
//! A request is `{"id": 1, "method": "start", "params": {…}}`, an answer `{"id": 1, "result": …}` or
//! `{"id": 1, "error": {"kind": "not_found", "message": "…"}}`. Events of apps come as `{"app": "1", "event": {…}}`, and those
//! of a long request before its answer as `{"request": 1, "event": {…}}`.

use std::{
    io::{BufRead, Write},
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use bareapk_control::{Failure, FailureKind};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

use super::sessions::Sessions;
use crate::{Result, actions, methods};

#[derive(Deserialize)]
struct Message {
    id: u64,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
struct OfApp {
    app: String,
}

#[derive(Deserialize)]
struct Act {
    app: String,
    action: String,
    #[serde(default)]
    arguments: Value,
}

struct Driver<W> {
    sessions: Sessions,
    output: Mutex<W>,
}

impl<W: Write> Driver<W> {
    /// A client that is gone also closes our input, so a failed write needs no action.
    fn send(&self, message: &Value) {
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(output, "{message}").and_then(|()| output.flush());
    }
}

/// Answers requests until the input ends. Then every app that it started ends too.
///
/// Each request has its own thread, so a request that waits does not hold back the others.
pub fn serve_driver<W: Write + Send + 'static>(
    sessions: Sessions,
    input: impl BufRead,
    output: W,
) -> std::io::Result<()> {
    let driver = Arc::new(Driver { sessions, output: Mutex::new(output) });
    for line in input.lines() {
        let line = line?;
        match serde_json::from_str::<Message>(&line) {
            Ok(message) => {
                let driver = Arc::clone(&driver);
                thread::spawn(move || {
                    let answer = match answer(&driver, message.id, &message.method, message.params) {
                        Ok(result) => json!({ "id": message.id, "result": result }),
                        Err(failure) => json!({ "id": message.id, "error": failure }),
                    };
                    driver.send(&answer);
                });
            }
            Err(error) => {
                let failure = Failure::new(FailureKind::InvalidRequest, format!("wrong message: {error}"));
                driver.send(&json!({ "id": null, "error": failure }));
            }
        }
    }
    driver.sessions.runtime().end_setups();
    driver.sessions.stop_all();
    Ok(())
}

fn answer<W: Write + Send + 'static>(
    driver: &Arc<Driver<W>>,
    id: u64,
    method: &str,
    parameters: Value,
) -> Result<Value> {
    match method {
        "version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
        "start" => {
            let running = driver.sessions.start(actions::arguments(parameters)?)?;
            let (events, id) = (driver.sessions.get(&running.id)?.events(), running.id.clone());
            let driver = Arc::clone(driver);
            thread::spawn(move || {
                for event in events {
                    driver.send(&json!({ "app": id, "event": event }));
                }
            });
            Ok(json!(running))
        }
        "list" => Ok(json!(driver.sessions.list())),
        "stop" => {
            driver.sessions.stop(&actions::arguments::<OfApp>(parameters)?.app)?;
            Ok(Value::Null)
        }
        "act" => {
            let Act { app, action, arguments } = actions::arguments(parameters)?;
            let output = actions::run(&driver.sessions.get(&app)?, &action, arguments)?;
            let mut answer = output.json;
            if let Some(png) = output.png {
                answer["png"] = STANDARD.encode(png).into();
            }
            Ok(answer)
        }
        _ => methods::find(method)?.run(driver.sessions.runtime(), parameters, &mut |event| {
            driver.send(&json!({ "request": id, "event": event }));
            true
        }),
    }
}
