//! Model Context Protocol: the same actions as tools for AI clients.

use std::{
    io::{BufRead, Write},
    sync::{Arc, mpsc},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use bareapk_control::{Failure, FailureKind};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{Sessions, Shared, blocking, sessions::StartApp};
use crate::{
    Result,
    actions::{self, Output},
    methods::{self, Method},
    setup::SetupEvent,
};

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const INSTRUCTIONS: &str = "BareAPK runs Android apps on this computer without an emulator. Start one with start_app, look at it with \
    view_tree or screenshot, and use it with tap, type_text and swipe. Prefer selectors such as `text=Save` or `id=save` to points. \
    These tools need `app`, the id that start_app returned. Stop an app when you no longer need it. If start_app says that a setup is \
    needed, show the user the text of license, and call setup only when they accept it.";
/// A setup that cannot begin says so in this time.
const FAILS_AT_ONCE: Duration = Duration::from_secs(2);

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new().route("/mcp", post(http))
}

async fn http(State(shared): State<Arc<Shared>>, body: Bytes) -> Response {
    let answer = blocking(move || Ok(answer(&shared.sessions, &body))).await;
    match answer {
        Ok(Some(answer)) => Json(answer).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(failure) => (StatusCode::INTERNAL_SERVER_ERROR, failure.message).into_response(),
    }
}

/// Serves MCP over standard input and output, one JSON message in each line, until the input ends.
pub fn serve_stdio(sessions: &Sessions) -> std::io::Result<()> {
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        if let Some(answer) = answer(sessions, line?.as_bytes()) {
            serde_json::to_writer(&mut output, &answer)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    sessions.runtime().end_setups();
    Ok(())
}

/// Answers one JSON-RPC message. A notification has no answer.
fn answer(sessions: &Sessions, message: &[u8]) -> Option<Value> {
    let error = |id: Value, code: i32, text: &str| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": text } });
    let Ok(message) = serde_json::from_slice::<Value>(message) else {
        return Some(error(Value::Null, -32700, "the message is not JSON"));
    };
    let id = message.get("id").filter(|id| !id.is_null())?.clone();
    let parameters = message.get("params").cloned().unwrap_or_default();
    let result = match message.get("method").and_then(Value::as_str) {
        Some("initialize") => initialize(&parameters),
        Some("ping") => json!({}),
        Some("tools/list") => json!({ "tools": tools() }),
        Some("tools/call") => call(sessions, parameters),
        _ => return Some(error(id, -32601, "this method does not exist here")),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn initialize(parameters: &Value) -> Value {
    let wanted = parameters["protocolVersion"].as_str().unwrap_or_default();
    json!({
        "protocolVersion": if VERSIONS.contains(&wanted) { wanted } else { VERSIONS[0] },
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "bareapk", "version": env!("CARGO_PKG_VERSION"), "websiteUrl": "https://bareapk.com" },
        "instructions": INSTRUCTIONS,
    })
}

fn tools() -> Vec<Value> {
    let start = actions::schema::<StartApp>();
    let app = json!({ "type": "string", "description": "Id of the app, from start_app or list_apps." });
    let only_app = json!({ "type": "object", "properties": { "app": app }, "required": ["app"] });
    let empty = json!({ "type": "object", "properties": {} });
    let tool = |name: &str, description: &str, schema: Value, reads: bool| json!({ "name": name, "description": description, "inputSchema": schema, "annotations": { "readOnlyHint": reads } });
    let mut tools = vec![
        tool(
            "start_app",
            "Starts an app from an APK file on this computer and returns its id.",
            start,
            false,
        ),
        tool("list_apps", "The running apps.", empty, true),
        tool("stop_app", "Lets an app save its state and ends it.", only_app, false),
    ];
    for method in methods::all() {
        let later = " It goes on after the answer, and `platform` tells how far it is.";
        let description = format!("{}{}", method.description, if method.has_events { later } else { "" });
        tools.push(tool(method.name, &description, method.schema(), method.read_only));
    }
    for action in actions::all() {
        let mut schema = action.schema();
        schema["properties"]["app"] = app.clone();
        match schema["required"].as_array_mut() {
            Some(required) => required.push("app".into()),
            None => schema["required"] = json!(["app"]),
        }
        tools.push(tool(action.name, action.description, schema, action.read_only));
    }
    tools
}

fn call(sessions: &Sessions, mut parameters: Value) -> Value {
    let name = parameters["name"].as_str().unwrap_or_default().to_owned();
    match use_tool(sessions, &name, parameters["arguments"].take()) {
        Ok(Output { png: Some(png), json }) => {
            let mut content =
                vec![json!({ "type": "image", "mimeType": "image/png", "data": STANDARD.encode(png) })];
            if json["is_secure"] == true {
                content.push(json!({ "type": "text", "text": "The app wants no pictures of this screen." }));
            }
            json!({ "content": content })
        }
        Ok(Output { json, .. }) => json!({ "content": [{ "type": "text", "text": json.to_string() }] }),
        Err(failure) => json!({ "isError": true, "content": [{ "type": "text", "text": failure.message }] }),
    }
}

/// Clients do not wait for minutes, so a method that takes long only begins.
fn begin(sessions: &Sessions, method: &'static Method, arguments: Value) -> Result<Value> {
    let (sender, receiver) = mpsc::channel();
    methods::run_later(method, sessions.runtime().clone(), arguments, move |event| {
        // Nobody listens after the answer, and the work goes on.
        let _ = sender.send(event);
        true
    });
    match receiver.recv_timeout(FAILS_AT_ONCE) {
        Ok(SetupEvent::Failed { error }) => Err(error),
        _ => Ok(json!({ "ok": true })),
    }
}

fn use_tool(sessions: &Sessions, name: &str, mut arguments: Value) -> Result<Output> {
    let json = |json| Ok(Output { json, png: None });
    match name {
        "start_app" => return json(json!(sessions.start(actions::arguments(arguments)?)?)),
        "list_apps" => return json(json!(sessions.list())),
        _ => {}
    }
    if let Ok(method) = methods::find(name) {
        return json(if method.has_events {
            begin(sessions, method, arguments)?
        } else {
            method.run(sessions.runtime(), arguments, &mut |_| true)?
        });
    }
    let id = arguments.as_object_mut().and_then(|fields| fields.remove("app"));
    let Some(Value::String(id)) = id else {
        return Err(Failure::new(
            FailureKind::InvalidRequest,
            "the argument `app` is missing. start_app and list_apps give the id.",
        ));
    };
    if name == "stop_app" {
        sessions.stop(&id)?;
        return json(json!({ "ok": true }));
    }
    actions::run(&sessions.get(&id)?, name, arguments)
}
