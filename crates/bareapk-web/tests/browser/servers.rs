//! Pages from servers: passwords, forms, redirects, downloads, certificates.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use bareapk_web::browser::{Loopback, Stream};
use bareapk_web::page::*;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::book::{Session, open, open_with};

/// Listens on a port of its own and gives each connection to a function.
fn listen(serve: impl Fn(TcpStream) + Send + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            serve(stream);
        }
    });
    port
}

/// Reads one request and answers it with a function of its first line, its headers and its body.
fn answer_one(stream: &mut (impl Read + Write), answer: impl Fn(&str, &str, &str) -> String) {
    let (mut text, mut part) = (String::new(), [0; 4096]);
    // The body is as long as the header says.
    let rest = loop {
        let Ok(count) = stream.read(&mut part) else { break String::new() };
        text.push_str(&String::from_utf8_lossy(&part[..count]));
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            if count == 0 {
                break String::new();
            }
            continue;
        };
        let head = head.to_ascii_lowercase();
        let length = head.split("content-length: ").nth(1).and_then(|l| l.lines().next()?.parse().ok());
        if count == 0 || body.len() >= length.unwrap_or(0) {
            break body.to_owned();
        }
    };
    let (line, head) = text.split_once("\r\n").unwrap_or((&text, ""));
    // The browser may open a connection before it needs one.
    if !line.is_empty() {
        let _ = stream.write_all(answer(line, head, &rest).as_bytes());
    }
}

pub fn serve(answer: impl Fn(&str, &str, &str) -> String + Send + 'static) -> u16 {
    listen(move |mut stream| answer_one(&mut stream, &answer))
}

/// A server that nobody knows: it has signed its certificate itself.
fn serve_untrusted(answer: impl Fn(&str, &str, &str) -> String + Send + 'static) -> u16 {
    let certificate = include_bytes!("self-signed.der").to_vec().into();
    let key = PrivatePkcs8KeyDer::from(include_bytes!("self-signed.key.der").to_vec()).into();
    let config = ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap();
    let config = Arc::new(config);
    listen(move |stream| {
        let mut stream = StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), stream);
        answer_one(&mut stream, &answer);
        stream.conn.send_close_notify();
        let _ = stream.flush();
    })
}

pub fn http(status: &str, headers: &str, body: &str) -> String {
    let length = body.len();
    format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n{headers}\r\n{body}")
}

/// Lets requests for the network through.
fn open_with_network() -> Option<Session> {
    let s = open(|_| {})?;
    s.book.has_network.store(true, Relaxed);
    Some(s)
}

#[test]
fn servers_ask_for_passwords() {
    let Some(mut s) = open_with_network() else { return };
    let port = serve(|_, head, _| {
        // `me:word`.
        if head.contains("Basic bWU6d29yZA==") {
            http("200 OK", "Content-Type: text/html\r\n", "<title>Inside</title>")
        } else {
            http("401 Unauthorized", "WWW-Authenticate: Basic realm=\"Club\"\r\n", "no")
        }
    });
    s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/"), headers: Vec::new() });
    s.wait("login 127.0.0.1 Club true");
    s.wait("title Inside");
}

#[test]
fn forms_redirects_and_downloads() {
    let Some(mut s) = open_with_network() else { return };
    s.book.taken.lock().unwrap().push("myapp:".into());
    let port = serve(|line, head, body| {
        let page = |text: &str| http("200 OK", "Content-Type: text/html\r\n", text);
        let path = line.split(' ').nth(1).unwrap_or_default();
        match path {
            "/form" => page(&format!("<title>{} {body}</title>", line.split(' ').next().unwrap_or_default())),
            "/headers" => {
                let app = head.contains("X-Requested-With: com.test.app");
                page(&format!("<title>{} {app}</title>", head.contains("X-Own: yes")))
            }
            "/away" => http("302 Found", "Location: /form\r\n", ""),
            "/offer" => http(
                "200 OK",
                "X-Auto-Login: realm=com.test&account=a%40b.c&args=x\r\nContent-Type: text/html\r\n",
                "",
            ),
            "/app" => http("302 Found", "Location: myapp://code?x=1\r\n", ""),
            "/file" => http(
                "200 OK",
                "Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\n",
                "12345",
            ),
            _ => http("404 Not Found", "Content-Type: text/html\r\n", "<title>Nothing</title>"),
        }
    });
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    s.page.load(Load::Post { url: url("/form"), body: b"a=1&b=2".to_vec() });
    s.wait("title POST a=1&b=2");
    s.page.reload();
    s.wait("resubmit false");
    s.page.reload();
    s.wait("resubmit true");
    s.wait("title POST a=1&b=2");
    s.page.load(Load::Url { url: url("/offer"), headers: Vec::new() });
    s.wait("offer com.test Some(\"a@b.c\") x");
    s.page.load(Load::Url { url: url("/headers"), headers: vec![("X-Own".into(), "yes".into())] });
    s.wait("title true true");
    s.page.load(Load::Url { url: url("/away"), headers: Vec::new() });
    s.wait(&format!("asks {} redirect=true taken=false", url("/form")));
    s.wait("title GET");
    s.page.load(Load::Url { url: url("/app"), headers: Vec::new() });
    s.wait("asks myapp://code?x=1 redirect=true taken=true");
    s.page.load(Load::Url { url: url("/file"), headers: Vec::new() });
    s.wait(&format!("download {} attachment; filename=\"a.pdf\" application/pdf 5", url("/file")));
    s.page.load(Load::Url { url: url("/none"), headers: Vec::new() });
    s.wait(&format!("http 404 {}", url("/none")));
    s.wait("title Nothing");
}

/// On a computer without free memory, a browser can take long or end at once.
#[cfg(unix)]
#[test]
fn a_bad_start_loses_no_order() {
    use std::os::unix::fs::PermissionsExt;
    let Some(program) = bareapk_web::browser::find() else { return };
    let folder = tempfile::tempdir().unwrap();
    let script = folder.path().join("browser");
    let text = format!(
        "#!/bin/sh\nif [ ! -e \"$0.tried\" ]; then touch \"$0.tried\"; exit 1; fi\nsleep 5\nexec '{}' \"$@\"\n",
        program.path.display()
    );
    std::fs::write(&script, text).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let Some(mut s) = open_with(|o| o.program = Some(script), |_| {}) else { return };
    s.book.has_network.store(true, Relaxed);
    let page = "<title>here</title><body style='background:rgb(10,200,30)'><script>onclick = () => n++; n = App.add()</script>";
    let port = serve(|_, _, _| http("200 OK", "Content-Type: text/html\r\n", page));
    s.page.add_object("App".into(), 7, vec!["add".into()]);
    s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/one"), headers: Vec::new() });
    s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/two"), headers: Vec::new() });
    s.wait("note the browser has ended, so it starts again");
    s.wait(&format!("started http://127.0.0.1:{port}/two"));
    s.wait("title here");
    s.wait(&format!("finished http://127.0.0.1:{port}/two"));
    s.tap(400.0, 300.0);
    s.until("n", "1.5");
    s.until_colour(400, 600, 0xff0a_c81e);
}

/// Servers of an app are there in a plane too.
#[test]
fn the_device_itself_needs_no_network() {
    struct Way(u16);
    impl Loopback for Way {
        fn connect(&self, _: u16) -> Option<Arc<dyn Stream>> {
            Some(Arc::new(TcpStream::connect(("127.0.0.1", self.0)).unwrap()))
        }
        fn is_open(&self, port: u16) -> bool {
            port == 4711
        }
    }
    let Some(mut s) = open_with(|o| o.is_offline = true, |_| {}) else { return };
    s.book.has_network.store(true, Relaxed);
    let page = "<script>onload = () => fetch('/more').then(() => document.title = navigator.onLine)</script>";
    let port = serve(|_, _, _| http("200 OK", "Content-Type: text/html\r\n", page));
    s.host.set_loopback(Arc::new(Way(port)));
    s.page.load(Load::Url { url: "http://localhost:4711/".into(), headers: Vec::new() });
    s.wait("title false");
    s.page.load(Load::Url { url: "http://localhost:4712/".into(), headers: Vec::new() });
    s.wait("error http://localhost:4712/ Connect");
    s.page.load(Load::Url { url: "http://other.test/".into(), headers: Vec::new() });
    s.wait("error http://other.test/ Offline net::ERR_INTERNET_DISCONNECTED");
}

#[test]
fn cookies_of_other_sites_need_a_permission() {
    for is_allowed in [false, true] {
        let Some(mut s) = open(|s| s.third_party_cookies = is_allowed) else { return };
        s.book.has_network.store(true, Relaxed);
        let port = serve(|line, head, _| {
            let script = "Content-Type: text/javascript\r\n";
            match line.split(' ').nth(1).unwrap_or_default() {
                "/set.js" => {
                    http("200 OK", &format!("Set-Cookie: a=1; SameSite=None; Secure\r\n{script}"), "")
                }
                "/tell.js" => http("200 OK", script, &format!("document.title = {}", head.contains("a=1"))),
                port => {
                    // The page is of one site, and its scripts are of the other.
                    let other = format!("http://localhost:{}", port.trim_start_matches('/'));
                    let page = format!(
                        "<script>const load = (name, then) => {{ const script = document.createElement('script');\
                         script.src = '{other}/' + name; script.onload = then; document.head.append(script) }};\
                         load('set.js', () => load('tell.js'))</script>"
                    );
                    http("200 OK", "Content-Type: text/html\r\n", &page)
                }
            }
        });
        s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/{port}"), headers: Vec::new() });
        s.wait(&format!("title {is_allowed}"));
    }
}

#[test]
fn the_embedder_decides_about_certificates() {
    let Some(mut s) = open_with_network() else { return };
    let port =
        serve_untrusted(|_, _, _| http("200 OK", "Content-Type: text/html\r\n", "<title>safe</title>"));
    let url = format!("https://localhost:{port}/");
    s.page.load(Load::Url { url: url.clone(), headers: Vec::new() });
    assert_eq!(s.wait("certificate"), format!("certificate {url} Untrusted 322"));
    s.wait(&format!("finished {url}"));
    s.book.has_trust.store(true, Relaxed);
    s.page.load(Load::Url { url: url.clone(), headers: Vec::new() });
    s.wait("certificate");
    s.wait("started");
    s.wait("secured Some(322)");
    s.show("safe");
    s.wait("secured None");
}

#[test]
fn each_page_ends_once() {
    let Some(mut s) = open_with_network() else { return };
    let port =
        serve(|line, _, _| http("200 OK", "Content-Type: text/html\r\n", &format!("<title>{line}</title>")));
    let url = |n: usize| format!("http://127.0.0.1:{port}/{n}");
    s.page.load(Load::Url { url: url(0), headers: Vec::new() });
    for n in 1..12 {
        s.wait(&format!("finished {}", url(n - 1)));
        // An app does this in the method that hears of the end.
        s.page.load(Load::Url { url: url(n), headers: Vec::new() });
    }
    s.wait(&format!("finished {}", url(11)));
    let lines = s.book.lines.lock().unwrap();
    let ends: Vec<&String> = lines.iter().filter(|l| l.starts_with("finished")).collect();
    assert_eq!(ends.len(), 12, "{ends:#?}");
}

#[test]
fn service_workers_ask_the_embedder() {
    let Some(mut s) = open_with_network() else { return };
    let page = "<script>navigator.serviceWorker.onmessage = e => { document.title = e.data };\
        navigator.serviceWorker.register('/worker.js').then(() => navigator.serviceWorker.ready)\
        .then(r => r.active.postMessage('go'), e => document.title = String(e))</script>";
    let port = serve(move |_, _, _| http("200 OK", "Content-Type: text/html\r\n", page));
    s.host.set_service_load(Some(Arc::new(|request, reply| {
        let body = if request.url.ends_with("/worker.js") {
            "onmessage = async e => e.source.postMessage(await (await fetch('/words')).text())"
        } else if request.url.ends_with("/words") {
            "from the embedder"
        } else {
            return reply(Decision::Continue);
        };
        reply(Decision::Respond(Response {
            status: 200,
            reason: "OK".into(),
            mime: Some("text/javascript".into()),
            body: body.into(),
            ..Response::default()
        }));
    })));
    s.page.load(Load::Url { url: format!("http://127.0.0.1:{port}/"), headers: Vec::new() });
    s.wait("title from the embedder");
}

#[test]
fn a_proxy_gets_its_name_and_password() {
    let Some(mut s) = open_with_network() else { return };
    let port = serve(|line, head, _| {
        // "me:word"
        if head.contains("Proxy-Authorization: Basic bWU6d29yZA==") {
            http("200 OK", "Content-Type: text/html\r\n", &format!("<title>{line}</title>"))
        } else {
            http("407 Proxy Authentication Required", "Proxy-Authenticate: Basic realm=\"p\"\r\n", "")
        }
    });
    s.host.set_options(|o| o.proxy = Some(format!("http://me:word@127.0.0.1:{port}")));
    s.page.load(Load::Url { url: "http://far.test/page".into(), headers: Vec::new() });
    s.wait("title GET http://far.test/page HTTP/1.1");
}
