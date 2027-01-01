//! `WebMessagePort`, and messages between an app and the scripts of a page.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use bareapk_vm::{Env, Global, Kind, Ref, This, Thrown};
use bareapk_web::page::Message;
use parking_lot::Mutex;

use super::support;
use super::view::{V, View};
use crate::java;

const PORT: &str = "com/android/webview/chromium/MessagePort";
const MESSAGE: &str = "android/webkit/WebMessage";

/// The value behind a `WebMessagePort`.
pub(super) struct Port {
    pub view: Weak<View>,
    pub number: u64,
}

/// Who hears the messages of a port.
#[derive(Clone)]
pub(super) enum Hearer {
    /// `WebMessagePort.WebMessageCallback`, with the `Handler` for it.
    Platform(Arc<Global>, Option<Arc<Global>>),
    /// The same of the support library, as an `InvocationHandler`.
    Library(Arc<Global>, Option<Arc<Global>>),
    /// `WebMessageListener` of the support library.
    Listener(Arc<Global>),
}

/// What an app has done with a port, after which it cannot do everything any more.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    Heard,
    Closed,
    /// It went away with a message.
    Moved,
}

/// Ports with somebody who listens, and messages that came before.
#[derive(Default)]
pub(super) struct Ports {
    used: Mutex<HashMap<u64, Use>>,
    hearers: Mutex<HashMap<u64, Hearer>>,
    early: Mutex<HashMap<u64, Vec<Message>>>,
}

impl Ports {
    fn check(&self, env: &Env, number: u64) -> Result<(), Thrown> {
        match self.used.lock().get(&number) {
            Some(Use::Closed | Use::Moved) => Err(env.throw_state("Port is already closed or transferred")),
            _ => Ok(()),
        }
    }

    /// Ports that go away with a message. Nobody may have used them before.
    fn give_away(&self, env: &Env, numbers: &[u64]) -> Result<(), Thrown> {
        for number in numbers {
            self.check(env, *number)?;
            if self.used.lock().get(number) == Some(&Use::Heard) {
                return Err(env.throw_state("Port is already started"));
            }
        }
        self.used.lock().extend(numbers.iter().map(|n| (*n, Use::Moved)));
        Ok(())
    }
}

type P = This<Port>;

pub(super) fn port(env: &Env, view: &View, number: u64) -> Result<Ref, Thrown> {
    Kind::ensure(env, PORT, || {
        Kind::new(PORT, "android/webkit/WebMessagePort", &[])
            .method("postMessage", |p: &P, env: &Env, message: Ref| {
                let Some(view) = p.view.upgrade() else { return Ok(()) };
                view.objects.ports.check(env, p.number)?;
                view.page().post_to_port(p.number, read(env, &view, message)?);
                Ok::<(), Thrown>(())
            })
            .method("close", |p: &P, env: &Env| {
                let Some(view) = p.view.upgrade() else { return Ok(()) };
                let used = view.objects.ports.used.lock().get(&p.number).copied();
                match used {
                    Some(Use::Moved) => return Err(env.throw_state("Port is already transferred")),
                    Some(Use::Closed) => {}
                    _ => close(&view, p.number),
                }
                Ok::<(), Thrown>(())
            })
            .method("setWebMessageCallback", |p: &P, env: &Env, callback: Ref, handler: Ref| {
                listen(env, p, callback, handler)
            })
            .method("setWebMessageCallback", |p: &P, env: &Env, callback: Ref| {
                listen(env, p, callback, Ref::NULL)
            })
    })?;
    env.new_of_kind(PORT, "()V", (), Port { view: view.weak(), number })
}

pub(super) fn close(view: &View, number: u64) {
    view.objects.ports.hearers.lock().remove(&number);
    view.objects.ports.used.lock().insert(number, Use::Closed);
    view.page().close_port(number);
}

fn listen(env: &Env, port: &Port, callback: Ref, handler: Ref) -> Result<(), Thrown> {
    let Some(view) = port.view.upgrade() else { return Ok(()) };
    view.objects.ports.check(env, port.number)?;
    view.objects.ports.used.lock().insert(port.number, Use::Heard);
    if callback.is_null() {
        view.objects.ports.hearers.lock().remove(&port.number);
        return Ok(());
    }
    let handler = (!handler.is_null()).then(|| Arc::new(env.global(handler)));
    set_hearer(env, &view, port.number, Hearer::Platform(Arc::new(env.global(callback)), handler))
}

/// Adds somebody who listens to a port, and gives the messages that have waited.
pub(super) fn set_hearer(env: &Env, view: &View, number: u64, hearer: Hearer) -> Result<(), Thrown> {
    view.objects.ports.hearers.lock().insert(number, hearer);
    let early = view.objects.ports.early.lock().remove(&number).unwrap_or_default();
    early.into_iter().try_for_each(|message| received(env, view, number, message))
}

pub(super) fn forget_hearer(view: &View, number: u64) {
    view.objects.ports.hearers.lock().remove(&number);
}

/// A message for a port of the app, on the main thread.
pub(super) fn received(env: &Env, view: &View, number: u64, message: Message) -> Result<(), Thrown> {
    // What the page has sent before its end can arrive after it.
    if view.is_destroyed.load(Ordering::Relaxed) {
        return Ok(());
    }
    let Some(hearer) = view.objects.ports.hearers.lock().get(&number).cloned() else {
        view.objects.ports.early.lock().entry(number).or_default().push(message);
        return Ok(());
    };
    match hearer {
        Hearer::Platform(callback, handler) => {
            let me = view.weak();
            run_on(env, handler, move |env| {
                let Some(view) = me.upgrade() else { return Ok(()) };
                let object = write(env, &view, &message)?;
                let port = port(env, &view, number)?;
                let text = "(Landroid/webkit/WebMessagePort;Landroid/webkit/WebMessage;)V";
                env.call(callback.get(env), "onMessage", text, (port, object))
            })
        }
        Hearer::Library(callback, handler) => {
            let me = view.weak();
            run_on(env, handler, move |env| {
                let Some(view) = me.upgrade() else { return Ok(()) };
                support::port_message(env, &view, callback.get(env), number, &message)
            })
        }
        Hearer::Listener(callback) => support::listener_message(env, view, callback.get(env), &message),
    }
}

/// A `Runnable` for work that is done once.
pub(super) fn task(
    env: &Env,
    work: impl FnOnce(&Env) -> Result<(), Thrown> + Send + 'static,
) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/android/webview/chromium/Task";
    type Work = Box<dyn FnOnce(&Env) -> Result<(), Thrown> + Send>;
    type T = This<Mutex<Option<Work>>>;
    Kind::ensure(env, CLASS, || {
        Kind::new(CLASS, "java/lang/Object", &["java/lang/Runnable"]).method("run", |t: &T, env: &Env| {
            let work = t.lock().take();
            work.map_or(Ok(()), |work| work(env))
        })
    })?;
    env.new_of_kind(CLASS, "()V", (), Mutex::new(Some(Box::new(work) as Work)))
}

/// Runs work now, or as a message of a `Handler`.
fn run_on(
    env: &Env,
    handler: Option<Arc<Global>>,
    work: impl FnOnce(&Env) -> Result<(), Thrown> + Send + 'static,
) -> Result<(), Thrown> {
    let Some(handler) = handler else { return work(env) };
    let task = task(env, work)?;
    env.call::<bool>(handler.get(env), "post", "(Ljava/lang/Runnable;)Z", (task,)).map(|_| ())
}

/// The numbers of ports in an array of `WebMessagePort`.
fn numbers(env: &Env, ports: Ref) -> Result<Vec<u64>, Thrown> {
    let mut out = Vec::new();
    if !ports.is_null() {
        for object in env.elements::<Ref>(ports)?.iter() {
            out.extend(env.value_of::<Port>(object)?.map(|p| p.number));
        }
    }
    Ok(out)
}

/// Reads a `WebMessage`. Its ports belong to the page from now on.
fn read(env: &Env, view: &View, message: Ref) -> Result<Message, Thrown> {
    let text: Ref = env.call(message, "getData", "()Ljava/lang/String;", ())?;
    let ports: Ref = env.call(message, "getPorts", "()[Landroid/webkit/WebMessagePort;", ())?;
    let ports = numbers(env, ports)?;
    view.objects.ports.give_away(env, &ports)?;
    Ok(Message { text: Some(java::string(env, text)?.unwrap_or_default()), ports, ..Message::default() })
}

/// Makes a `WebMessage`.
fn write(env: &Env, view: &View, message: &Message) -> Result<Ref, Thrown> {
    let text = env.new_string(message.text.as_deref().unwrap_or_default())?;
    let ports = env.ref_vec();
    for number in &message.ports {
        // One that comes back from the page can be used again.
        view.objects.ports.used.lock().remove(number);
        ports.push(port(env, view, *number)?);
    }
    let ports = if ports.is_empty() {
        Ref::NULL
    } else {
        ports.to_array(env.find_class("android/webkit/WebMessagePort")?)?
    };
    env.new_object(MESSAGE, "(Ljava/lang/String;[Landroid/webkit/WebMessagePort;)V", (text, ports))
}

/// Two ports that belong together.
pub(super) fn channel(view: &View) -> [u64; 2] {
    let pair = [view.number(), view.number()];
    view.page().open_channel(pair[0], pair[1]);
    pair
}

/// The origin in an `Uri`, or `*` for one that is empty or stands for all.
pub(super) fn origin_of(env: &Env, target: Ref) -> Result<String, Thrown> {
    let text = java::string(env, target)?.unwrap_or_default();
    Ok(if text.is_empty() || text == "*" { "*".into() } else { bareapk_web::url::origin(&text) })
}

pub(super) fn bind(kind: Kind<Arc<View>>) -> Kind<Arc<View>> {
    kind.method("createWebMessageChannel", |view: &V, env: &Env| {
        let ports = env.ref_vec();
        for number in channel(view) {
            ports.push(port(env, view, number)?);
        }
        ports.to_array(env.find_class("android/webkit/WebMessagePort")?)
    })
    .method("postMessageToMainFrame", |view: &V, env: &Env, message: Ref, target: Ref| {
        let origin = origin_of(env, target)?;
        view.page().post_to_window(read(env, view, message)?, origin);
        Ok::<(), Thrown>(())
    })
}
