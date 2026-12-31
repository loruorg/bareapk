//! HTTP and MCP against the built-in test app.

use std::{path::PathBuf, sync::mpsc};

use bareapk::{Runtime, server};
use serde_json::{Value, json};

struct Server {
    folder: tempfile::TempDir,
    base: String,
    token: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("test.apk"), "").unwrap();
        let runtime = Runtime::in_folder(folder.path())
            .unwrap()
            .with_image(folder.path())
            .with_program(env!("CARGO_BIN_EXE_bareapk-test-session"));
        let token = server::token(folder.path()).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (ready, address) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let work = server::serve(runtime, 0, |address| ready.send(address).unwrap(), async {
                drop(stopped.await)
            });
            tokio::runtime::Runtime::new().unwrap().block_on(work).unwrap();
        });
        let base = format!("http://{}", address.recv().unwrap());
        Self { folder, base, token, stop: Some(stop), thread: Some(thread) }
    }

    fn apk(&self) -> PathBuf {
        self.folder.path().join("test.apk")
    }

    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder().http_status_as_error(false).build().into()
    }

    fn call(&self, method: &str, path: &str, body: Value) -> (u16, Vec<u8>) {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Content-Type", "application/json")
            .body(if body.is_null() { String::new() } else { body.to_string() })
            .unwrap();
        let mut response = Self::agent().run(request).unwrap();
        (response.status().as_u16(), response.body_mut().read_to_vec().unwrap())
    }

    fn json(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let (status, body) = self.call(method, path, body);
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    fn tool(&self, name: &str, arguments: Value) -> Value {
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
        self.json("POST", "/mcp", message).1["result"].take()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stop.take());
        self.thread.take().unwrap().join().unwrap();
    }
}

#[test]
fn an_app_from_start_to_stop() {
    let server = Server::start();
    let (status, app) =
        server.json("POST", "/v1/apps", json!({ "apk": server.apk(), "width": 720, "height": 1280, "fixed_screen": true, "follow_theme": true, "host_notifications": true }));
    assert_eq!((status, &app["package"]), (201, &json!("com.bareapk.test")), "{app}");
    let path = format!("/v1/apps/{}", app["id"].as_str().unwrap());
    assert_eq!(server.json("GET", "/v1/apps", Value::Null).1.as_array().unwrap().len(), 1);
    assert_eq!(
        server.json("POST", &format!("{path}/tap"), json!({ "selector": "id=count" })),
        (200, json!({ "ok": true }))
    );
    assert_eq!(server.json("POST", &format!("{path}/tap_at"), json!({ "x": 100, "y": 400 })).0, 200);
    let found = server.json("POST", &format!("{path}/find"), json!({ "selector": "class=Button" })).1;
    assert_eq!(found[0]["text"], "Taps: 2");
    let (status, png) = server.call("POST", &format!("{path}/screenshot"), Value::Null);
    assert!(status == 200 && png.starts_with(b"\x89PNG"));
    let icon = |arguments: Value| {
        let (status, png) = server.call("POST", &format!("{path}/icon"), arguments);
        assert!(status == 200 && png.starts_with(b"\x89PNG"));
        // The width in the header of the file.
        u32::from_be_bytes(png[16..20].try_into().unwrap())
    };
    assert_eq!(icon(Value::Null), 192);
    assert_eq!(icon(json!({ "size": 64, "shortcut": "new" })), 32);
    assert_eq!(server.json("POST", &format!("{path}/tap"), json!({ "selector": "id=count", "x": 1 })).0, 400);
    assert_eq!(server.json("POST", &format!("{path}/no_such_action"), Value::Null).0, 404);
    assert_eq!(server.call("DELETE", &path, Value::Null).0, 204);
    assert_eq!(server.json("GET", &path, Value::Null).0, 404);
}

#[test]
fn strangers_stay_out() {
    let server = Server::start();
    let url = format!("{}/v1/apps", server.base);
    let get = |headers: &[(&str, &str)]| {
        let mut request = Server::agent().get(&url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.call().unwrap().status().as_u16()
    };
    let token = format!("Bearer {}", server.token);
    assert_eq!(get(&[("Authorization", &token)]), 200);
    assert_eq!(get(&[]), 401);
    assert_eq!(get(&[("Authorization", "Bearer wrong")]), 401);
    assert_eq!(get(&[("Authorization", &token), ("Origin", "https://example.com")]), 403);
    assert_eq!(get(&[("Authorization", &token), ("Host", "example.com")]), 403);
    let health = Server::agent().get(format!("{}/v1/health", server.base)).call().unwrap();
    assert_eq!(health.status().as_u16(), 200);
}

#[test]
fn tools_for_ai_clients() {
    let server = Server::start();
    let ask = |method: &str, params: Value| {
        server
            .json("POST", "/mcp", json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params }))
            .1
    };
    assert_eq!(
        ask("initialize", json!({ "protocolVersion": "2025-06-18" }))["result"]["protocolVersion"],
        "2025-06-18"
    );
    let tools = ask("tools/list", json!({}))["result"]["tools"].take();
    assert!(
        tools.as_array().unwrap().iter().any(
            |tool| tool["name"] == "tap" && tool["inputSchema"]["required"] == json!(["selector", "app"])
        )
    );
    let started = server.tool("start_app", json!({ "apk": server.apk() }));
    let started: Value = serde_json::from_str(started["content"][0]["text"].as_str().unwrap()).unwrap();
    let app = started["id"].clone();
    server.tool("type_text", json!({ "app": app, "text": "hello", "selector": "id=field" }));
    let tree = server.tool("view_tree", json!({ "app": app }));
    assert!(tree["content"][0]["text"].as_str().unwrap().contains("hello"));
    assert_eq!(server.tool("screenshot", json!({ "app": app }))["content"][0]["mimeType"], "image/png");
    assert_eq!(server.tool("tap", json!({ "app": "99" }))["isError"], true);
    assert_eq!(server.tool("stop_app", json!({ "app": app }))["isError"], Value::Null);
    assert_eq!(ask("no/such/method", json!({}))["error"]["code"], -32601);
    assert_eq!(
        server.call("POST", "/mcp", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).0,
        202
    );
}
