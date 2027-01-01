//! What a page reports, for `WebViewClient`, `WebChromeClient` and the other listeners of an app.

use std::sync::Weak;

use bareapk_vm::{Env, Kind, Ref, This, Thrown, Vm};
use bareapk_web::page::*;

use super::view::{Slot, View};
use super::{delegate, editing, keys, messages, objects, on_main, questions, requests};

/// Hears a page for a view. Everything goes to the main thread in its order.
pub(super) struct Ear {
    view: Weak<View>,
    vm: Weak<Vm>,
}

impl Ear {
    pub fn new(view: &View) -> Self {
        Self { view: view.weak(), vm: view.web.vm() }
    }

    fn on_main(&self, work: impl FnOnce(&Env, &View) -> Result<(), Thrown> + Send + 'static) {
        let view = self.view.clone();
        on_main(&self.vm, move |env| match view.upgrade() {
            Some(view) if !view.is_destroyed.load(std::sync::atomic::Ordering::Relaxed) => work(env, &view),
            _ => Ok(()),
        });
    }
}

impl Client for Ear {
    fn redraw(&self) {
        self.on_main(|env, view| delegate::redraw(view, env));
    }

    fn event(&self, event: Event) {
        self.on_main(move |env, view| happened(env, view, event));
    }

    fn ask(&self, question: Question) {
        self.on_main(move |env, view| questions::ask(env, view, question));
    }

    fn takes_over(&self, request: Request, reply: Reply<bool>) {
        self.on_main(move |env, view| {
            let taken = requests::takes_over(env, view, &request);
            // The page must not wait for ever when the app throws.
            reply(*taken.as_ref().unwrap_or(&true));
            taken.map(|_| ())
        });
    }

    fn load(&self, request: Request, reply: Reply<Decision>) {
        let Some(view) = self.view.upgrade() else { return reply(Decision::Fail(LoadError::Aborted)) };
        let web = view.web.clone();
        web.requests.run(move |env| reply(requests::load(env, &view, &request)));
    }

    fn call(&self, call: ObjectCall, reply: Reply<Result<ScriptValue, String>>) {
        let Some(view) = self.view.upgrade() else { return reply(Ok(ScriptValue::Undefined)) };
        let web = view.web.clone();
        // Without the thread there is no object either.
        let Some(bridge) = web.bridge.get() else { return reply(Ok(ScriptValue::Undefined)) };
        bridge.post(move |env| {
            reply(objects::call(env, &view, call));
            Ok(())
        });
    }

    fn message(&self, port: u64, message: Message) {
        self.on_main(move |env, view| messages::received(env, view, port, message));
    }
}

/// Calls a method of a listener of the app, if there is one. `W` stands for the view in the descriptor.
fn tell(
    env: &Env,
    view: &View,
    slot: Slot,
    name: &str,
    parameters: &str,
    arguments: impl FnOnce(Ref) -> Result<Vec<Ref>, Thrown>,
) -> Result<(), Thrown> {
    let (listener, Some(object)) = (view.get(env, slot)?, view.java(env)) else { return Ok(()) };
    if listener.is_null() {
        return Ok(());
    }
    let arguments = arguments(object)?;
    env.call(listener, name, &format!("(Landroid/webkit/WebView;{parameters})V"), &arguments[..])
}

const TEXT: &str = "Ljava/lang/String;";

fn happened(env: &Env, view: &View, event: Event) -> Result<(), Thrown> {
    let text = |value: &str| env.new_string(value);
    match event {
        Event::Started { url } => {
            {
                let mut known = view.known.lock();
                (known.url, known.title, known.touch_icon) = (Some(url.clone()), None, None);
                known.wanted = None;
                (known.is_loading, known.progress) = (true, known.progress.min(99));
            }
            view.set(env, Slot::Icon, Ref::NULL)?;
            let parameters = format!("{TEXT}Landroid/graphics/Bitmap;");
            tell(env, view, Slot::Client, "onPageStarted", &parameters, |v| {
                Ok(vec![v, text(&url)?, Ref::NULL])
            })
        }
        Event::Visited { url, is_reload } => {
            view.known.lock().url = Some(url.clone());
            let (client, Some(object)) = (view.get(env, Slot::Client)?, view.java(env)) else {
                return Ok(());
            };
            if client.is_null() {
                return Ok(());
            }
            let descriptor = "(Landroid/webkit/WebView;Ljava/lang/String;Z)V";
            env.call(client, "doUpdateVisitedHistory", descriptor, (object, text(&url)?, is_reload))
        }
        Event::Visible { url } => {
            tell(env, view, Slot::Client, "onPageCommitVisible", TEXT, |v| Ok(vec![v, text(&url)?]))
        }
        Event::Finished { url } => {
            {
                let mut known = view.known.lock();
                known.is_loading = false;
                // The end of a load that brought nothing.
                known.wanted.take_if(|wanted| *wanted == url);
            }
            tell(env, view, Slot::Client, "onPageFinished", TEXT, |v| Ok(vec![v, text(&url)?]))
        }
        Event::Progress(percent) => {
            view.known.lock().progress = i32::from(percent);
            let (client, Some(object)) = (view.get(env, Slot::ChromeClient)?, view.java(env)) else {
                return Ok(());
            };
            if client.is_null() {
                return Ok(());
            }
            env.call(
                client,
                "onProgressChanged",
                "(Landroid/webkit/WebView;I)V",
                (object, i32::from(percent)),
            )
        }
        Event::Title(title) => {
            {
                let mut known = view.known.lock();
                known.title = Some(title.clone());
                let current = known.current;
                if let Some(entry) = known.entries.get_mut(current) {
                    entry.title.clone_from(&title);
                }
            }
            tell(env, view, Slot::ChromeClient, "onReceivedTitle", TEXT, |v| Ok(vec![v, text(&title)?]))
        }
        Event::Icon(file) => {
            let bitmap = requests::bitmap(env, &file)?;
            view.set(env, Slot::Icon, bitmap)?;
            tell(env, view, Slot::ChromeClient, "onReceivedIcon", "Landroid/graphics/Bitmap;", |v| {
                Ok(vec![v, bitmap])
            })
        }
        Event::TouchIcon { url, is_precomposed } => {
            view.known.lock().touch_icon = Some(url.clone());
            let (client, Some(object)) = (view.get(env, Slot::ChromeClient)?, view.java(env)) else {
                return Ok(());
            };
            if client.is_null() {
                return Ok(());
            }
            let descriptor = "(Landroid/webkit/WebView;Ljava/lang/String;Z)V";
            env.call(client, "onReceivedTouchIconUrl", descriptor, (object, text(&url)?, is_precomposed))
        }
        Event::History { entries, current } => {
            let mut known = view.known.lock();
            (known.entries, known.current) = (entries, current);
            if known.is_clearing {
                known.keep_current();
            }
            Ok(())
        }
        Event::Resource { url } => {
            tell(env, view, Slot::Client, "onLoadResource", TEXT, |v| Ok(vec![v, text(&url)?]))
        }
        Event::Error { request, error, text } => requests::failed(env, view, &request, error, &text),
        Event::HttpError { request, response } => {
            let (request, response) =
                (requests::request(env, &request)?, requests::response(env, &response)?);
            let parameters = "Landroid/webkit/WebResourceRequest;Landroid/webkit/WebResourceResponse;";
            tell(env, view, Slot::Client, "onReceivedHttpError", parameters, |v| {
                Ok(vec![v, request, response])
            })
        }
        Event::Console { level, text, source, line } => {
            questions::console(env, view, level, &text, &source, line)
        }
        Event::Scrolled { x, y } => delegate::page_scrolled(view, env, x, y),
        Event::ContentSize { width, height } => {
            let (is_new, wraps) = {
                let mut known = view.known.lock();
                let is_new = std::mem::replace(&mut known.content, (width, height)) != (width, height);
                (is_new, known.has_wrapped_height)
            };
            if is_new
                && wraps
                && let Some(object) = view.java(env)
            {
                env.call::<()>(object, "requestLayout", "()V", ())?;
            }
            // The first size of a document is also the moment of its first picture.
            new_picture(env, view)
        }
        Event::ZoomRange(least, most) => {
            view.known.lock().zoom_range = Some((least, most));
            Ok(())
        }
        Event::Scale(scale) => {
            let old = {
                let mut known = view.known.lock();
                known.next_scale = None;
                std::mem::replace(&mut known.scale, scale)
            };
            let (client, Some(object)) = (view.get(env, Slot::Client)?, view.java(env)) else {
                return Ok(());
            };
            if client.is_null() || (old - scale).abs() < 0.001 || old == 1.0 {
                return Ok(());
            }
            env.call(client, "onScaleChanged", "(Landroid/webkit/WebView;FF)V", (object, old, scale))
        }
        Event::Download { url, disposition, mime, length } => {
            let listener = view.get(env, Slot::Download)?;
            if listener.is_null() {
                return Ok(());
            }
            let agent = view.values().agent();
            let descriptor = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;J)V";
            let arguments = (text(&url)?, text(&agent)?, text(&disposition)?, text(&mime)?, length);
            env.call(listener, "onDownloadStart", descriptor, arguments)
        }
        Event::Found { current, count, is_done } => {
            view.known.lock().found = (current as i32, count as i32);
            let listener = view.get(env, Slot::Find)?;
            if listener.is_null() {
                return Ok(());
            }
            env.call(listener, "onFindResultReceived", "(IIZ)V", (current as i32, count as i32, is_done))
        }
        Event::Fullscreen(on) => questions::fullscreen(env, view, on),
        Event::Selected(words) => super::selecting::changed(env, view, words),
        Event::Editing(field) => editing::changed(env, view, field),
        Event::KeyDone { id, is_used } => keys::done(env, view, id, is_used),
        Event::LoginOffer { realm, account, arguments } => {
            tell(env, view, Slot::Client, "onReceivedLoginRequest", &[TEXT; 3].concat(), |v| {
                let account = account.as_deref().map_or(Ok(Ref::NULL), text)?;
                Ok(vec![v, text(&realm)?, account, text(&arguments)?])
            })
        }
        Event::Certificate(der) => {
            let own = der.map_or(Ok(Ref::NULL), |der| questions::der_certificate(env, &der))?;
            view.set(env, Slot::Certificate, own)
        }
        Event::Closed => {
            let (client, Some(object)) = (view.get(env, Slot::ChromeClient)?, view.java(env)) else {
                return Ok(());
            };
            if client.is_null() {
                return Ok(());
            }
            env.call(client, "onCloseWindow", "(Landroid/webkit/WebView;)V", (object,))
        }
        Event::Gone { crashed } => questions::gone(env, view, crashed),
        Event::NeedsBrowser { why } => {
            view.web.needs_browser(why);
            Ok(())
        }
        Event::Note(note) => {
            view.web.session.log.write(0, bareapk_control::LogLevel::Warn, "chromium".into(), note);
            Ok(())
        }
    }
}

fn new_picture(env: &Env, view: &View) -> Result<(), Thrown> {
    let listener = view.get(env, Slot::Picture)?;
    if listener.is_null() {
        return Ok(());
    }
    let descriptor = "(Landroid/webkit/WebView;Landroid/graphics/Picture;)V";
    // Since Android 4.3 the listener gets no picture.
    let sdk = view.web.session.app.manifest.target_sdk;
    let picture = if sdk < 18 { env.new_object("android/graphics/Picture", "()V", ())? } else { Ref::NULL };
    match view.java(env) {
        Some(object) => env.call(listener, "onNewPicture", descriptor, (object, picture)),
        None => Ok(()),
    }
}

/// An object that tells the view when anything around it has scrolled.
pub(super) fn scroll_listener(env: &Env, view: &View) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/android/webview/chromium/ScrollListener";
    type L = This<Weak<View>>;
    Kind::ensure(env, CLASS, || {
        Kind::new(CLASS, "java/lang/Object", &["android/view/ViewTreeObserver$OnScrollChangedListener"])
            .method("onScrollChanged", |view: &L, env: &Env| match view.upgrade() {
                Some(view) => delegate::follow_outer_scroll(&view, env),
                None => Ok(()),
            })
    })?;
    env.new_of_kind(CLASS, "()V", (), view.weak())
}
