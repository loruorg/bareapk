//! Requests of pages: what an app answers itself, files and assets of the app, and what went wrong.

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use bareapk_web::page::{Decision, Headers, LoadError, Request, Response};
use bareapk_web::url;

use super::view::{Slot, V, View, read_map};
use super::{on_main, uri};
use crate::java;

const REQUEST: &str = "com/bareapk/web/Request";
const ERROR: &str = "com/bareapk/web/Error";
const CLIENT: &str = "android/webkit/WebViewClient";

/// `WebResourceRequest`.
pub(super) fn request(env: &Env, request: &Request) -> Result<Ref, Thrown> {
    type R = This<Request>;
    Kind::ensure(env, REQUEST, || {
        Kind::new(REQUEST, "java/lang/Object", &["android/webkit/WebResourceRequest"])
            .method("getUrl", |r: &R, env: &Env| uri(env, &r.url))
            .method("isForMainFrame", |r: &R, _: &Env| r.is_main_frame)
            .method("isRedirect", |r: &R, _: &Env| r.is_redirect)
            .method("hasGesture", |r: &R, _: &Env| r.has_gesture)
            .method("getMethod", |r: &R, _: &Env| r.method.clone())
            .method("getRequestHeaders", |r: &R, env: &Env| headers(env, &r.headers))
    })?;
    env.new_of_kind(REQUEST, "()V", (), request.clone())
}

fn headers(env: &Env, headers: &Headers) -> Result<Ref, Thrown> {
    let map = env.new_object("java/util/HashMap", "()V", ())?;
    for (name, value) in headers {
        let pair = (env.new_string(name)?, env.new_string(value)?);
        env.call::<Ref>(map, "put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", pair)?;
    }
    Ok(map)
}

/// `WebResourceResponse` for something that came from the network. It has no content.
pub(super) fn response(env: &Env, response: &Response) -> Result<Ref, Thrown> {
    let mime = java::text(env, response.mime.as_deref())?;
    let encoding = java::text(env, response.encoding.as_deref())?;
    // Newer versions of HTTP have no text here, and Android puts one in.
    let reason = if response.reason.is_empty() { "Unknown" } else { &response.reason };
    let arguments = (
        true,
        mime,
        encoding,
        i32::from(response.status),
        env.new_string(reason)?,
        headers(env, &response.headers)?,
        Ref::NULL,
    );
    let descriptor =
        "(ZLjava/lang/String;Ljava/lang/String;ILjava/lang/String;Ljava/util/Map;Ljava/io/InputStream;)V";
    env.new_object("android/webkit/WebResourceResponse", descriptor, arguments)
}

/// `BitmapFactory.decodeByteArray`.
pub(super) fn bitmap(env: &Env, file: &[u8]) -> Result<Ref, Thrown> {
    let bytes: Vec<i8> = file.iter().map(|b| *b as i8).collect();
    let array = env.new_array_from(&bytes)?;
    let text = "([BII)Landroid/graphics/Bitmap;";
    env.call_static("android/graphics/BitmapFactory", "decodeByteArray", text, (array, 0, bytes.len() as i32))
}

/// Whether the app wants to handle an address itself. An app without a client leaves links to other apps.
pub(super) fn takes_over(env: &Env, view: &View, wanted: &Request) -> Result<bool, Thrown> {
    let Some(object) = view.java(env) else { return Ok(true) };
    let client = view.get(env, Slot::Client)?;
    if !client.is_null() {
        let descriptor = "(Landroid/webkit/WebView;Landroid/webkit/WebResourceRequest;)Z";
        return env.call(client, "shouldOverrideUrlLoading", descriptor, (object, request(env, wanted)?));
    }
    if wanted.url.starts_with("about:") || !wanted.has_gesture && !wanted.is_redirect {
        return Ok(false);
    }
    match open_elsewhere(env, object, &wanted.url) {
        Ok(()) => Ok(true),
        Err(thrown) => {
            // No app takes this address, or it is none.
            env.catch(thrown);
            Ok(false)
        }
    }
}

fn open_elsewhere(env: &Env, view: Ref, url: &str) -> Result<(), Thrown> {
    /// `Intent.URI_INTENT_SCHEME` and `FLAG_ACTIVITY_NEW_TASK`.
    const INTENT_SCHEME: i32 = 1;
    const NEW_TASK: i32 = 0x1000_0000;
    let text = "(Ljava/lang/String;I)Landroid/content/Intent;";
    let intent: Ref =
        env.call_static("android/content/Intent", "parseUri", text, (env.new_string(url)?, INTENT_SCHEME))?;
    let category = env.new_string("android.intent.category.BROWSABLE")?;
    env.call::<Ref>(intent, "addCategory", "(Ljava/lang/String;)Landroid/content/Intent;", (category,))?;
    // A page must not choose a part of an app by its name.
    let null = Ref::NULL;
    let text = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "setComponent", text, (null,))?;
    env.call::<()>(intent, "setSelector", "(Landroid/content/Intent;)V", (null,))?;
    let context: Ref = env.call(view, "getContext", "()Landroid/content/Context;", ())?;
    if !env.is_instance(context, env.find_class("android/app/Activity")?) {
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (NEW_TASK,))?;
    }
    env.call(context, "startActivity", "(Landroid/content/Intent;)V", (intent,))
}

/// Answers a request on the thread for requests, as a phone does it.
pub(super) fn load(env: &Env, view: &View, wanted: &Request) -> Decision {
    match answer(env, view, wanted) {
        Ok(decision) => decision,
        Err(thrown) => {
            crash(env, thrown);
            Decision::Fail(LoadError::Unknown)
        }
    }
}

/// Answers a request of a service worker with `ServiceWorkerClient`.
pub(super) fn load_for_service(env: &Env, client: Ref, wanted: &Request) -> Decision {
    let answer = (|| {
        let descriptor = "(Landroid/webkit/WebResourceRequest;)Landroid/webkit/WebResourceResponse;";
        let own: Ref = env.call(client, "shouldInterceptRequest", descriptor, (request(env, wanted)?,))?;
        if own.is_null() { Ok(Decision::Continue) } else { read_response(env, own).map(Decision::Respond) }
    })();
    answer.unwrap_or_else(|thrown| {
        crash(env, thrown);
        Decision::Fail(LoadError::Unknown)
    })
}

/// An exception that nobody has caught ends the app, on this thread too.
pub(super) fn crash(env: &Env, thrown: Thrown) {
    let exception = env.catch(thrown);
    let handled = (|| {
        let thread: Ref = env.call_static("java/lang/Thread", "currentThread", "()Ljava/lang/Thread;", ())?;
        env.call(thread, "dispatchUncaughtException", "(Ljava/lang/Throwable;)V", (exception,))
    })();
    env.ignore::<()>(handled);
}

/// Whether the client of the app has code of its own for requests.
fn intercepts(env: &Env, client: Ref) -> Result<bool, Thrown> {
    const NAME: &str = "shouldInterceptRequest";
    let class = env.class_of(client);
    for last in ["Landroid/webkit/WebResourceRequest;", "Ljava/lang/String;"] {
        let descriptor = format!("(Landroid/webkit/WebView;{last})Landroid/webkit/WebResourceResponse;");
        if env.method(class, NAME, &descriptor)?.class().name().replace('.', "/") != CLIENT {
            return Ok(true);
        }
    }
    Ok(false)
}

fn answer(env: &Env, view: &View, wanted: &Request) -> Result<Decision, Thrown> {
    let Some(object) = view.java(env) else { return Ok(Decision::Fail(LoadError::Aborted)) };
    let client = view.get(env, Slot::Client)?;
    if !client.is_null() && intercepts(env, client)? {
        let descriptor = "(Landroid/webkit/WebView;Landroid/webkit/WebResourceRequest;)\
                          Landroid/webkit/WebResourceResponse;";
        let own: Ref =
            env.call(client, "shouldInterceptRequest", descriptor, (object, request(env, wanted)?))?;
        if !own.is_null() {
            return Ok(Decision::Respond(read_response(env, own)?));
        }
    }
    let kind = url::scheme(&wanted.url).unwrap_or_default();
    let values = view.values();
    let found = match kind.as_str() {
        "file" => file(env, object, &wanted.url, values.file_access)?,
        "content" if values.content_access => content(env, object, &wanted.url)?,
        "content" => None,
        "http" if !allows_cleartext(env, &wanted.url)? => {
            return Ok(Decision::Fail(LoadError::Cleartext));
        }
        _ => return Ok(Decision::Continue),
    };
    Ok(found.map_or(Decision::Fail(LoadError::FileNotFound), Decision::Respond))
}

/// What the network security configuration of the app says about connections without encryption.
fn allows_cleartext(env: &Env, url: &str) -> Result<bool, Thrown> {
    const POLICY: &str = "android/security/NetworkSecurityPolicy";
    let Some((host, _)) = url::host_and_port(url) else { return Ok(true) };
    let policy: Ref =
        env.call_static(POLICY, "getInstance", "()Landroid/security/NetworkSecurityPolicy;", ())?;
    let host = env.new_string(host.trim_matches(['[', ']']))?;
    env.call(policy, "isCleartextTrafficPermitted", "(Ljava/lang/String;)Z", (host,))
}

fn read_response(env: &Env, own: Ref) -> Result<Response, Thrown> {
    let text = |name: &str| java::string(env, env.call(own, name, "()Ljava/lang/String;", ())?);
    let data: Ref = env.call(own, "getData", "()Ljava/io/InputStream;", ())?;
    let status: i32 = env.call(own, "getStatusCode", "()I", ())?;
    let has_data = !data.is_null();
    let body = if has_data { read_stream(env, data)? } else { Some(Vec::new()) };
    Ok(Response {
        status: match status {
            // An app that names no status has found something, or it has nothing to give.
            0 if has_data => 200,
            0 => 404,
            named => u16::try_from(named).unwrap_or(200).max(100),
        },
        reason: text("getReasonPhrase")?
            .unwrap_or_else(|| if status == 0 && !has_data { "Not Found" } else { "OK" }.into()),
        mime: text("getMimeType")?.filter(|m| !m.is_empty()),
        encoding: text("getEncoding")?,
        headers: read_map(env, env.call(own, "getResponseHeaders", "()Ljava/util/Map;", ())?)?,
        body: body.unwrap_or_default(),
    })
}

/// Everything in an `InputStream`, or None after an error in it.
fn read_stream(env: &Env, stream: Ref) -> Result<Option<Vec<u8>>, Thrown> {
    const SIZE: usize = 64 << 10;
    let mut out = Vec::new();
    let part = env.new_array::<i8>(SIZE)?;
    let result = loop {
        match env.call::<i32>(stream, "read", "([B)I", (part,)) {
            Ok(count) if count < 0 => break Some(out),
            Ok(count) => {
                let bytes = env.elements::<i8>(part)?;
                let mut read = vec![0i8; count as usize];
                bytes.read(0, &mut read);
                out.extend(read.into_iter().map(|b| b as u8));
            }
            Err(thrown) => {
                env.catch(thrown);
                break None;
            }
        }
    };
    if let Err(thrown) = env.call::<()>(stream, "close", "()V", ()) {
        env.catch(thrown);
    }
    Ok(result)
}

/// Runs code that opens something. An exception means that it is not there.
fn try_open(env: &Env, open: impl FnOnce() -> Result<Ref, Thrown>) -> Result<Option<Vec<u8>>, Thrown> {
    match open() {
        Ok(Ref::NULL) => Ok(None),
        Ok(stream) => read_stream(env, stream),
        Err(thrown) => {
            let why = env.describe(env.catch(thrown));
            let text = format!("Unable to open a file of a page: {}", why.lines().next().unwrap_or_default());
            let log = &crate::session::session(env).log;
            log.write(0, bareapk_control::LogLevel::Error, "AndroidProtocolHandler".into(), text);
            Ok(None)
        }
    }
}

/// `file:` addresses: assets and resources of the app, and files if the app allows them.
fn file(env: &Env, view: Ref, address: &str, allows_files: bool) -> Result<Option<Response>, Thrown> {
    let path = url::split_fragment(address).0;
    let path = path.split('?').next().unwrap_or_default();
    let path = path.trim_start_matches("file:").trim_start_matches("//");
    let path = url::decode_percent(path.as_bytes()).and_then(|p| String::from_utf8(p).ok());
    let Some(path) = path else { return Ok(None) };
    let context: Ref = env.call(view, "getContext", "()Landroid/content/Context;", ())?;
    let body = if let Some(name) = path.strip_prefix("/android_asset/") {
        let name = name.trim_start_matches('/');
        try_open(env, || {
            let text = "()Landroid/content/res/AssetManager;";
            let assets: Ref = env.call(context, "getAssets", text, ())?;
            env.call(assets, "open", "(Ljava/lang/String;)Ljava/io/InputStream;", (env.new_string(name)?,))
        })?
    } else if let Some(name) = path.strip_prefix("/android_res/") {
        let Some((kind, file)) = name.split_once('/') else { return Ok(None) };
        let entry = file.split('.').next().unwrap_or_default();
        try_open(env, || {
            let text = "()Landroid/content/res/Resources;";
            let resources: Ref = env.call(context, "getResources", text, ())?;
            let package: Ref = env.call(context, "getPackageName", "()Ljava/lang/String;", ())?;
            let text = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I";
            let names = (env.new_string(entry)?, env.new_string(kind)?, package);
            let id: i32 = env.call(resources, "getIdentifier", text, names)?;
            env.call(resources, "openRawResource", "(I)Ljava/io/InputStream;", (id,))
        })?
    } else if allows_files {
        env.disk(|os| crate::files::read(os, &path)).ok()
    } else {
        None
    };
    let Some(body) = body else { return Ok(None) };
    let mime = mime_of(env, &path)?;
    Ok(Some(found(mime, body)))
}

fn found(mime: Option<String>, body: Vec<u8>) -> Response {
    // Pages from files can use other files of theirs also in ways that need permission between origins.
    let headers = vec![("Access-Control-Allow-Origin".to_owned(), "*".to_owned())];
    Response { status: 200, reason: "OK".into(), headers, mime, encoding: None, body }
}

/// The type of a file by its name.
fn mime_of(env: &Env, path: &str) -> Result<Option<String>, Thrown> {
    let name = path.rsplit('/').next().unwrap_or_default();
    let Some((_, end)) = name.rsplit_once('.') else { return Ok(None) };
    let end = end.to_ascii_lowercase();
    // The table of the platform lacks some, and a page only takes scripts and styles with the right type.
    let known = match end.as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "xhtml" => "application/xhtml+xml",
        "txt" => "text/plain",
        _ => {
            const TYPES: &str = "android/webkit/MimeTypeMap";
            let map: Ref = env.call_static(TYPES, "getSingleton", "()Landroid/webkit/MimeTypeMap;", ())?;
            let text = "(Ljava/lang/String;)Ljava/lang/String;";
            let mime = env.call(map, "getMimeTypeFromExtension", text, (env.new_string(&end)?,))?;
            return java::string(env, mime);
        }
    };
    Ok(Some(known.to_owned()))
}

/// `content:` addresses, from the provider that has them.
fn content(env: &Env, view: Ref, address: &str) -> Result<Option<Response>, Thrown> {
    let address = uri(env, address)?;
    let context: Ref = env.call(view, "getContext", "()Landroid/content/Context;", ())?;
    let resolver: Ref = env.call(context, "getContentResolver", "()Landroid/content/ContentResolver;", ())?;
    let body = try_open(env, || {
        env.call(resolver, "openInputStream", "(Landroid/net/Uri;)Ljava/io/InputStream;", (address,))
    })?;
    let Some(body) = body else { return Ok(None) };
    let mime: Ref = env.call(resolver, "getType", "(Landroid/net/Uri;)Ljava/lang/String;", (address,))?;
    Ok(Some(found(java::string(env, mime)?, body)))
}

/// Name and content of a file that a provider has.
pub(super) fn read_uri(env: &Env, address: Ref) -> Result<Option<(String, Vec<u8>)>, Thrown> {
    let context: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentApplication",
        "()Landroid/app/Application;",
        (),
    )?;
    let resolver: Ref = env.call(context, "getContentResolver", "()Landroid/content/ContentResolver;", ())?;
    let body = try_open(env, || {
        env.call(resolver, "openInputStream", "(Landroid/net/Uri;)Ljava/io/InputStream;", (address,))
    })?;
    let last: Ref = env.call(address, "getLastPathSegment", "()Ljava/lang/String;", ())?;
    let name = java::string(env, last)?.unwrap_or_else(|| "file".into());
    let name: String = name.chars().map(|c| if c.is_alphanumeric() || c == '.' { c } else { '_' }).collect();
    Ok(body.map(|body| (name, body)))
}

/// `WebViewClient.ERROR_*`.
fn code_of(error: LoadError) -> i32 {
    match error {
        LoadError::NameNotResolved | LoadError::Offline => -2,
        LoadError::Connect => -6,
        LoadError::Io => -7,
        LoadError::Timeout => -8,
        LoadError::TooManyRedirects => -9,
        LoadError::UnsupportedScheme => -10,
        LoadError::Certificate => -11,
        LoadError::BadUrl => -12,
        LoadError::FileNotFound => -14,
        LoadError::Unknown | LoadError::Blocked | LoadError::Cleartext | LoadError::Aborted => -1,
    }
}

/// `onReceivedError`.
pub(super) fn failed(
    env: &Env,
    view: &View,
    wanted: &Request,
    error: LoadError,
    text: &str,
) -> Result<(), Thrown> {
    type E = This<(i32, String)>;
    let (client, Some(object)) = (view.get(env, Slot::Client)?, view.java(env)) else { return Ok(()) };
    if client.is_null() {
        return Ok(());
    }
    Kind::ensure(env, ERROR, || {
        Kind::new(ERROR, "android/webkit/WebResourceError", &[])
            .method("getErrorCode", |e: &E, _: &Env| e.0)
            .method("getDescription", |e: &E, env: &Env| env.new_string(&e.1))
    })?;
    let error = env.new_of_kind(ERROR, "()V", (), (code_of(error), text.to_owned()))?;
    let descriptor = "(Landroid/webkit/WebView;Landroid/webkit/WebResourceRequest;\
                      Landroid/webkit/WebResourceError;)V";
    env.call(client, "onReceivedError", descriptor, (object, request(env, wanted)?, error))
}

/// `WebView.postVisualStateCallback`.
pub(super) fn when_drawn(view: &V, env: &Env, id: i64, callback: Ref) {
    if callback.is_null() {
        return;
    }
    let callback = env.global(callback);
    let vm = view.web.vm();
    view.page().when_drawn(Box::new(move |()| {
        on_main(&vm, move |env| env.call(callback.get(env), "onComplete", "(J)V", (id,)));
    }));
}
