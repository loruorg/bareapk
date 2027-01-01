//! What a page asks of a person or of the app: dialogs, files, passwords, permissions and new windows.

use std::path::PathBuf;

use bareapk_vm::{Env, Global, Kind, Ref, This, Thrown};
use bareapk_web::page::*;
use parking_lot::Mutex;

use super::on_main;
use super::view::{Slot, View, origin_uri};
use crate::java;

const RESULT: &str = "com/android/webview/chromium/JsReceiver";
const LOGIN: &str = "com/android/webview/chromium/HttpAuthHandler";
const TRUST: &str = "com/android/webview/chromium/SslErrorHandler";
const PERMISSION: &str = "com/android/webview/chromium/PermissionRequest";
const POSITION: &str = "com/android/webview/chromium/PositionCallback";
const FILES: &str = "com/android/webview/chromium/FileCallback";
const PARAMS: &str = "com/android/webview/chromium/FileChooserParams";
const FULLSCREEN: &str = "com/android/webview/chromium/CustomViewCallback";

/// An answer that is given once.
struct Once<T: Send + 'static>(Mutex<Option<Reply<T>>>);

impl<T: Send + 'static> Once<T> {
    fn new(reply: Reply<T>) -> Self {
        Self(Mutex::new(Some(reply)))
    }

    fn give(&self, value: T) {
        let reply = self.0.lock().take();
        if let Some(reply) = reply {
            reply(value);
        }
    }
}

pub(super) fn ask(env: &Env, view: &View, question: Question) -> Result<(), Thrown> {
    match question {
        Question::Dialog { kind, url, text, default, reply } => {
            dialog(env, view, kind, &url, &text, &default, reply)
        }
        Question::Files { accept, is_multiple, is_folder, reply } => {
            files(env, view, accept, is_multiple, is_folder, reply)
        }
        Question::Login { host, realm, is_first, reply } => login(env, view, &host, &realm, is_first, reply),
        Question::Certificate { url, problem, der, reply } => {
            certificate(env, view, &url, problem, &der, reply)
        }
        Question::Permission { origin, wants, reply } => permission(env, view, &origin, wants, reply),
        Question::Position { origin, reply } => position(env, view, &origin, reply),
        Question::Window { is_dialog, has_gesture, reply, .. } => {
            window(env, view, is_dialog, has_gesture, reply)
        }
        Question::Resubmit { reply } => resubmit(env, view, reply),
    }
}

/// `alert`, `confirm`, `prompt`: first the app, then a dialog of the platform.
fn dialog(
    env: &Env,
    view: &View,
    kind: DialogKind,
    url: &str,
    text: &str,
    default: &str,
    reply: Reply<Option<String>>,
) -> Result<(), Thrown> {
    type R = This<Once<Option<String>>>;
    Kind::ensure(env, RESULT, || {
        let interface = "android/webkit/JsResult$ResultReceiver";
        Kind::new(RESULT, "java/lang/Object", &[interface]).method(
            "onJsResultComplete",
            |r: &R, env: &Env, result: Ref| {
                let is_yes: bool = env.call(result, "getResult", "()Z", ())?;
                let typed = env.call(result, "getStringResult", "()Ljava/lang/String;", ())?;
                let typed = java::string(env, typed)?.unwrap_or_default();
                r.give(is_yes.then_some(typed));
                Ok::<(), Thrown>(())
            },
        )
    })?;
    let Some(object) = view.java(env) else {
        reply(None);
        return Ok(());
    };
    let receiver = env.new_of_kind(RESULT, "()V", (), Once::new(reply))?;
    let result = env.new_object(
        "android/webkit/JsPromptResult",
        "(Landroid/webkit/JsResult$ResultReceiver;)V",
        (receiver,),
    )?;
    let client = view.get(env, Slot::ChromeClient)?;
    if client.is_null() {
        // Without a client nobody can show a dialog.
        return env.call(result, "cancel", "()V", ());
    }
    // `JsDialogHelper.ALERT` and the others.
    let number = match kind {
        DialogKind::Alert => 1,
        DialogKind::Confirm => 2,
        DialogKind::Prompt => 3,
        DialogKind::BeforeUnload => 4,
    };
    let descriptor =
        "(Landroid/webkit/JsPromptResult;ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V";
    let arguments = (result, number, env.new_string(default)?, env.new_string(text)?, env.new_string(url)?);
    let helper = env.new_object("android/webkit/JsDialogHelper", descriptor, arguments)?;
    let text = "(Landroid/webkit/WebChromeClient;Landroid/webkit/WebView;)Z";
    if env.call::<bool>(helper, "invokeCallback", text, (client, object))? {
        return Ok(());
    }
    let context: Ref = env.call(object, "getContext", "()Landroid/content/Context;", ())?;
    env.call(helper, "showDialog", "(Landroid/content/Context;)V", (context,))
}

/// What a page wants from `<input type=file>`.
struct Wanted {
    accept: Vec<String>,
    is_multiple: bool,
    is_folder: bool,
}

fn files(
    env: &Env,
    view: &View,
    accept: Vec<String>,
    is_multiple: bool,
    is_folder: bool,
    reply: Reply<Option<Vec<PathBuf>>>,
) -> Result<(), Thrown> {
    type C = This<Once<Option<Vec<PathBuf>>>>;
    type P = This<Wanted>;
    let (client, Some(object)) = (view.get(env, Slot::ChromeClient)?, view.java(env)) else {
        reply(None);
        return Ok(());
    };
    if client.is_null() {
        reply(None);
        return Ok(());
    }
    Kind::ensure(env, FILES, || {
        Kind::new(FILES, "java/lang/Object", &["android/webkit/ValueCallback"]).method(
            "onReceiveValue",
            |c: &C, env: &Env, uris: Ref| {
                c.give(if uris.is_null() { None } else { Some(copies(env, uris)?) });
                Ok::<(), Thrown>(())
            },
        )
    })?;
    Kind::ensure(env, PARAMS, || {
        Kind::new(PARAMS, "android/webkit/WebChromeClient$FileChooserParams", &[])
            .method("getMode", |p: &P, _: &Env| match (p.is_folder, p.is_multiple) {
                (true, _) => 2,
                (false, true) => 1,
                (false, false) => 0,
            })
            .method("getAcceptTypes", |p: &P, env: &Env| env.new_string_array(&p.accept))
            .method("isCaptureEnabled", |_: &P, _: &Env| false)
            .method("getTitle", |_: &P, _: &Env| Ref::NULL)
            .method("getFilenameHint", |_: &P, _: &Env| Ref::NULL)
            .method("createIntent", |p: &P, env: &Env| choose_intent(env, p))
    })?;
    let callback = env.new_of_kind(FILES, "()V", (), Once::new(reply))?;
    let params = env.new_of_kind(PARAMS, "()V", (), Wanted { accept, is_multiple, is_folder })?;
    let descriptor = "(Landroid/webkit/WebView;Landroid/webkit/ValueCallback;\
                      Landroid/webkit/WebChromeClient$FileChooserParams;)Z";
    if !env.call::<bool>(client, "onShowFileChooser", descriptor, (object, callback, params))? {
        // The app does not want to, so the page gets nothing.
        env.call::<()>(callback, "onReceiveValue", "(Ljava/lang/Object;)V", (Ref::NULL,))?;
    }
    Ok(())
}

fn choose_intent(env: &Env, wanted: &Wanted) -> Result<Ref, Thrown> {
    const INTENT: &str = "android/content/Intent";
    let action = env.new_string("android.intent.action.GET_CONTENT")?;
    let intent = env.new_object(INTENT, "(Ljava/lang/String;)V", (action,))?;
    let add = |name: &str, value: &str| {
        let text = "(Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, name, text, (env.new_string(value)?,))
    };
    add("addCategory", "android.intent.category.OPENABLE")?;
    let types: Vec<&String> = wanted.accept.iter().filter(|t| t.contains('/')).collect();
    add("setType", if types.len() == 1 { types[0] } else { "*/*" })?;
    if types.len() > 1 {
        let name = env.new_string("android.intent.extra.MIME_TYPES")?;
        let text = "(Ljava/lang/String;[Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", text, (name, env.new_string_array(&types)?))?;
    }
    if wanted.is_multiple {
        let name = env.new_string("android.intent.extra.ALLOW_MULTIPLE")?;
        let text = "(Ljava/lang/String;Z)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", text, (name, true))?;
    }
    Ok(intent)
}

/// Files of the host for the addresses that an app has chosen. What only a provider can read is copied.
fn copies(env: &Env, uris: Ref) -> Result<Vec<PathBuf>, Thrown> {
    let web = super::web(env);
    let folder = super::folder(&web.session.options.profile).join("uploads");
    let mut out = Vec::new();
    for item in env.elements::<Ref>(uris)?.iter() {
        let Some(address) = java::string(env, item)? else { continue };
        let path = address
            .strip_prefix("file://")
            .and_then(|p| String::from_utf8(bareapk_web::url::decode_percent(p.as_bytes())?).ok());
        if let Some(host) = path.as_deref().and_then(|p| env.disk(|os| os.host_path(p))) {
            out.push(host);
            continue;
        }
        let Some((name, body)) = super::requests::read_uri(env, item)? else { continue };
        let file = folder.join(format!("{}-{name}", out.len()));
        let write = || std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, body));
        let is_written = env.blocking(write).is_ok();
        if is_written {
            out.push(file);
        }
    }
    Ok(out)
}

/// `onReceivedHttpAuthRequest`.
fn login(
    env: &Env,
    view: &View,
    host: &str,
    realm: &str,
    is_first: bool,
    reply: Reply<Option<(String, String)>>,
) -> Result<(), Thrown> {
    struct Handler {
        reply: Once<Option<(String, String)>>,
        is_first: bool,
    }
    type H = This<Handler>;
    let (client, Some(object)) = (view.get(env, Slot::Client)?, view.java(env)) else {
        reply(None);
        return Ok(());
    };
    if client.is_null() {
        reply(None);
        return Ok(());
    }
    Kind::ensure(env, LOGIN, || {
        Kind::new(LOGIN, "android/webkit/HttpAuthHandler", &[])
            .method("useHttpAuthUsernamePassword", |h: &H, _: &Env| h.is_first)
            .method("cancel", |h: &H, _: &Env| h.reply.give(None))
            .method("proceed", |h: &H, _: &Env, name: Option<String>, word: Option<String>| {
                h.reply.give(Some((name.unwrap_or_default(), word.unwrap_or_default())));
            })
    })?;
    let handler = env.new_of_kind(LOGIN, "()V", (), Handler { reply: Once::new(reply), is_first })?;
    let descriptor = "(Landroid/webkit/WebView;Landroid/webkit/HttpAuthHandler;\
                      Ljava/lang/String;Ljava/lang/String;)V";
    let arguments = (object, handler, env.new_string(host)?, env.new_string(realm)?);
    env.call(client, "onReceivedHttpAuthRequest", descriptor, arguments)
}

/// `onReceivedSslError`.
fn certificate(
    env: &Env,
    view: &View,
    url: &str,
    problem: CertificateProblem,
    der: &[u8],
    reply: Reply<bool>,
) -> Result<(), Thrown> {
    struct Handler {
        reply: Once<bool>,
        web: std::sync::Arc<super::Web>,
        key: String,
    }
    type H = This<Handler>;
    let key = format!("{} {problem:?}", bareapk_web::url::origin(url));
    if view.web.stores.trusts(&key) {
        reply(true);
        return Ok(());
    }
    let (client, Some(object)) = (view.get(env, Slot::Client)?, view.java(env)) else {
        reply(false);
        return Ok(());
    };
    if client.is_null() {
        reply(false);
        return Ok(());
    }
    Kind::ensure(env, TRUST, || {
        Kind::new(TRUST, "android/webkit/SslErrorHandler", &[])
            .method("proceed", |h: &H, _: &Env| {
                h.web.stores.trust(h.key.clone());
                h.reply.give(true);
            })
            .method("cancel", |h: &H, _: &Env| h.reply.give(false))
    })?;
    let handler = Handler { reply: Once::new(reply), web: view.web.clone(), key };
    let handler = env.new_of_kind(TRUST, "()V", (), handler)?;
    // `SslError.SSL_*`.
    let number = match problem {
        CertificateProblem::NotYetValid => 0,
        CertificateProblem::Expired => 1,
        CertificateProblem::WrongName => 2,
        CertificateProblem::Untrusted => 3,
        CertificateProblem::Invalid => 5,
    };
    let certificate = match der_certificate(env, der) {
        Ok(certificate) => certificate,
        Err(thrown) => {
            // The engine did not say what the certificate is.
            env.catch(thrown);
            let empty = env.new_string("")?;
            let text = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V";
            env.new_object("android/net/http/SslCertificate", text, (empty, empty, empty, empty))?
        }
    };
    let text = "(ILandroid/net/http/SslCertificate;Ljava/lang/String;)V";
    let error =
        env.new_object("android/net/http/SslError", text, (number, certificate, env.new_string(url)?))?;
    let descriptor = "(Landroid/webkit/WebView;Landroid/webkit/SslErrorHandler;Landroid/net/http/SslError;)V";
    env.call(client, "onReceivedSslError", descriptor, (object, handler, error))
}

/// An `SslCertificate`.
pub(super) fn der_certificate(env: &Env, der: &[u8]) -> Result<Ref, Thrown> {
    let bytes: Vec<i8> = der.iter().map(|b| *b as i8).collect();
    let stream = env.new_object("java/io/ByteArrayInputStream", "([B)V", (env.new_array_from(&bytes)?,))?;
    let text = "(Ljava/lang/String;)Ljava/security/cert/CertificateFactory;";
    let kind = env.new_string("X.509")?;
    let factory: Ref =
        env.call_static("java/security/cert/CertificateFactory", "getInstance", text, (kind,))?;
    let text = "(Ljava/io/InputStream;)Ljava/security/cert/Certificate;";
    let certificate: Ref = env.call(factory, "generateCertificate", text, (stream,))?;
    env.new_object(
        "android/net/http/SslCertificate",
        "(Ljava/security/cert/X509Certificate;)V",
        (certificate,),
    )
}

const RESOURCES: [(Capability, &str); 4] = [
    (Capability::Camera, "android.webkit.resource.VIDEO_CAPTURE"),
    (Capability::Microphone, "android.webkit.resource.AUDIO_CAPTURE"),
    (Capability::ProtectedMedia, "android.webkit.resource.PROTECTED_MEDIA_ID"),
    (Capability::Midi, "android.webkit.resource.MIDI_SYSEX"),
];

/// `onPermissionRequest`.
fn permission(
    env: &Env,
    view: &View,
    origin: &str,
    wants: Vec<Capability>,
    reply: Reply<Vec<Capability>>,
) -> Result<(), Thrown> {
    struct Asked {
        origin: String,
        wants: Vec<Capability>,
        reply: Once<Vec<Capability>>,
    }
    type A = This<Asked>;
    let client = view.get(env, Slot::ChromeClient)?;
    if client.is_null() {
        reply(Vec::new());
        return Ok(());
    }
    Kind::ensure(env, PERMISSION, || {
        Kind::new(PERMISSION, "android/webkit/PermissionRequest", &[])
            .method("getOrigin", |a: &A, env: &Env| origin_uri(env, &a.origin))
            .method("getResources", |a: &A, env: &Env| {
                let names = RESOURCES.iter().filter(|(c, _)| a.wants.contains(c)).map(|(_, n)| *n);
                env.new_string_array(&names.collect::<Vec<_>>())
            })
            .method("grant", |a: &A, env: &Env, names: Ref| {
                let mut granted = Vec::new();
                for name in env.elements::<Ref>(names)?.iter() {
                    let name = java::string(env, name)?.unwrap_or_default();
                    granted.extend(RESOURCES.iter().filter(|(_, n)| *n == name).map(|(c, _)| *c));
                }
                a.reply.give(granted);
                Ok::<(), Thrown>(())
            })
            .method("deny", |a: &A, _: &Env| a.reply.give(Vec::new()))
    })?;
    let asked = Asked { origin: origin.to_owned(), wants, reply: Once::new(reply) };
    let request = env.new_of_kind(PERMISSION, "()V", (), asked)?;
    env.call(client, "onPermissionRequest", "(Landroid/webkit/PermissionRequest;)V", (request,))
}

/// `onGeolocationPermissionsShowPrompt`.
fn position(env: &Env, view: &View, origin: &str, reply: Reply<Located>) -> Result<(), Thrown> {
    type C = This<Once<(String, bool, bool)>>;
    if !view.texts().has_geolocation() {
        reply(Located::Refused);
        return Ok(());
    }
    let web = view.web.clone();
    let vm = web.vm();
    let answer = move |is_allowed: bool| {
        if !is_allowed {
            return reply(Located::Refused);
        }
        on_main(&vm, move |env| {
            // An app without the permission has no position to give away.
            reply(match env.ignore(last_position(env)) {
                None => Located::Refused,
                Some(at) => at.map_or(Located::Unknown, Located::At),
            });
            Ok(())
        });
    };
    let name = format!("{}/", origin.trim_end_matches('/'));
    if let Some(is_allowed) = web.stores.position_allowed(&name) {
        answer(is_allowed);
        return Ok(());
    }
    let client = view.get(env, Slot::ChromeClient)?;
    if client.is_null() {
        answer(false);
        return Ok(());
    }
    Kind::ensure(env, POSITION, || {
        let interface = "android/webkit/GeolocationPermissions$Callback";
        Kind::new(POSITION, "java/lang/Object", &[interface]).method(
            "invoke",
            |c: &C, _: &Env, origin: Option<String>, allow: bool, retain: bool| {
                c.give((origin.unwrap_or_default(), allow, retain));
            },
        )
    })?;
    let given: Reply<(String, bool, bool)> = Box::new(move |(origin, allow, retain)| {
        if retain {
            web.stores.allow_position(origin, allow);
        }
        answer(allow);
    });
    let callback = env.new_of_kind(POSITION, "()V", (), Once::new(given))?;
    let descriptor = "(Ljava/lang/String;Landroid/webkit/GeolocationPermissions$Callback;)V";
    env.call(client, "onGeolocationPermissionsShowPrompt", descriptor, (env.new_string(&name)?, callback))
}

/// The last position of the device.
pub(super) fn last_position(env: &Env) -> Result<Option<Location>, Thrown> {
    let context: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentApplication",
        "()Landroid/app/Application;",
        (),
    )?;
    let text = "(Ljava/lang/String;)Ljava/lang/Object;";
    let manager: Ref = env.call(context, "getSystemService", text, (env.new_string("location")?,))?;
    if manager.is_null() {
        return Ok(None);
    }
    for provider in ["fused", "gps", "network"] {
        let text = "(Ljava/lang/String;)Landroid/location/Location;";
        let place: Ref = env.call(manager, "getLastKnownLocation", text, (env.new_string(provider)?,))?;
        if !place.is_null() {
            let flag = |name: &str| env.call::<bool>(place, name, "()Z", ());
            let exact = |name: &str| env.call::<f64>(place, name, "()D", ());
            let number = |name: &str| env.call::<f32>(place, name, "()F", ()).map(f64::from);
            let known = |has: &str, name: &str| if flag(has)? { number(name).map(Some) } else { Ok(None) };
            return Ok(Some(Location {
                latitude: exact("getLatitude")?,
                longitude: exact("getLongitude")?,
                accuracy: number("getAccuracy")?,
                altitude: if flag("hasAltitude")? { Some(exact("getAltitude")?) } else { None },
                altitude_accuracy: known("hasVerticalAccuracy", "getVerticalAccuracyMeters")?,
                heading: known("hasBearing", "getBearing")?,
                speed: known("hasSpeed", "getSpeed")?,
            }));
        }
    }
    Ok(None)
}

/// `onFormResubmission`: the app sends one of two messages, and without a client nothing is sent again.
fn resubmit(env: &Env, view: &View, reply: Reply<bool>) -> Result<(), Thrown> {
    let (client, Some(object)) = (view.get(env, Slot::Client)?, view.java(env)) else {
        reply(false);
        return Ok(());
    };
    if client.is_null() {
        reply(false);
        return Ok(());
    }
    let once = std::sync::Arc::new(Once::new(reply));
    let handler = env.new_object("android/os/Handler", "()V", ())?;
    let message = |is_sent: bool| {
        let once = once.clone();
        let task = super::messages::task(env, move |_| {
            once.give(is_sent);
            Ok(())
        })?;
        let text = "(Landroid/os/Handler;Ljava/lang/Runnable;)Landroid/os/Message;";
        env.call_static::<Ref>("android/os/Message", "obtain", text, (handler, task))
    };
    let descriptor = "(Landroid/webkit/WebView;Landroid/os/Message;Landroid/os/Message;)V";
    env.call(client, "onFormResubmission", descriptor, (object, message(false)?, message(true)?))
}

/// `onCreateWindow`: the app puts a view for the window into a message.
fn window(
    env: &Env,
    view: &View,
    is_dialog: bool,
    has_gesture: bool,
    reply: Reply<Option<std::sync::Arc<dyn Page>>>,
) -> Result<(), Thrown> {
    const TARGET: &str = "com/android/webview/chromium/WindowReceiver";
    type T = This<(Once<Option<std::sync::Arc<dyn Page>>>, Global)>;
    let (client, Some(object)) = (view.get(env, Slot::ChromeClient)?, view.java(env)) else {
        reply(None);
        return Ok(());
    };
    if client.is_null() {
        reply(None);
        return Ok(());
    }
    Kind::ensure(env, TARGET, || {
        Kind::new(TARGET, "java/lang/Object", &["android/os/Handler$Callback"]).method(
            "handleMessage",
            |t: &T, env: &Env, _: Ref| {
                let text = "()Landroid/webkit/WebView;";
                let made: Ref = env.call(t.1.get(env), "getWebView", text, ())?;
                let page = if made.is_null() { None } else { page_of(env, made)? };
                t.0.give(page);
                Ok::<bool, Thrown>(true)
            },
        )
    })?;
    let transport =
        env.new_object("android/webkit/WebView$WebViewTransport", "(Landroid/webkit/WebView;)V", (object,))?;
    let target = env.new_of_kind(TARGET, "()V", (), (Once::new(reply), env.global(transport)))?;
    let handler = env.new_object("android/os/Handler", "(Landroid/os/Handler$Callback;)V", (target,))?;
    let text = "(ILjava/lang/Object;)Landroid/os/Message;";
    let message: Ref = env.call(handler, "obtainMessage", text, (0, transport))?;
    let descriptor = "(Landroid/webkit/WebView;ZZLandroid/os/Message;)Z";
    if !env.call::<bool>(client, "onCreateWindow", descriptor, (object, is_dialog, has_gesture, message))? {
        // The message without a view means that there is no window.
        env.call::<bool>(target, "handleMessage", "(Landroid/os/Message;)Z", (message,))?;
    }
    Ok(())
}

/// The page of a `WebView` of the app.
fn page_of(env: &Env, object: Ref) -> Result<Option<std::sync::Arc<dyn Page>>, Thrown> {
    let provider: Ref = env.field(object, "mProvider")?;
    let view = env.value_of::<std::sync::Arc<View>>(provider)?;
    Ok(view.map(|v| v.page().clone()))
}

/// `onConsoleMessage`. What the app does not take goes to the log.
pub(super) fn console(
    env: &Env,
    view: &View,
    level: ConsoleLevel,
    text: &str,
    source: &str,
    line: u32,
) -> Result<(), Thrown> {
    let client = view.get(env, Slot::ChromeClient)?;
    if !client.is_null() {
        let name = match level {
            ConsoleLevel::Tip => "TIP",
            ConsoleLevel::Log => "LOG",
            ConsoleLevel::Warning => "WARNING",
            ConsoleLevel::Error => "ERROR",
            ConsoleLevel::Debug => "DEBUG",
        };
        let level: Ref = env.static_field("android/webkit/ConsoleMessage$MessageLevel", name)?;
        let descriptor =
            "(Ljava/lang/String;Ljava/lang/String;ILandroid/webkit/ConsoleMessage$MessageLevel;)V";
        let arguments = (env.new_string(text)?, env.new_string(source)?, line as i32, level);
        let message = env.new_object("android/webkit/ConsoleMessage", descriptor, arguments)?;
        if env.call::<bool>(client, "onConsoleMessage", "(Landroid/webkit/ConsoleMessage;)Z", (message,))? {
            return Ok(());
        }
    }
    let line = format!("[INFO:CONSOLE({line})] \"{text}\", source: {source} ({line})");
    view.web.session.log.write(0, bareapk_control::LogLevel::Info, "chromium".into(), line);
    Ok(())
}

/// Whether an app shows elements on the whole screen: it has both methods for it. In all others a page never gets it.
fn knows_fullscreen(env: &Env, client: Ref) -> Result<bool, Thrown> {
    let class = env.class_of(client);
    let has = |name: &str, text: &str| {
        env.method(class, name, text).map(|method| method.class().name() != "android/webkit/WebChromeClient")
    };
    let show = "(Landroid/view/View;Landroid/webkit/WebChromeClient$CustomViewCallback;)V";
    Ok(has("onShowCustomView", show)? && has("onHideCustomView", "()V")?)
}

/// An element wants the whole screen, or gives it back.
pub(super) fn fullscreen(env: &Env, view: &View, on: bool) -> Result<(), Thrown> {
    type C = This<std::sync::Weak<View>>;
    let (client, Some(object)) = (view.get(env, Slot::ChromeClient)?, view.java(env)) else { return Ok(()) };
    if client.is_null() || !knows_fullscreen(env, client)? {
        if on {
            view.page().exit_fullscreen();
        }
        return Ok(());
    }
    if !on {
        let was = view.get(env, Slot::Fullscreen)?;
        super::screen::leave(env, view)?;
        return if was.is_null() { Ok(()) } else { env.call(client, "onHideCustomView", "()V", ()) };
    }
    Kind::ensure(env, FULLSCREEN, || {
        let interface = "android/webkit/WebChromeClient$CustomViewCallback";
        Kind::new(FULLSCREEN, "java/lang/Object", &[interface]).method(
            "onCustomViewHidden",
            |c: &C, _: &Env| {
                if let Some(view) = c.upgrade() {
                    view.page().exit_fullscreen();
                }
            },
        )
    })?;
    let context: Ref = env.call(object, "getContext", "()Landroid/content/Context;", ())?;
    let frame = super::screen::create(env, view, context)?;
    view.set(env, Slot::Fullscreen, frame)?;
    let callback = env.new_of_kind(FULLSCREEN, "()V", (), view.weak())?;
    let descriptor = "(Landroid/view/View;Landroid/webkit/WebChromeClient$CustomViewCallback;)V";
    env.call(client, "onShowCustomView", descriptor, (frame, callback))
}

/// `onRenderProcessGone`. An app that does not take care of it ends, as on a phone.
pub(super) fn gone(env: &Env, view: &View, crashed: bool) -> Result<(), Thrown> {
    const DETAIL: &str = "com/android/webview/chromium/RenderProcessGoneDetail";
    if !crashed {
        // There is no browser. The view stays empty, and the note in the log says why.
        return super::delegate::redraw(view, env);
    }
    let (client, Some(object)) = (view.get(env, Slot::Client)?, view.java(env)) else { return Ok(()) };
    if client.is_null() {
        return Ok(());
    }
    Kind::ensure(env, DETAIL, || {
        Kind::new(DETAIL, "android/webkit/RenderProcessGoneDetail", &[])
            .method("didCrash", |c: &This<bool>, _: &Env| **c)
            .method("rendererPriorityAtExit", |_: &This<bool>, _: &Env| 2)
    })?;
    let detail = env.new_of_kind(DETAIL, "()V", (), crashed)?;
    let descriptor = "(Landroid/webkit/WebView;Landroid/webkit/RenderProcessGoneDetail;)Z";
    if !env.call::<bool>(client, "onRenderProcessGone", descriptor, (object, detail))? {
        // The next load starts a new browser, so the app can go on, which a phone cannot offer.
        env.vm().note_missing("WebViewClient.onRenderProcessGone returned false");
    }
    Ok(())
}

/// `showFindDialog`. It marks the words, but there is no bar to go from one to the next.
pub(super) fn find_dialog(view: &View, text: Option<String>) -> bool {
    let Some(text) = text.filter(|t| !t.is_empty()) else { return false };
    view.page().find(text);
    true
}
