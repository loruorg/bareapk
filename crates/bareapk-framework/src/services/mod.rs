//! System services. Each one is a Rust type behind an interface of the platform, made when somebody first asks for it.
//!
//! [`TABLE`] has every name that a device knows. A service without code of its own answers with zero, false, null or
//! nothing, and each call is counted as missing.

pub(crate) mod accessibility;
mod accounts;
pub(crate) mod activity;
pub(crate) mod admin;
pub(crate) mod alarm;
pub(crate) mod app_ops;
mod assist;
pub(crate) mod audio;
pub(crate) mod auth;
pub(crate) mod automation;
mod awake;
pub(crate) mod bluetooth;
pub(crate) mod bound;
pub(crate) mod camera;
mod camera_extensions;
pub(crate) mod clipboard;
pub(crate) mod clock;
pub(crate) mod content;
mod discovery;
pub(crate) mod display;
pub(crate) mod disturb;
mod effects;
mod enabled;
mod first;
mod fixed;
pub(crate) mod given;
mod grants;
pub(crate) mod idle;
mod inject;
mod input;
pub(crate) mod input_method;
pub(crate) mod jobs;
mod keystore;
pub(crate) mod launcher;
pub(crate) mod listeners;
pub(crate) mod locale;
pub(crate) mod location;
pub(crate) mod lock;
mod media_router;
mod media_session;
mod names;
pub(crate) mod needs;
pub(crate) mod network;
pub(crate) mod notification;
mod off;
pub(crate) mod package;
pub(crate) mod policy;
pub(crate) mod power;
pub(crate) mod print;
pub(crate) mod provider;
pub(crate) mod roles;
pub(crate) mod satellites;
mod search;
pub(crate) mod shortcut;
mod sms;
mod storage;
mod storage_stats;
mod switched;
mod sync;
mod tag;
mod telecom;
pub(crate) mod telephony;
mod tethering;
pub(crate) mod tiles;
mod toast;
pub(crate) mod traffic;
pub(crate) mod ui_mode;
mod user;
pub(crate) mod widgets;
pub(crate) mod wifi;
pub(crate) mod window;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use bareapk_shell::{CallValue, User};
use bareapk_vm::{Env, Global, Ref, Service, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use crate::natives::os::{front, program_call, remote};
use crate::processes;
use crate::session::{Session, session};
use crate::{callback, java, phone};
pub(crate) use first::{at_caller, at_first, from_first};
use names::TABLE;
pub(crate) use policy::permission_changed;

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
        let mut service = object_in(self.session, self.class, self.interface, value);
        if self.session.other().is_some() && self.interface == ACTIVITY_MANAGER {
            service = service.hand_on(&HANDED_ON, first_activity_manager);
        }
        needs::guard(service.otherwise(java::empty), self.interface, self.session)
    }
}

/// Starts to make an object of the system that the app can call, with a Rust value behind it.
pub(crate) fn object<T: Send + Sync + 'static>(
    env: &Env,
    class: &str,
    interface: &str,
    value: T,
) -> Service<T> {
    object_in(&session(env), class, interface, value)
}

/// A second process of the app calls it with a parcel, so there it extends the class of the platform that unpacks such calls. With one process
/// that class would only make the start longer.
fn object_in<T: Send + Sync + 'static>(
    session: &Session,
    class: &str,
    interface: &str,
    value: T,
) -> Service<T> {
    if !processes::can_have_others(session) {
        return Service::new(class, BINDER, &[interface], value);
    }
    Service::new(class, &unpacker(interface), &[interface], value).constructor_of(BINDER)
}

pub(crate) const BINDER: &str = "android/os/Binder";

/// If a binder belongs to the system and not to the app: a service, or a name that the system has given to something.
pub(crate) fn is_of_system(env: &Env, binder: Ref) -> bool {
    let class = env.class_of(binder).name();
    class == "android.os.Binder" || class.starts_with("com.android.internal.service.")
}

/// The class of the platform that unpacks calls of an interface. Its own constructor can want more than there is.
pub(crate) fn unpacker(interface: &str) -> String {
    match interface {
        // The platform has written this one by hand.
        "android/content/IContentProvider" => "android/content/ContentProviderNative".to_owned(),
        _ => format!("{interface}$Stub"),
    }
}

/// Objects that unpack calls for services without such a class, by the number of the binder.
#[derive(Default)]
struct Unpackers(Mutex<HashMap<u64, Arc<Global>>>);

/// The object that unpacks the calls of other processes for a binder. It is the binder itself, except for a service that was made
/// before anybody knew that there would be another process.
pub(crate) fn that_unpacks(env: &Env, number: u64, binder: Ref) -> Result<Ref, Thrown> {
    let all = env.vm().extension::<Unpackers>();
    if let Some(known) = all.0.lock().get(&number).cloned() {
        return Ok(known.get(env));
    }
    let Some(new) = new_unpacker(env, binder)? else { return Ok(binder) };
    let new = Arc::new(env.global(new));
    // Another thread can have been faster, and both are good.
    Ok(all.0.lock().entry(number).or_insert(new).clone().get(env))
}

/// An object that unpacks calls for a service. `None` for a binder that does so itself.
fn new_unpacker(env: &Env, binder: Ref) -> Result<Option<Ref>, Thrown> {
    let class = env.class_of(binder);
    let is_plain = class.superclass().is_some_and(|above| above.name() == "android.os.Binder");
    if !is_plain || !class.name().starts_with("com.android.internal.service.") {
        return Ok(None);
    }
    let Some(interface) = class.interfaces().next().map(|one| one.name().replace('.', "/")) else {
        return Ok(None);
    };
    let service = env.global(binder);
    callback::binder(env, &interface, move |env, call| call.on(env, service.get(env))).map(Some)
}

/// The object that unpacks calls by number for a service.
pub(crate) fn unpacker_of(env: &Env, service: Ref) -> Result<Ref, Thrown> {
    Ok(new_unpacker(env, service)?.unwrap_or(service))
}

/// The names of the services that this phone has, with their interfaces.
pub(crate) fn listed(session: &Session) -> Vec<(String, String)> {
    let all = TABLE.iter().filter(|entry| is_on(session, entry.name));
    let mut all: Vec<_> = all.map(|e| (e.name.to_owned(), e.interface.replace('/', "."))).collect();
    all.sort_unstable();
    all
}

/// Calls a method of a service by its number, as the user of the command line. `None` if there is no such service.
pub(crate) fn call_by_number(
    env: &Env,
    name: &str,
    code: i32,
    values: Vec<CallValue>,
) -> Result<Option<Vec<u8>>, Thrown> {
    let Some(service) = find(env, name)?.non_null() else { return Ok(None) };
    let object = unpacker_of(env, service)?;
    let text = "()Ljava/lang/String;";
    let interface = java::string(env, env.call(object, "getInterfaceDescriptor", text, ())?)?;
    let interface = interface
        .or_else(|| TABLE.iter().find(|e| e.name == name).map(|entry| entry.interface.replace('/', ".")));
    let interface = interface.unwrap_or_default();
    program_call::call(env, object, &interface, User::SHELL.uid as i32, code, values).map(Some)
}

/// The proxies that the app has of services, by their names.
#[derive(Default)]
struct Fronts(Mutex<HashMap<&'static str, Arc<Global>>>);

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
    /// In the order in which they were made. There are never many of them.
    objects: Mutex<Vec<(String, Arc<Global>)>>,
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
    let class = format!("com/android/internal/service/{}", entry.name.replace(['.', '-', '/'], "_"));
    let session = session(env);
    let context = Context { session: &session, class: &class, interface: entry.interface };
    let made = match entry.make {
        Some(make) => make(env, &context)?,
        None => fixed::fill(entry.name, context.service(())).build(env)?,
    };
    publish(env, made, entry.interface)
}

/// The names of all services.
#[cfg(test)]
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    TABLE.iter().map(|e| e.name)
}

/// Services that a second process has from the first one. Each of them has something that is there once for the app, such as the
/// stack of activities, the accounts, and what the app has planned or shown.
const OF_THE_FIRST: [&str; 27] = [
    "accessibility",
    "account",
    "activity_task",
    "alarm",
    "appwidget",
    "audio",
    "auth",
    "clipboard",
    "content",
    "device_policy",
    "deviceidle",
    "display",
    "input",
    "input_method",
    "jobscheduler",
    "launcherapps",
    "locale",
    "location",
    "media_session",
    "notification",
    "power",
    "print",
    "role",
    "shortcut",
    "telecom",
    "uimode",
    "window",
];

const ACTIVITY_MANAGER: &str = "android/app/IActivityManager";
/// What the activity manager of a second process hands on. The first process has all receivers, the order of the broadcasts, the
/// pending intents, and the providers that others can use.
const HANDED_ON: [&str; 14] = [
    "broadcastIntentWithFeature",
    "cancelIntentSender",
    "finishReceiver",
    "getInfoForIntentSender",
    "getIntentSenderWithFeature",
    "isIntentSenderAnActivity",
    "isIntentSenderTargetedToPackage",
    "publishContentProviders",
    "registerIntentSenderCancelListenerEx",
    "registerReceiverWithFeature",
    "sendIntentSender",
    "unbroadcastIntent",
    "unregisterIntentSenderCancelListener",
    "unregisterReceiver",
];

/// `IActivityManager` of the first process, once this one has asked for it.
#[derive(Default)]
struct FirstManager(OnceLock<Global>);

fn first_activity_manager(env: &Env) -> Result<Ref, Thrown> {
    let slot = env.vm().extension::<FirstManager>();
    if let Some(known) = slot.0.get() {
        return Ok(known.get(env));
    }
    let binder = ask_first(env, "activity")?;
    let types = "(Landroid/os/IBinder;)Landroid/app/IActivityManager;";
    let manager: Ref =
        env.call_static("android/app/IActivityManager$Stub", "asInterface", types, (binder,))?;
    Ok(slot.0.get_or_init(|| env.global(manager)).get(env))
}

/// Lets the other processes find the services of this one.
pub(crate) fn open_to_others(env: &Env) -> Result<(), Thrown> {
    // False says that they find them already.
    remote::become_manager(env, service_manager(env)?).map(drop)
}

/// If a service lives in another process. A program of Java has nothing of an app, so it asks for all of them there.
fn is_far(session: &Session, name: &str) -> bool {
    match session.program() {
        Some(_) => name != "manager",
        None => OF_THE_FIRST.contains(&name) && session.other().is_some(),
    }
}

/// A service of the first process, for another one.
fn ask_first(env: &Env, name: &str) -> Result<Ref, Thrown> {
    let text = "(Landroid/os/IBinder;)Landroid/os/IServiceManager;";
    let manager: Ref =
        env.call_static("android/os/IServiceManager$Stub", "asInterface", text, (remote::manager(env)?,))?;
    if manager.is_null() {
        return Err(env.throw_state("the first process of the app has ended"));
    }
    env.call(manager, "getService", "(Ljava/lang/String;)Landroid/os/IBinder;", (env.new_string(name)?,))
}

fn is_there(env: &Env, name: &str) -> bool {
    is_on(&session(env), name)
}

/// If the phone has what a service of the table is for.
fn is_on(session: &Session, name: &str) -> bool {
    let device = &session.device;
    match off::feature_of(name) {
        Some(feature) => phone::features::names(&device.phone(), feature),
        None => name != bluetooth::NAME || phone::bluetooth::exists(device),
    }
}

/// The service with a name, or null when a device has none.
pub(crate) fn find(env: &Env, name: &str) -> Result<Ref, Thrown> {
    let running = env.vm().extension::<Running>();
    if let Some(known) = running.known(name) {
        return Ok(known.get(env));
    }
    if fixed::ABSENT.contains(&name) || !is_there(env, name) {
        return Ok(Ref::NULL);
    }
    let Some(entry) = TABLE.iter().find(|e| e.name == name) else {
        env.vm().note_missing(&format!("service {name}"));
        return Ok(Ref::NULL);
    };
    of(env, entry)
}

/// The one object of a service, which the first who asks makes.
fn of(env: &Env, entry: &Entry) -> Result<Ref, Thrown> {
    let (running, name) = (env.vm().extension::<Running>(), entry.name);
    if let Some(known) = running.known(name) {
        return Ok(known.get(env));
    }
    // Another version of the platform may not have the interface.
    if let Err(thrown) = env.find_class(entry.interface) {
        env.catch(thrown);
        env.vm().note_missing(&format!("service {name} ({})", entry.interface));
        return Ok(Ref::NULL);
    }
    // The class can be made only once, so one thread makes it while others wait. No lock is held: a service can ask for
    // another one while it is made.
    let _turn = env.blocking(|| running.turn(name));
    if let Some(known) = running.known(name) {
        return Ok(known.get(env));
    }
    let object = if is_far(&session(env), name) { ask_first(env, name)? } else { make(env, entry)? };
    running.keep(name.to_owned(), Arc::new(env.global(object)));
    Ok(object)
}

/// The same as an object that has the interface of the service. [`find`] gives a binder, and that of the first process has no such
/// methods in another one.
pub(crate) fn interface(env: &Env, name: &str) -> Result<Ref, Thrown> {
    let binder = find(env, name)?;
    let is_far = is_far(&session(env), name);
    let Some(entry) = TABLE.iter().find(|e| is_far && e.name == name) else { return Ok(binder) };
    let types = format!("(Landroid/os/IBinder;)L{};", entry.interface);
    env.call_static(&unpacker(entry.interface), "asInterface", &types, (binder,))
}

/// Marks a service as being made. Others that need it wait until this is dropped.
struct Turn(Arc<Running>, String);

impl Running {
    fn known(&self, name: &str) -> Option<Arc<Global>> {
        self.objects.lock().iter().find(|(own, _)| own == name).map(|(_, object)| object.clone())
    }

    /// Keeps a service, in the place of an older one with the same name.
    fn keep(&self, name: String, object: Arc<Global>) {
        let mut objects = self.objects.lock();
        objects.retain(|(own, _)| *own != name);
        objects.push((name, object));
    }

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

/// Names of the services that were made so far, in their order.
pub(crate) fn made(vm: &Vm) -> Vec<String> {
    vm.extension::<Running>().objects.lock().iter().map(|(name, _)| name.clone()).collect()
}

/// The service manager itself, which `ServiceManager` asks for all others.
pub(crate) fn service_manager(env: &Env) -> Result<Ref, Thrown> {
    find(env, "manager")
}

/// A service as the app gets it: a proxy, unless the app has made the service itself.
fn for_app(env: &Env, name: &str) -> Result<Ref, Thrown> {
    let service = find(env, name)?;
    let Some(entry) = TABLE.iter().find(|entry| entry.name == name) else { return Ok(service) };
    let is_own = service
        .non_null()
        .is_some_and(|s| env.class_of(s).name().starts_with("com.android.internal.service."));
    if !is_own {
        return Ok(service);
    }
    let fronts = env.vm().extension::<Fronts>();
    if let Some(known) = fronts.0.lock().get(entry.name).cloned() {
        return Ok(known.get(env));
    }
    let new = Arc::new(env.global(front::make(env, service, entry.interface)?));
    // Another thread can have been faster, and everybody gets the same one.
    Ok(fronts.0.lock().entry(entry.name).or_insert(new).clone().get(env))
}

fn make_manager(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let get = |_: &(), env: &Env, name: String| for_app(env, &name);
    let add = |_: &(), env: &Env, name: String, service: Ref| {
        let object = Arc::new(env.global(service));
        env.vm().extension::<Running>().keep(name, object);
    };
    let list = |_: &(), env: &Env| {
        let names: Vec<&str> = TABLE.iter().map(|e| e.name).filter(|name| is_there(env, name)).collect();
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
