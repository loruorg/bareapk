//! System services. Each one is a Rust type behind an interface of the platform, made when somebody first asks for it.
//!
//! [`TABLE`] has every name that a device knows. A service without code of its own answers with zero, false, null or
//! nothing, and each call is counted as missing.

pub(crate) mod activity;
mod alarm;
mod assist;
pub(crate) mod audio;
pub(crate) mod clipboard;
mod content;
pub(crate) mod display;
mod input;
mod jobs;
mod names;
mod network;
pub(crate) mod notification;
pub(crate) mod package;
mod policy;
mod power;
pub(crate) mod provider;
mod storage;
mod toast;
mod user;
pub(crate) mod window;

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Service, Thrown};
use parking_lot::{Condvar, Mutex};

use crate::java;
use crate::session::{Session, session};
use names::TABLE;

/// What a service is made from.
pub(crate) struct Context<'a> {
    pub session: &'a Arc<Session>,
    /// Name of the class that is made for it.
    pub class: &'a str,
    /// The interface, with slashes.
    pub interface: &'a str,
}

impl Context<'_> {
    /// Starts to make the service with a Rust value behind it.
    pub fn service<T: Send + Sync + 'static>(&self, value: T) -> Service<T> {
        Service::new(self.class, "android/os/Binder", &[self.interface], value).otherwise(java::empty)
    }
}

type Make = fn(&Env, &Context) -> Result<Ref, Thrown>;

pub(crate) struct Entry {
    /// The name in `ServiceManager`.
    pub name: &'static str,
    /// The interface, with slashes.
    pub interface: &'static str,
    /// `None` for a service without code of its own.
    pub make: Option<Make>,
}

/// The services that run, and what the app registered itself.
#[derive(Default)]
struct Running {
    objects: Mutex<HashMap<String, Arc<Global>>>,
    /// `Binder.setExtension`, by the identity of the binder.
    extensions: Mutex<Vec<(Global, Global)>>,
    /// Names of services that are being made.
    making: Mutex<Vec<String>>,
    made: Condvar,
}

/// Adds the name of the interface to a service, by which `asInterface` finds that it is in the same process.
pub(crate) fn publish(env: &Env, service: Ref, interface: &str) -> Result<Ref, Thrown> {
    let name = env.new_string(&interface.replace('/', "."))?;
    let descriptor = "(Landroid/os/IInterface;Ljava/lang/String;)V";
    env.call::<()>(service, "attachInterface", descriptor, (service, name))?;
    Ok(service)
}

fn make(env: &Env, entry: &Entry) -> Result<Ref, Thrown> {
    let class = format!("com/bareapk/service/{}", entry.name.replace(['.', '-', '/'], "_"));
    let session = session(env);
    let context = Context { session: &session, class: &class, interface: entry.interface };
    let made = match entry.make {
        Some(make) => make(env, &context)?,
        None => quiet(entry.name, context.service(())).build(env)?,
    };
    publish(env, made, entry.interface)
}

/// Reports to services that have nothing to do with them on this device. All other calls of a service without Rust code are
/// counted as missing.
fn quiet(name: &str, service: Service<()>) -> Service<()> {
    fn no(_: &(), _: &Env) {}
    match name {
        "voiceinteraction" => service.method("notifyActivityEventChanged", no),
        "network_management" => service.method("setUidCleartextNetworkPolicy", no),
        "content_capture" => service.method("registerContentCaptureOptionsCallback", no),
        "game" => service
            .method("isAngleEnabled", |_: &(), _: &Env| false)
            .method("notifyGraphicsEnvironmentSetup", no),
        "textservices" => service
            .method("getCurrentSpellCheckerSubtype", |_: &(), _: &Env| Ref::NULL)
            .method("isSpellCheckerEnabled", |_: &(), _: &Env| false),
        // `SubscriptionManager.INVALID_SUBSCRIPTION_ID`: there is no SIM card.
        "isub" => service
            .method("getDefaultSubId", |_: &(), _: &Env| -1)
            .method("getDefaultDataSubId", |_: &(), _: &Env| -1)
            .method("getDefaultVoiceSubId", |_: &(), _: &Env| -1)
            .method("getDefaultSmsSubId", |_: &(), _: &Env| -1)
            .method("getPhoneId", |_: &(), _: &Env| -1),
        "autofill" => service.method("setHasCallback", no),
        "deviceidle" => service.method("isPowerSaveWhitelistApp", |_: &(), _: &Env| false),
        // This device cannot vibrate.
        "vibrator_manager" => service.method("getVibratorIds", |_: &(), env: &Env| env.new_array::<i32>(0)),
        "appwidget" => service.method("getAppWidgetIds", |_: &(), env: &Env| env.new_array::<i32>(0)),
        _ => service,
    }
}

/// The names of all services.
#[cfg(test)]
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    TABLE.iter().map(|e| e.name)
}

/// The service with a name, or null when a device has none.
pub(crate) fn find(env: &Env, name: &str) -> Result<Ref, Thrown> {
    let running = env.vm().extension::<Running>();
    if let Some(known) = running.objects.lock().get(name).cloned() {
        return Ok(known.get(env));
    }
    let Some(entry) = TABLE.iter().find(|e| e.name == name) else {
        env.vm().note_missing(&format!("service {name}"));
        return Ok(Ref::NULL);
    };
    // Another version of the platform may not have the interface.
    if let Err(thrown) = env.find_class(entry.interface) {
        env.catch(thrown);
        env.vm().note_missing(&format!("service {name} ({})", entry.interface));
        return Ok(Ref::NULL);
    }
    // The class can be made only once, so one thread makes it while others wait. No lock is held: a service can ask for
    // another one while it is made.
    let _turn = env.blocking(|| running.turn(name));
    if let Some(known) = running.objects.lock().get(name).cloned() {
        return Ok(known.get(env));
    }
    let object = make(env, entry)?;
    running.objects.lock().insert(name.to_owned(), Arc::new(env.global(object)));
    Ok(object)
}

/// Marks a service as being made. Others that need it wait until this is dropped.
struct Turn(Arc<Running>, String);

impl Running {
    /// Waits until nobody else makes this service.
    fn turn(self: &Arc<Self>, name: &str) -> Turn {
        let mut making = self.making.lock();
        while making.iter().any(|n| n == name) {
            self.made.wait(&mut making);
        }
        making.push(name.to_owned());
        Turn(self.clone(), name.to_owned())
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.making.lock().retain(|name| *name != self.1);
        self.0.made.notify_all();
    }
}

/// The service manager itself, which `ServiceManager` asks for all others.
pub(crate) fn service_manager(env: &Env) -> Result<Ref, Thrown> {
    find(env, "manager")
}

fn make_manager(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let get = |_: &(), env: &Env, name: String| find(env, &name);
    let add = |_: &(), env: &Env, name: String, service: Ref| {
        let object = Arc::new(env.global(service));
        env.vm().extension::<Running>().objects.lock().insert(name, object);
    };
    let list = |_: &(), env: &Env| {
        let names: Vec<&str> = TABLE.iter().map(|e| e.name).collect();
        env.new_string_array(&names)
    };
    context
        .service(())
        .method("getService", get)
        .method("checkService", get)
        .method("addService", add)
        .method("listServices", list)
        .method("isDeclared", |_: &(), _: &Env| false)
        .build(env)
}

pub(crate) fn binder_extension(env: &Env, binder: Ref) -> Result<Ref, Thrown> {
    let running = env.vm().extension::<Running>();
    let extensions = running.extensions.lock();
    let found = extensions.iter().find(|(of, _)| of.get(env) == binder);
    Ok(found.map_or(Ref::NULL, |(_, extension)| extension.get(env)))
}

pub(crate) fn set_binder_extension(env: &Env, binder: Ref, extension: Ref) -> Result<(), Thrown> {
    let pair = (env.global(binder), env.global(extension));
    let running = env.vm().extension::<Running>();
    let mut extensions = running.extensions.lock();
    extensions.retain(|(of, _)| of.get(env) != binder);
    if !extension.is_null() {
        extensions.push(pair);
    }
    Ok(())
}
