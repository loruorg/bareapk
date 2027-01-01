//! `INsdManager`: what other devices offer on the local network, and what the app offers there. The computer asks and answers
//! with multicast DNS, as a phone does.

#[cfg(feature = "discovery")]
mod daemon;
#[cfg(not(feature = "discovery"))]
#[path = "../without/daemon.rs"]
mod daemon;

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, Weak};

use bareapk_os::NetworkPolicy;
use bareapk_vm::{Env, Global, Ref, Thrown, Value, Vm};
use daemon::Daemon;
use parking_lot::Mutex;

use super::{Context, network};
use crate::callback::far_callback;
use crate::java;
use crate::natives::os::looper;
use crate::session::{self, session};

const CONNECTOR: &str = "android/net/connectivity/android/net/nsd/INsdServiceConnector";
const INFO: &str = "android/net/nsd/NsdServiceInfo";
/// `NsdManager.FAILURE_INTERNAL_ERROR` and `FAILURE_OPERATION_NOT_RUNNING`.
const FAILED: i32 = 0;
const NOT_RUNNING: i32 = 5;

/// The name of an attribute, and its value if it has one.
type Attribute = (String, Option<Vec<u8>>);

/// A service of another device.
struct Service {
    name: String,
    port: u16,
    addresses: Vec<IpAddr>,
    attributes: Vec<Attribute>,
}

/// What a request wants to know.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Wish {
    /// Every service of a type.
    All,
    /// The address of one service, once.
    Address(String),
    /// Each change of one service.
    Changes(String),
}

/// A request of the app: `INsdManagerCallback`, and the number by which it knows the request.
#[derive(Clone)]
struct Ask {
    listener: Arc<Global>,
    key: i32,
    wish: Wish,
}

/// The search for a type of services.
#[derive(Default)]
struct Search {
    /// Services by name, with what is known about each.
    known: BTreeMap<String, Option<Arc<Service>>>,
    asks: Vec<Ask>,
    /// Whether the computer searches. Without a network, a search waits for one and finds nothing until then.
    runs: bool,
}

/// What the network has told about a service.
#[derive(Clone)]
enum News {
    Found(String),
    Resolved(Arc<Service>),
    Lost(String),
}

#[derive(Default)]
struct State {
    daemon: Option<Daemon>,
    /// By type, for example `_http._tcp`.
    searches: HashMap<String, Search>,
    /// Services of the app by the number of the request, as the full names of the network.
    own: HashMap<i32, String>,
}

/// The network services of a runtime.
#[derive(Default)]
struct Hub(Mutex<State>);

/// The network of the device has changed. Without that of the computer nothing is found or offered any more. Searches go on
/// when it comes back.
pub(super) fn network_changed(vm: &Arc<Vm>) {
    let hub = vm.extension::<Hub>();
    if matches!(vm.os().network_policy(), NetworkPolicy::Host) {
        let all: Vec<String> = hub.0.lock().searches.keys().cloned().collect();
        all.iter().for_each(|kind| hub.begin(vm, kind));
        return;
    }
    let mut lost = Vec::new();
    let daemon = {
        let mut state = hub.0.lock();
        state.own.clear();
        for (kind, search) in &mut state.searches {
            search.runs = false;
            lost.extend(search.known.keys().map(|name| (kind.clone(), name.clone())));
        }
        state.daemon.take()
    };
    if let Some(daemon) = daemon {
        // With it the threads end that wait for news.
        daemon.end();
    }
    for (kind, name) in lost {
        hub.heard(vm, &kind, News::Lost(name));
    }
}

/// The type of a service without the dots and the domain that some callers put around it, and without its subtypes.
fn plain(kind: &str) -> &str {
    let kind = kind.split(',').next().unwrap_or_default().trim_matches('.');
    kind.strip_suffix(".local").unwrap_or(kind)
}

/// What a request hears of some news. An address is news only for those who asked for it.
fn concerns(wish: &Wish, news: &News) -> bool {
    match (wish, news) {
        (Wish::All, News::Found(_) | News::Lost(_)) => true,
        (Wish::Address(name) | Wish::Changes(name), News::Resolved(service)) => *name == service.name,
        (Wish::Changes(name), News::Lost(lost)) => name == lost,
        _ => false,
    }
}

/// `NsdServiceInfo` with a name and a type.
fn info(env: &Env, name: &str, kind: &str) -> Result<Ref, Thrown> {
    let names = (env.new_string(name)?, env.new_string(kind)?);
    let out = env.new_object(INFO, "(Ljava/lang/String;Ljava/lang/String;)V", names)?;
    java::set_known(env, out, "mNetwork", network::network(env)?)?;
    Ok(out)
}

/// `NsdServiceInfo` with the address, the port and the attributes of a service.
fn full_info(env: &Env, kind: &str, service: &Service) -> Result<Ref, Thrown> {
    // The platform puts the dot in front here, and behind the type of a service that it found.
    let out = info(env, &service.name, &format!(".{kind}"))?;
    env.call::<()>(out, "setPort", "(I)V", (i32::from(service.port),))?;
    let mut all = service.addresses.clone();
    // Old apps read only the first one and cannot use the longer form.
    all.sort_by_key(|ip| (ip.is_loopback(), ip.is_ipv6(), *ip));
    let has_list = env.class_of(out).declared_methods().iter().any(|m| m.name() == "setHostAddresses");
    if has_list {
        let list = java::list(env, all, |ip| env.new_inet_address(ip, 0))?;
        env.call::<()>(out, "setHostAddresses", "(Ljava/util/List;)V", (list,))?;
    } else if let Some(ip) = all.first() {
        env.call::<()>(out, "setHost", "(Ljava/net/InetAddress;)V", (env.new_inet_address(*ip, 0)?,))?;
    }
    for (key, value) in &service.attributes {
        let value = match value {
            Some(bytes) => env.new_array_from(&bytes.iter().map(|b| *b as i8).collect::<Vec<_>>())?,
            None => Ref::NULL,
        };
        let types = "(Ljava/lang/String;[B)V";
        // A key that the platform does not allow is left out.
        env.ignore(env.call::<()>(out, "setAttribute", types, (env.new_string(key)?, value)));
    }
    Ok(out)
}

fn tell(env: &Env, ask: &Ask, kind: &str, news: &News) -> Result<(), Thrown> {
    let types = "(ILandroid/net/nsd/NsdServiceInfo;)V";
    let to = ask.listener.get(env);
    match (&ask.wish, news) {
        (_, News::Found(name)) => {
            env.call(to, "onServiceFound", types, (ask.key, info(env, name, &format!("{kind}."))?))
        }
        (Wish::All, News::Lost(name)) => {
            env.call(to, "onServiceLost", types, (ask.key, info(env, name, &format!("{kind}."))?))
        }
        (_, News::Lost(_)) => env.call(to, "onServiceUpdatedLost", "(I)V", (ask.key,)),
        (Wish::Changes(_), News::Resolved(service)) => {
            env.call(to, "onServiceUpdated", types, (ask.key, full_info(env, kind, service)?))
        }
        (_, News::Resolved(service)) => {
            env.call(to, "onResolveServiceSucceeded", types, (ask.key, full_info(env, kind, service)?))
        }
    }
}

impl Hub {
    /// Gives the news of the network to all who asked. It runs on a thread that hears them.
    fn heard(&self, vm: &Arc<Vm>, kind: &str, news: News) {
        let asks: Vec<Ask> = {
            let mut state = self.0.lock();
            let Some(search) = state.searches.get_mut(kind) else { return };
            let is_new = match &news {
                // The last words of a network that is gone.
                News::Found(_) | News::Resolved(_) if !search.runs => false,
                News::Found(name) if search.known.contains_key(name) => false,
                News::Found(name) => search.known.insert(name.clone(), None).is_none(),
                News::Resolved(service) => {
                    search.known.insert(service.name.clone(), Some(service.clone()));
                    true
                }
                News::Lost(name) => search.known.remove(name).is_some(),
            };
            let asks =
                search.asks.iter().filter(|ask| is_new && concerns(&ask.wish, &news)).cloned().collect();
            search.asks.retain(|ask| !(matches!(ask.wish, Wish::Address(_)) && concerns(&ask.wish, &news)));
            self.rest(&mut state, kind);
            asks
        };
        let (Some(main), kind) = (looper::main(vm), kind.to_owned()) else { return };
        if !asks.is_empty() {
            main.post(move |env| asks.iter().try_for_each(|ask| tell(env, ask, &kind, &news)));
        }
    }

    /// Ends a search that nobody needs any more.
    fn rest(&self, state: &mut State, kind: &str) {
        if state.searches.get(kind).is_some_and(|s| s.asks.is_empty()) {
            let runs = state.searches.remove(kind).is_some_and(|s| s.runs);
            if let Some(daemon) = state.daemon.as_ref().filter(|_| runs) {
                daemon.stop_search(kind);
            }
        }
    }

    /// The part of the computer that talks to the network. The first request starts it.
    fn daemon(&self, vm: &Vm) -> Option<Daemon> {
        if !matches!(vm.os().network_policy(), NetworkPolicy::Host) {
            // Multicast does not go through a proxy, and nothing leaves a session that is offline.
            return None;
        }
        let session = session::of(vm)?;
        let mut state = self.0.lock();
        if state.daemon.is_none() {
            let new = match Daemon::start() {
                Ok(new) => new,
                Err(e) => {
                    session.log_error("NsdService", &format!("no search on the network: {e}"));
                    return None;
                }
            };
            let kept = new.clone();
            session.at_end(move || kept.end());
            state.daemon = Some(new);
        }
        state.daemon.clone()
    }

    /// Lets the computer search for a type, if there is a network and if it does not search for it yet.
    fn begin(&self, vm: &Arc<Vm>, kind: &str) {
        let Some(daemon) = self.daemon(vm) else { return };
        let mut state = self.0.lock();
        let Some(search) = state.searches.get_mut(kind).filter(|s| !s.runs) else { return };
        let Some(events) = daemon.search(kind) else { return };
        let (vm, own): (Weak<Vm>, String) = (Arc::downgrade(vm), kind.to_owned());
        let listen = move || {
            for news in events {
                let Some(vm) = vm.upgrade() else { return };
                vm.extension::<Hub>().heard(&vm, &own, news);
            }
        };
        search.runs = std::thread::Builder::new().name("discovery".into()).spawn(listen).is_ok();
    }

    /// Adds a request to the search for its type.
    fn ask(&self, env: &Env, kind: &str, ask: Ask) -> Result<(), Thrown> {
        let known: Vec<News> = {
            let mut state = self.0.lock();
            let search = state.searches.entry(kind.to_owned()).or_default();
            let known = search.known.iter().map(|(name, service)| match service {
                Some(service) if ask.wish != Wish::All => News::Resolved(service.clone()),
                _ => News::Found(name.clone()),
            });
            let known: Vec<News> = known.filter(|news| concerns(&ask.wish, news)).collect();
            let is_done = matches!(ask.wish, Wish::Address(_)) && !known.is_empty();
            if !is_done {
                search.asks.push(ask.clone());
            }
            self.rest(&mut state, kind);
            known
        };
        self.begin(env.vm(), kind);
        known.iter().try_for_each(|news| tell(env, &ask, kind, news))
    }

    /// Ends a request by its number. Gives false if there is none.
    fn forget(&self, env: &Env, listener: &Global, key: i32) -> bool {
        let mut state = self.0.lock();
        let is_own = |ask: &Ask| ask.key == key && ask.listener.get(env) == listener.get(env);
        let found = state.searches.iter().find(|(_, s)| s.asks.iter().any(is_own));
        let Some(kind) = found.map(|(kind, _)| kind.clone()) else { return false };
        if let Some(search) = state.searches.get_mut(&kind) {
            search.asks.retain(|ask| !is_own(ask));
        }
        self.rest(&mut state, &kind);
        true
    }

    /// Offers a service of the app to other devices.
    fn offer(&self, env: &Env, key: i32, service: Ref) -> Result<bool, Thrown> {
        let Some(daemon) = self.daemon(env.vm()) else { return Ok(false) };
        let text = |name: &str| {
            java::string(env, env.call(service, name, "()Ljava/lang/String;", ())?)
                .map(Option::unwrap_or_default)
        };
        let (name, kind) = (text("getServiceName")?, text("getServiceType")?);
        let port: i32 = env.call(service, "getPort", "()I", ())?;
        let mut attributes: Vec<Attribute> = Vec::new();
        let map: Ref = env.call(service, "getAttributes", "()Ljava/util/Map;", ())?;
        java::for_each_entry(env, map, |key, value| {
            let bytes =
                |value| env.read_array::<i8>(value).map(|all| all.into_iter().map(|b| b as u8).collect());
            let bytes = if value.is_null() { None } else { Some(bytes(value)?) };
            attributes.push((env.string(key)?, bytes));
            Ok(())
        })?;
        let Ok(port) = u16::try_from(port) else { return Ok(false) };
        match daemon.offer(&name, plain(&kind), port, attributes) {
            Ok(full) => {
                self.0.lock().own.insert(key, full);
                Ok(true)
            }
            Err(e) => {
                session(env).log_error("NsdService", &format!("the service cannot be offered: {e}"));
                Ok(false)
            }
        }
    }

    fn take_back(&self, key: i32) -> bool {
        let mut state = self.0.lock();
        let Some(full) = state.own.remove(&key) else { return false };
        state.daemon.as_ref().is_some_and(|daemon| daemon.take_back(&full))
    }
}

/// `INsdServiceConnector` for one `NsdManager`.
fn connect(env: &Env, listener: Ref) -> Result<Ref, Thrown> {
    let listener = Arc::new(env.global(listener));
    far_callback(env, CONNECTOR, move |env, call| {
        let hub = env.vm().extension::<Hub>();
        let to = listener.get(env);
        let name = call.method().name();
        if name == "asBinder" {
            return Ok(Value::Ref(Ref::NULL));
        }
        if name == "startDaemon" {
            return Ok(Value::Void);
        }
        let key: i32 = call.get(env, 0)?;
        let failed = |name: &str| env.call::<()>(to, name, "(II)V", (key, FAILED));
        let service = |env: &Env| -> Result<(Ref, String, String), Thrown> {
            let service: Ref = call.get(env, 1)?;
            let text = |name: &str| {
                let text = env.call(service, name, "()Ljava/lang/String;", ())?;
                java::string(env, text).map(Option::unwrap_or_default)
            };
            Ok((service, text("getServiceName")?, plain(&text("getServiceType")?).to_owned()))
        };
        let ask = |wish: Wish| Ask { listener: listener.clone(), key, wish };
        const WITH_INFO: &str = "(ILandroid/net/nsd/NsdServiceInfo;)V";
        match &*name {
            "discoverServices" => {
                let (service, _, kind) = service(env)?;
                // The app hears of the start before it hears of the first service. A search starts without a network too.
                env.call::<()>(to, "onDiscoverServicesStarted", WITH_INFO, (key, service))?;
                hub.ask(env, &kind, ask(Wish::All))?;
            }
            "resolveService" => {
                let (_, name, kind) = service(env)?;
                if hub.daemon(env.vm()).is_none() {
                    failed("onResolveServiceFailed")?;
                } else {
                    hub.ask(env, &kind, ask(Wish::Address(name)))?;
                }
            }
            "registerServiceInfoCallback" => {
                let (_, name, kind) = service(env)?;
                hub.ask(env, &kind, ask(Wish::Changes(name)))?;
            }
            "registerService" => {
                let (service, ..) = service(env)?;
                if hub.offer(env, key, service)? {
                    env.call::<()>(to, "onRegisterServiceSucceeded", WITH_INFO, (key, service))?;
                } else {
                    failed("onRegisterServiceFailed")?;
                }
            }
            "unregisterService" if hub.take_back(key) => {
                env.call::<()>(to, "onUnregisterServiceSucceeded", "(I)V", (key,))?;
            }
            "stopDiscovery" if hub.forget(env, &listener, key) => {
                env.call::<()>(to, "onStopDiscoverySucceeded", "(I)V", (key,))?;
            }
            "stopResolution" if hub.forget(env, &listener, key) => {
                env.call::<()>(to, "onStopResolutionSucceeded", "(I)V", (key,))?;
            }
            "unregisterServiceInfoCallback" => {
                // A callback that has ended already gets the same answer.
                hub.forget(env, &listener, key);
                env.call::<()>(to, "onServiceInfoCallbackUnregistered", "(I)V", (key,))?;
            }
            "unregisterService" => {
                env.call::<()>(to, "onUnregisterServiceFailed", "(II)V", (key, NOT_RUNNING))?;
            }
            "stopDiscovery" => env.call::<()>(to, "onStopDiscoveryFailed", "(II)V", (key, NOT_RUNNING))?,
            "stopResolution" => env.call::<()>(to, "onStopResolutionFailed", "(II)V", (key, NOT_RUNNING))?,
            other => env.vm().note_missing(&format!("INsdServiceConnector.{other}")),
        }
        Ok(Value::Void)
    })
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(())
        .method("connect", |_: &(), env: &Env, listener: Ref| connect(env, listener))
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_come_in_several_forms() {
        for text in ["_http._tcp", "_http._tcp.", "._http._tcp", "_http._tcp.local.", "_http._tcp,_printer"] {
            assert_eq!(plain(text), "_http._tcp", "{text}");
        }
    }

    #[test]
    fn a_request_hears_what_it_asked_for() {
        let (found, lost) = (News::Found("a".into()), News::Lost("a".into()));
        assert!(concerns(&Wish::All, &found) && concerns(&Wish::All, &lost));
        assert!(
            !concerns(&Wish::Address("a".into()), &found) && !concerns(&Wish::Address("a".into()), &lost)
        );
        assert!(concerns(&Wish::Changes("a".into()), &lost) && !concerns(&Wish::Changes("b".into()), &lost));
    }
}
