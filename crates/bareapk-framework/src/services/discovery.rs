//! `INsdManager`: what other devices offer on the local network, and what the app offers there. The computer asks and answers
//! with multicast DNS, as a phone does.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Weak};

use bareapk_os::NetworkPolicy;
use bareapk_vm::{Env, Global, Ref, Thrown, Value, Vm};
use mdns_sd::{
    IfKind, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo, TxtProperty, instance_name_unescaped,
};
use parking_lot::Mutex;

use super::{Context, network};
use crate::callback::callback;
use crate::java;
use crate::natives::os::looper;
use crate::session::session;

const CONNECTOR: &str = "android/net/connectivity/android/net/nsd/INsdServiceConnector";
const INFO: &str = "android/net/nsd/NsdServiceInfo";
/// `NsdManager.FAILURE_INTERNAL_ERROR` and `FAILURE_OPERATION_NOT_RUNNING`.
const FAILED: i32 = 0;
const NOT_RUNNING: i32 = 5;
/// The domain of multicast DNS.
const DOMAIN: &str = ".local.";
/// Name of this device on the network. The network changes it when another device has it already.
const HOST: &str = "bareapk.local.";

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
    known: BTreeMap<String, Option<Arc<ResolvedService>>>,
    asks: Vec<Ask>,
}

/// What a request hears.
#[derive(Clone)]
enum News {
    Found(String),
    Resolved(Arc<ResolvedService>),
    Lost(String),
}

#[derive(Default)]
struct State {
    daemon: Option<ServiceDaemon>,
    /// By type, for example `_http._tcp`.
    searches: HashMap<String, Search>,
    /// Services of the app by the number of the request, as the full names of the network.
    own: HashMap<i32, String>,
}

/// The network services of a runtime.
#[derive(Default)]
struct Hub(Mutex<State>);

/// The network of the device has changed. Without that of the computer, nothing is searched or offered any more.
pub(super) fn network_changed(env: &Env) {
    if matches!(env.vm().os().network_policy(), NetworkPolicy::Host) {
        return;
    }
    let old = std::mem::take(&mut *env.vm().extension::<Hub>().0.lock());
    if let Some(daemon) = old.daemon {
        // It ends its thread, and with it those that wait for news.
        let _ = daemon.shutdown();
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
        (Wish::Address(name) | Wish::Changes(name), News::Resolved(service)) => {
            *name == instance_name_unescaped(&service.fullname)
        }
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
fn full_info(env: &Env, kind: &str, service: &ResolvedService) -> Result<Ref, Thrown> {
    // The platform puts the dot in front here, and behind the type of a service that it found.
    let out = info(env, &instance_name_unescaped(&service.fullname), &format!(".{kind}"))?;
    env.call::<()>(out, "setPort", "(I)V", (i32::from(service.port),))?;
    let mut all: Vec<_> = service.addresses.iter().map(|a| a.to_ip_addr()).collect();
    // Old apps read only the first one and cannot use the longer form.
    all.sort_by_key(|ip| (ip.is_loopback(), ip.is_ipv6(), *ip));
    let has_list = env.class_of(out).declared_methods().iter().any(|m| m.name() == "setHostAddresses");
    if has_list {
        let list = java::list(env, all, |ip| env.new_inet_address(ip, 0))?;
        env.call::<()>(out, "setHostAddresses", "(Ljava/util/List;)V", (list,))?;
    } else if let Some(ip) = all.first() {
        env.call::<()>(out, "setHost", "(Ljava/net/InetAddress;)V", (env.new_inet_address(*ip, 0)?,))?;
    }
    for one in service.txt_properties.iter() {
        let value = match one.val() {
            Some(bytes) => env.new_array_from(&bytes.iter().map(|b| *b as i8).collect::<Vec<_>>())?,
            None => Ref::NULL,
        };
        let types = "(Ljava/lang/String;[B)V";
        // A key that the platform does not allow is left out.
        env.ignore(env.call::<()>(out, "setAttribute", types, (env.new_string(one.key())?, value)));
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
    fn heard(&self, vm: &Arc<Vm>, kind: &str, event: ServiceEvent) {
        let news = match event {
            ServiceEvent::ServiceFound(_, name) => News::Found(instance_name_unescaped(&name)),
            ServiceEvent::ServiceResolved(service) => News::Resolved(Arc::new(*service)),
            ServiceEvent::ServiceRemoved(_, name) => News::Lost(instance_name_unescaped(&name)),
            _ => return,
        };
        let asks: Vec<Ask> = {
            let mut state = self.0.lock();
            let Some(search) = state.searches.get_mut(kind) else { return };
            let is_new = match &news {
                News::Found(name) if search.known.contains_key(name) => false,
                News::Found(name) => search.known.insert(name.clone(), None).is_none(),
                News::Resolved(service) => {
                    let name = instance_name_unescaped(&service.fullname);
                    search.known.insert(name, Some(service.clone()));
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
            state.searches.remove(kind);
            if let Some(daemon) = &state.daemon {
                // A search that is gone already has the same end.
                let _ = daemon.stop_browse(&format!("{kind}{DOMAIN}"));
            }
        }
    }

    /// The part of the computer that talks to the network. The first request starts it.
    fn daemon(&self, env: &Env) -> Option<ServiceDaemon> {
        if !matches!(env.vm().os().network_policy(), NetworkPolicy::Host) {
            // Multicast does not go through a proxy, and nothing leaves a session that is offline.
            return None;
        }
        let mut state = self.0.lock();
        if state.daemon.is_none() {
            let new = match ServiceDaemon::new() {
                Ok(new) => new,
                Err(e) => {
                    session(env).log_error("NsdService", &format!("no search on the network: {e}"));
                    return None;
                }
            };
            // Another session on this computer is found without a network too.
            let _ = new.enable_interface(IfKind::LoopbackV4);
            let kept = new.clone();
            session(env).at_end(move || {
                // It tells other devices that the services of the app are gone, and ends its thread.
                let _ = kept.shutdown();
            });
            state.daemon = Some(new);
        }
        state.daemon.clone()
    }

    /// Adds a request to the search for its type. Gives false if there is no network to search.
    fn ask(&self, env: &Env, kind: &str, ask: Ask) -> Result<bool, Thrown> {
        let Some(daemon) = self.daemon(env) else { return Ok(false) };
        let known: Vec<News> = {
            let mut state = self.0.lock();
            let is_first = !state.searches.contains_key(kind);
            if is_first {
                let Ok(events) = daemon.browse(&format!("{kind}{DOMAIN}")) else { return Ok(false) };
                let (vm, own): (Weak<Vm>, String) = (Arc::downgrade(env.vm()), kind.to_owned());
                let listen = move || {
                    while let Ok(event) = events.recv() {
                        let Some(vm) = vm.upgrade() else { return };
                        vm.extension::<Hub>().heard(&vm, &own, event);
                    }
                };
                if std::thread::Builder::new().name("discovery".into()).spawn(listen).is_err() {
                    return Ok(false);
                }
            }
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
        known.iter().try_for_each(|news| tell(env, &ask, kind, news))?;
        Ok(true)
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
        let Some(daemon) = self.daemon(env) else { return Ok(false) };
        let text = |name: &str| {
            java::string(env, env.call(service, name, "()Ljava/lang/String;", ())?)
                .map(Option::unwrap_or_default)
        };
        let (name, kind) = (text("getServiceName")?, text("getServiceType")?);
        let port: i32 = env.call(service, "getPort", "()I", ())?;
        let mut attributes: Vec<TxtProperty> = Vec::new();
        let map: Ref = env.call(service, "getAttributes", "()Ljava/util/Map;", ())?;
        java::for_each_entry(env, map, |key, value| {
            let key = env.string(key)?;
            attributes.push(if value.is_null() {
                TxtProperty::from(key.as_str())
            } else {
                let bytes: Vec<u8> = env.read_array::<i8>(value)?.into_iter().map(|b| b as u8).collect();
                TxtProperty::from((key, bytes))
            });
            Ok(())
        })?;
        let Ok(port) = u16::try_from(port) else { return Ok(false) };
        let made = ServiceInfo::new(&format!("{}{DOMAIN}", plain(&kind)), &name, HOST, (), port, attributes);
        let made = made.map(ServiceInfo::enable_addr_auto);
        let done = made.and_then(|made| {
            let full = made.get_fullname().to_owned();
            daemon.register(made).map(|()| full)
        });
        match done {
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
        state.daemon.as_ref().is_some_and(|daemon| daemon.unregister(&full).is_ok())
    }
}

/// `INsdServiceConnector` for one `NsdManager`.
fn connect(env: &Env, listener: Ref) -> Result<Ref, Thrown> {
    let listener = Arc::new(env.global(listener));
    callback(env, CONNECTOR, move |env, call| {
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
                // The app hears of the start before it hears of the first service.
                if hub.daemon(env).is_none() {
                    failed("onDiscoverServicesFailed")?;
                } else {
                    env.call::<()>(to, "onDiscoverServicesStarted", WITH_INFO, (key, service))?;
                    hub.ask(env, &kind, ask(Wish::All))?;
                }
            }
            "resolveService" => {
                let (_, name, kind) = service(env)?;
                if !hub.ask(env, &kind, ask(Wish::Address(name)))? {
                    failed("onResolveServiceFailed")?;
                }
            }
            "registerServiceInfoCallback" => {
                let (_, name, kind) = service(env)?;
                if !hub.ask(env, &kind, ask(Wish::Changes(name)))? {
                    failed("onServiceInfoCallbackRegistrationFailed")?;
                }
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
