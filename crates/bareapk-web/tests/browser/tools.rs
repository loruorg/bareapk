//! What a tool finds that looks into the pages of an app.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};

use bareapk_web::page::Load;

use crate::book::{Session, open, open_with};

/// The first line and the body of an answer. The connection can stay open after it.
fn answer(reader: &mut impl BufRead) -> (String, String) {
    let (mut line, mut first, mut length) = (String::new(), String::new(), 0);
    while line != "\r\n" {
        line.clear();
        reader.read_line(&mut line).unwrap();
        first = if first.is_empty() { line.trim().to_owned() } else { first };
        length = line.strip_prefix("Content-Length:").map_or(length, |n| n.trim().parse().unwrap());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (first, String::from_utf8(body).unwrap())
}

/// A connection of a tool.
struct Tool(BufReader<TcpStream>);

impl Tool {
    fn new(s: &Session) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (own, _) = listener.accept().unwrap();
        let host = s.host.clone();
        // A tool that goes away in the middle of something is no failure of this side.
        std::thread::spawn(move || drop(host.serve_devtools(own.try_clone().unwrap(), own)));
        stream.set_read_timeout(Some(crate::book::PATIENCE)).unwrap();
        Self(BufReader::new(stream))
    }

    /// Asks for an address. Gives the status and the body.
    fn get(&mut self, path: &str, more: &str) -> (String, String) {
        write!(self.0.get_mut(), "GET {path} HTTP/1.1\r\nHost: tool:1\r\n{more}\r\n").unwrap();
        answer(&mut self.0)
    }

    fn json(&mut self, path: &str) -> Value {
        serde_json::from_str(&self.get(path, "").1).unwrap()
    }

    fn socket(s: &Session, address: &Value) -> Self {
        let mut tool = Self::new(s);
        let path = address.as_str().unwrap().strip_prefix("ws://tool:1").unwrap();
        let (first, _) = tool.get(path, "Upgrade: websocket\r\nSec-WebSocket-Key: a\r\n");
        assert_eq!(first, "HTTP/1.1 101 Switching Protocols");
        tool
    }

    fn send(&mut self, message: &Value) {
        let text = message.to_string();
        let length = u16::try_from(text.len()).unwrap();
        // A mask of zeros changes nothing.
        let head = [&[0x81, 0x80 | 126][..], &length.to_be_bytes(), &[0; 4]].concat();
        self.0.get_mut().write_all(&[&head, text.as_bytes()].concat()).unwrap();
    }

    /// The next message, or None when the other side closes.
    fn next(&mut self) -> Option<Value> {
        let mut head = [0; 2];
        self.0.read_exact(&mut head).ok()?;
        let count = match head[1] {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        let mut long = [0; 8];
        self.0.read_exact(&mut long[8 - count..]).unwrap();
        let length = if count == 0 { u64::from(head[1]) } else { u64::from_be_bytes(long) };
        let mut data = vec![0; length as usize];
        self.0.read_exact(&mut data).unwrap();
        (head[0] == 0x81).then(|| serde_json::from_slice(&data).unwrap())
    }

    /// The answer to an order. Events before it are dropped.
    fn order(&mut self, message: Value) -> Value {
        self.send(&message);
        loop {
            let next = self.next().expect("the connection has ended");
            if next["id"] == message["id"] {
                return next;
            }
        }
    }
}

#[test]
fn a_tool_finds_the_page_of_an_app() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<title>Shop</title><p id=x>text</p>");
    let mut tool = Tool::new(&s);
    let version = tool.json("/json/version");
    assert!(version["Browser"].as_str().unwrap().starts_with("Chrome/1"), "{version}");
    assert_eq!(version["Android-Package"], "com.test.app");
    let pages = tool.json("/json/list");
    assert_eq!(pages.as_array().unwrap().len(), 1, "{pages}");
    assert_eq!((&pages[0]["title"], &pages[0]["type"]), (&json!("Shop"), &json!("page")));
    let view: Value = serde_json::from_str(pages[0]["description"].as_str().unwrap()).unwrap();
    // In pixels of the screen, which are half as large as those of the page here.
    assert_eq!(
        (&view["width"], &view["height"], &view["visible"]),
        (&json!(800), &json!(1200), &json!(true))
    );
    assert!(tool.get("/json/close/1", "").0.contains("404"));
    // A page in the browser of a person must not get in.
    assert!(tool.get("/json/list", "Origin: https://evil.test\r\n").0.contains("403"));

    let mut page = Tool::socket(&s, &pages[0]["webSocketDebuggerUrl"]);
    page.send(&json!({ "id": 1, "method": "Runtime.enable" }));
    assert_eq!(page.next().unwrap()["method"], "Runtime.executionContextCreated");
    let text = "document.getElementById('x').textContent = 'of the tool'; document.title";
    let done = page.order(json!({ "id": 2, "method": "Runtime.evaluate", "params": { "expression": text } }));
    assert_eq!(done["result"]["result"]["value"], "Shop", "{done}");
    for method in ["Browser.close", "Target.createTarget", "Target.closeTarget"] {
        let refused = page.order(json!({ "id": 3, "method": method, "params": { "url": "about:blank" } }));
        assert_eq!(refused["error"]["code"], -32601, "{refused}");
    }
    assert!(page.order(json!({ "id": 4, "method": "No.such" }))["error"]["message"].is_string());
    // The app keeps its own way to the page, with the tool and after it.
    assert_eq!(s.evaluate("document.getElementById('x').textContent"), "\"of the tool\"");
    drop(page);
    assert_eq!(s.evaluate("1 + 1"), "2");
    s.show("<title>Next</title>");
    assert_eq!(tool_title(&s), "Next");
}

/// A document without an address has one inside of the browser.
#[test]
fn a_tool_hears_the_usual_address_of_a_document_from_memory() {
    let Some(mut s) = open(|_| {}) else { return };
    let url = "data:text/html,<title>\"Shop\"</title>";
    s.page.load(Load::Url { url: url.into(), headers: Vec::new() });
    s.wait("finished data:text/html");
    let pages = Tool::new(&s).json("/json/list");
    let usual = pages[0]["url"].as_str().unwrap().to_owned();
    assert!(usual.starts_with("data:text/html"), "{usual}");
    let mut page = Tool::socket(&s, &pages[0]["webSocketDebuggerUrl"]);
    let history = page.order(json!({ "id": 1, "method": "Page.getNavigationHistory" }));
    let (now, entries) = (&history["result"]["currentIndex"], &history["result"]["entries"]);
    assert_eq!(entries[now.as_u64().unwrap() as usize]["url"], *usual, "{history}");
    let tree = page.order(json!({ "id": 2, "method": "Page.getFrameTree" }));
    let frame = &tree["result"]["frameTree"]["frame"];
    assert_eq!((&frame["url"], &frame["securityOrigin"]), (&json!(usual), &json!("://")), "{tree}");
    let text = json!({ "expression": "document.URL" });
    let address = page.order(json!({ "id": 3, "method": "Runtime.evaluate", "params": text }));
    assert_eq!(address["result"]["result"]["value"], *usual, "{address}");
}

fn tool_title(s: &Session) -> String {
    Tool::new(s).json("/json")[0]["title"].as_str().unwrap().to_owned()
}

#[test]
fn a_tool_that_asks_the_browser_gets_only_pages() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<title>Shop</title>");
    let address = Tool::new(&s).json("/json/version")["webSocketDebuggerUrl"].clone();
    let mut tool = Tool::socket(&s, &address);
    let all = tool.order(json!({ "id": 1, "method": "Target.getTargets" }));
    let infos = all["result"]["targetInfos"].as_array().unwrap();
    assert_eq!((infos.len(), &infos[0]["title"]), (1, &json!("Shop")), "{all}");
    let target = infos[0]["targetId"].clone();
    let only_tabs = json!({ "filter": [{ "type": "tab" }] });
    let tabs = tool.order(json!({ "id": 8, "method": "Target.getTargets", "params": only_tabs }));
    let tabs = tabs["result"]["targetInfos"].as_array().unwrap();
    assert_eq!((tabs.len(), &tabs[0]["type"], &tabs[0]["title"]), (1, &json!("tab"), &json!("Shop")));
    let attach = json!({ "id": 2, "method": "Target.attachToTarget", "params": { "targetId": target, "flatten": true } });
    let session = tool.order(attach)["result"]["sessionId"].clone();
    assert!(session.is_string());
    let ask = |id: i32, session: &Value| json!({ "id": id, "method": "Runtime.evaluate", "params": { "expression": "6 * 7" }, "sessionId": session });
    let done = tool.order(ask(3, &session));
    assert_eq!((&done["result"]["result"]["value"], &done["sessionId"]), (&json!(42), &session), "{done}");
    // Nobody reaches the session of the app itself, or orders the browser around.
    assert_eq!(tool.order(ask(4, &json!("another")))["error"]["code"], -32001);
    for method in ["Browser.close", "Target.createTarget", "Storage.getCookies"] {
        assert_eq!(tool.order(json!({ "id": 5, "method": method }))["error"]["code"], -32601, "{method}");
    }
    let detach = json!({ "id": 6, "method": "Target.detachFromTarget", "params": { "sessionId": session } });
    assert_eq!(tool.order(detach)["result"], json!({}));
    assert_eq!(tool.order(ask(7, &session))["error"]["code"], -32001);
    assert_eq!(s.evaluate("1 + 1"), "2");
}

#[test]
fn a_tool_hears_that_a_page_is_gone() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<title>Shop</title>");
    let pages = Tool::new(&s).json("/json/list");
    let mut page = Tool::socket(&s, &pages[0]["webSocketDebuggerUrl"]);
    assert_eq!(page.order(json!({ "id": 1, "method": "Page.enable" }))["result"], json!({}));
    s.page.close();
    while page.next().is_some() {}
}

/// Gives the answer of a WebDriver server.
fn drive(port: u16, method: &str, path: &str, body: &Value) -> Option<Value> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    let body = body.to_string();
    let length = body.len();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
    )
    .unwrap();
    serde_json::from_str(&answer(&mut BufReader::new(stream)).1).ok()
}

#[test]
#[ignore = "needs a `chromedriver` on the search path that fits the browser"]
fn chromedriver_uses_a_page() {
    // For a page of Android it wants `adb`, which only a whole device has.
    let Some(mut s) = open_with(|o| o.app = None, |_| {}) else { return };
    s.show(
        "<title>Shop</title><input id=name><button onclick=\"this.textContent = 'for ' + document.getElementById('name').value\">\
         buy</button>",
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let own = listener.local_addr().unwrap().port();
    let host = s.host.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let host = host.clone();
            std::thread::spawn(move || drop(host.serve_devtools(stream.try_clone().unwrap(), stream)));
        }
    });
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut driver =
        std::process::Command::new("chromedriver").arg(format!("--port={port}")).spawn().unwrap();
    let start = std::time::Instant::now();
    while drive(port, "GET", "/status", &json!({})).is_none() {
        assert!(start.elapsed() < crate::book::PATIENCE);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let options = json!({ "debuggerAddress": format!("127.0.0.1:{own}") });
    let wish = json!({ "capabilities": { "alwaysMatch": { "goog:chromeOptions": options } } });
    let begun = drive(port, "POST", "/session", &wish).unwrap();
    let session = begun["value"]["sessionId"].as_str().unwrap_or_else(|| panic!("{begun}")).to_owned();
    let ask = |method: &str, path: &str, body: Value| {
        drive(port, method, &format!("/session/{session}{path}"), &body).unwrap()["value"].clone()
    };
    let find = |css: &str| {
        let found = ask("POST", "/element", json!({ "using": "css selector", "value": css }));
        let id = found.as_object().and_then(|found| found.values().next()?.as_str().map(str::to_owned));
        id.unwrap_or_else(|| panic!("{found}"))
    };
    assert_eq!(ask("GET", "/title", json!({})), "Shop");
    let (name, button) = (find("#name"), find("button"));
    assert_eq!(ask("POST", &format!("/element/{name}/value"), json!({ "text": "Zoe" })), Value::Null);
    assert_eq!(ask("POST", &format!("/element/{button}/click"), json!({})), Value::Null);
    assert_eq!(ask("GET", &format!("/element/{button}/text"), json!({})), "for Zoe");
    let sum = ask("POST", "/execute/sync", json!({ "script": "return 6 * arguments[0]", "args": [7] }));
    assert_eq!(sum, 42);
    assert!(ask("GET", "/screenshot", json!({})).as_str().is_some_and(|picture| picture.len() > 1000));
    let button = "<button onclick=\"this.textContent = 'for ' + this.id\" id=Zoe>buy</button>";
    let url = format!("data:text/html,{}", button.replace(' ', "%20").replace('"', "%22"));
    s.page.load(Load::Url { url: url.clone(), headers: Vec::new() });
    s.wait("finished data:text/html");
    assert_eq!(ask("GET", "/url", json!({})), *url);
    assert_eq!(ask("POST", &format!("/element/{}/click", find("button")), json!({})), Value::Null);
    drive(port, "DELETE", &format!("/session/{session}"), &json!({}));
    driver.kill().unwrap();
    driver.wait().unwrap();
    // The page of the app has survived the end of the session.
    assert_eq!(s.evaluate("document.querySelector('button').textContent"), "\"for Zoe\"");
}
