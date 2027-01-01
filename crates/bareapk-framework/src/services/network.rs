//! `IConnectivityManager`: one network, which looks as the phone says, or none. Apps hear when it comes, changes and goes.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use bareapk_control::phone::NetworkKind;
use bareapk_control::{Failure, FailureKind, Network, OpenPort, OpenPorts, Phone};
use bareapk_os::{NetworkPolicy, Os, Proxy, ProxyKind};
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::activity::broadcasts::put_int;
use super::activity::pending::fire;
use super::{Context, needs, telephony};
use crate::java;
use crate::phone::network as shown;
use crate::session::{Session, session};

/// `ConnectivityManager.TYPE_*`.
const TYPE_MOBILE: i32 = 0;
const TYPE_WIFI: i32 = 1;
const TYPE_ETHERNET: i32 = 9;
/// `NetworkCapabilities.TRANSPORT_VPN`.
const TRANSPORT_VPN: i32 = 4;
/// Internet, not restricted, trusted, validated, foreground, not congested, not suspended, not managed by a carrier. Each
/// request asks for the last one by itself. 17 is left out: it says that a login page waits.
const CAPABILITIES: [i32; 8] = [12, 13, 14, 16, 19, 20, 21, 28];
const INTERNET: i32 = 12;
/// `NET_CAPABILITY_NOT_METERED`, `NOT_VPN` and `NOT_ROAMING`.
const NOT_METERED: i32 = 11;
const NOT_VPN: i32 = 15;
const NOT_ROAMING: i32 = 18;
/// Messages of `ConnectivityManager.NetworkCallback`.
const AVAILABLE: i32 = 2;
const LOST: i32 = 4;
const UNAVAILABLE: i32 = 5;
const CAPABILITIES_CHANGED: i32 = 6;
const LINK_CHANGED: i32 = 7;
/// `NetworkRequest.Type.LISTEN` and `REQUEST`, by their places.
const LISTEN: i32 = 1;
const REQUEST: i32 = 3;

/// Where the news go.
#[derive(Clone)]
enum To {
    /// `Messenger` of the app.
    Messenger(Arc<Global>),
    /// `PendingIntent`, which hears only once.
    Intent(Arc<Global>),
}

/// Somebody who wants to hear of networks.
struct Listener {
    number: i32,
    /// `NetworkRequest`.
    request: Global,
    to: To,
    /// It hears of each network and not only of the best one.
    is_listener: bool,
    /// The network that it has been told of.
    told: Option<i32>,
}

#[derive(Default)]
struct Listeners {
    all: Vec<Listener>,
    last: i32,
}

/// The listeners of a runtime.
#[derive(Default)]
struct Hub(Mutex<Listeners>);

fn kind(env: &Env) -> NetworkKind {
    shown::now(&session(env).device, env.vm().os())
}

/// The number of a network. Each kind is another one, as on a phone that goes from one to the other.
fn number_of(kind: NetworkKind) -> i32 {
    match kind {
        NetworkKind::Wifi | NetworkKind::None => 100,
        NetworkKind::Mobile => 101,
        NetworkKind::Ethernet => 102,
    }
}

/// `ConnectivityManager.TYPE_*`. `None` when there is no network.
fn type_of(kind: NetworkKind) -> Option<i32> {
    match kind {
        NetworkKind::Mobile => Some(TYPE_MOBILE),
        NetworkKind::Wifi => Some(TYPE_WIFI),
        NetworkKind::Ethernet => Some(TYPE_ETHERNET),
        NetworkKind::None => None,
    }
}

/// How connections of the session leave the computer.
pub(crate) fn policy(network: &Network) -> Result<NetworkPolicy, Failure> {
    let bad = |url: &str| {
        let text = format!(
            "the proxy {url} is not of the form http://host:port or socks5://user:password@host:port"
        );
        Failure::new(FailureKind::InvalidRequest, text)
    };
    Ok(match network {
        Network::Host => NetworkPolicy::Host,
        Network::Off => NetworkPolicy::Off,
        // The address can have a password, so the message has only its host.
        Network::Proxy { url } => {
            let shown = url.rsplit('@').next().unwrap_or_default();
            NetworkPolicy::Proxy(read_proxy(url).ok_or_else(|| bad(shown))?)
        }
    })
}

pub(crate) fn open_ports(who: OpenPorts) -> bareapk_os::OpenPorts {
    match who {
        OpenPorts::Off => bareapk_os::OpenPorts::Off,
        OpenPorts::Computer => bareapk_os::OpenPorts::Computer,
        OpenPorts::Network => bareapk_os::OpenPorts::Network,
    }
}

pub(crate) fn shown_ports(ports: Vec<bareapk_os::OpenPort>) -> Vec<OpenPort> {
    ports.into_iter().map(|port| OpenPort { app: port.app, computer: port.computer }).collect()
}

fn read_proxy(url: &str) -> Option<Proxy> {
    let (scheme, rest) = url.split_once("://")?;
    let kind = match scheme.to_ascii_lowercase().as_str() {
        "http" => ProxyKind::Http,
        "socks5" | "socks5h" | "socks" => ProxyKind::Socks5,
        _ => return None,
    };
    let rest = rest.trim_end_matches('/');
    let (user, address) = rest.rsplit_once('@').map_or((None, rest), |(user, address)| (Some(user), address));
    let (host, port) = address.rsplit_once(':')?;
    let decode = super::provider::decode;
    Some(Proxy {
        kind,
        host: host.trim_matches(['[', ']']).to_owned(),
        port: port.parse().ok()?,
        user: user.map(|u| u.split_once(':').unwrap_or((u, ""))).map(|(u, p)| (decode(u), decode(p))),
    })
}

pub(crate) fn is_online(os: &Os) -> bool {
    !matches!(os.network_policy(), NetworkPolicy::Off)
}

struct Connectivity;

pub(crate) fn network(env: &Env) -> Result<Ref, Thrown> {
    network_of(env, number_of(kind(env)))
}

fn network_of(env: &Env, number: i32) -> Result<Ref, Thrown> {
    env.new_object("android/net/Network", "(I)V", (number,))
}

pub(crate) fn capabilities(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/NetworkCapabilities", "()V", ())?;
    const RESULT: &str = "(I)Landroid/net/NetworkCapabilities;";
    let set = |name: &str, value: i32| env.call::<Ref>(out, name, RESULT, (value,)).map(drop);
    let (session, kind) = (session(env), kind(env));
    let device = &session.device;
    // `NetworkCapabilities.TRANSPORT_*`.
    set(
        "addTransportType",
        match kind {
            NetworkKind::Mobile => 0,
            NetworkKind::Wifi | NetworkKind::None => 1,
            NetworkKind::Ethernet => 3,
        },
    )?;
    let is_vpn = shown::is_vpn(device);
    if is_vpn {
        set("addTransportType", TRANSPORT_VPN)?;
    }
    let is_roaming = kind == NetworkKind::Mobile && shown::is_roaming(device);
    let more = [(NOT_METERED, !shown::is_metered(device)), (NOT_VPN, !is_vpn), (NOT_ROAMING, !is_roaming)];
    let more = more.into_iter().filter(|(_, has)| *has).map(|(capability, _)| capability);
    for capability in CAPABILITIES.into_iter().chain(more) {
        set("addCapability", capability)?;
    }
    let (speed, signal) = match kind {
        NetworkKind::Mobile => (50_000, shown::mobile(device).signal_dbm),
        NetworkKind::Ethernet => (1_000_000, None),
        NetworkKind::Wifi | NetworkKind::None => {
            let wifi = shown::wifi(device);
            (wifi.link_mbps.map_or(100_000, |speed| speed.min(1 << 20) as i32 * 1000), wifi.rssi_dbm)
        }
    };
    for name in ["setLinkDownstreamBandwidthKbps", "setLinkUpstreamBandwidthKbps"] {
        set(name, speed)?;
    }
    if let Some(signal) = signal.filter(|_| !is_vpn) {
        set("setSignalStrength", signal)?;
    }
    if matches!(kind, NetworkKind::Wifi | NetworkKind::None) && !is_vpn {
        // The answer without a question for the place never has the name of the Wi-Fi.
        let types = "(Landroid/net/TransportInfo;)Landroid/net/NetworkCapabilities;";
        env.call::<Ref>(out, "setTransportInfo", types, (super::wifi::info(env, false)?,))?;
    }
    Ok(out)
}

fn link(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/LinkProperties", "()V", ())?;
    let (session, kind) = (session(env), kind(env));
    let device = &session.device;
    let interface = if shown::is_vpn(device) { "tun0" } else { shown::interface(kind) };
    let name = env.new_string(interface)?;
    env.call::<()>(out, "setInterfaceName", "(Ljava/lang/String;)V", (name,))?;
    let own = env.vm().os().interfaces().into_iter().filter(|i| i.name == interface);
    let near: Vec<_> = own.flat_map(|i| i.addresses).collect();
    for &(address, length) in &near {
        let (address, length) = (env.new_inet_address(address, 0)?, i32::from(length));
        let one =
            env.new_object("android/net/LinkAddress", "(Ljava/net/InetAddress;I)V", (address, length))?;
        env.call::<bool>(out, "addLinkAddress", "(Landroid/net/LinkAddress;)Z", (one,))?;
    }
    for server in shown::name_servers(device) {
        let server = env.new_inet_address(server, 0)?;
        env.call::<bool>(out, "addDnsServer", "(Ljava/net/InetAddress;)Z", (server,))?;
    }
    let Some(gateway) = shown::gateway(device) else { return Ok(out) };
    // The way to all addresses, and the one to those that are near. That one needs nobody between.
    let all = if gateway.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let ways = near.into_iter().map(|(ip, length)| (ip, length, None)).chain([(all, 0, Some(gateway))]);
    for (ip, length, over) in ways {
        let types = "(Ljava/net/InetAddress;I)V";
        let to = (env.new_inet_address(ip, 0)?, i32::from(length));
        let to = env.new_object("android/net/IpPrefix", types, to)?;
        let over = over.map_or(Ok(Ref::NULL), |gateway| env.new_inet_address(gateway, 0))?;
        let types = "(Landroid/net/IpPrefix;Ljava/net/InetAddress;Ljava/lang/String;)V";
        let way = env.new_object("android/net/RouteInfo", types, (to, over, name))?;
        env.call::<bool>(out, "addRoute", "(Landroid/net/RouteInfo;)Z", (way,))?;
    }
    Ok(out)
}

/// The addresses of the session on the network, those that others can reach first.
pub(crate) fn addresses(os: &Os) -> Vec<(std::net::IpAddr, i32)> {
    let all = os.interfaces().into_iter().flat_map(|i| i.addresses);
    all.filter(|(ip, _)| !ip.is_loopback()).map(|(ip, length)| (ip, i32::from(length))).collect()
}

impl Connectivity {
    /// Runs `make` when there is a network.
    fn online(env: &Env, make: impl FnOnce(&Env) -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
        if is_online(env.vm().os()) { make(env) } else { Ok(Ref::NULL) }
    }

    fn network(&self, env: &Env) -> Result<Ref, Thrown> {
        Self::online(env, network)
    }

    fn networks(&self, env: &Env) -> Result<Ref, Thrown> {
        let all = is_online(env.vm().os()).then_some(());
        java::array(env, "android/net/Network", all, |()| network(env))
    }

    fn info(&self, env: &Env) -> Result<Ref, Thrown> {
        type_of(kind(env)).map_or(Ok(Ref::NULL), |kind| network_info(env, kind))
    }

    /// Older apps ask for both kinds of a phone, and expect an answer also for the one that is not there.
    fn info_of(&self, env: &Env, kind: i32) -> Result<Ref, Thrown> {
        if Self::types(env).contains(&kind) { network_info(env, kind) } else { Ok(Ref::NULL) }
    }

    fn infos(&self, env: &Env) -> Result<Ref, Thrown> {
        java::array(env, "android/net/NetworkInfo", Self::types(env), |kind| network_info(env, kind))
    }

    /// The kinds of network that the phone can have. One with a cable has it only while it is there.
    fn types(env: &Env) -> Vec<i32> {
        let cable = (kind(env) == NetworkKind::Ethernet).then_some(TYPE_ETHERNET);
        [TYPE_MOBILE, TYPE_WIFI].into_iter().chain(cable).collect()
    }

    fn capabilities(&self, env: &Env, _network: Ref) -> Result<Ref, Thrown> {
        Self::online(env, capabilities)
    }

    fn link(&self, env: &Env) -> Result<Ref, Thrown> {
        Self::online(env, link)
    }

    fn listen(&self, env: &Env, wanted: Ref, messenger: Ref) -> Result<Ref, Thrown> {
        add(env, wanted, LISTEN, To::Messenger(Arc::new(env.global(messenger))), 0)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn request(
        &self,
        env: &Env,
        _uid: i32,
        wanted: Ref,
        kind: i32,
        messenger: Ref,
        timeout: i32,
    ) -> Result<Ref, Thrown> {
        /// `NetworkRequest.Type.TRACK_DEFAULT` and `REQUEST`: an app that only looks, and one that wants a network.
        const LOOKS: i32 = 2;
        const WANTS: i32 = REQUEST;
        let session = session(env);
        match kind {
            LOOKS => needs::check(env, &session, &["ACCESS_NETWORK_STATE"])?,
            WANTS => needs::check(env, &session, &["CHANGE_NETWORK_STATE", "WRITE_SETTINGS"])?,
            _ => {}
        }
        add(env, wanted, kind, To::Messenger(Arc::new(env.global(messenger))), timeout)
    }

    fn listen_later(&self, env: &Env, wanted: Ref, intent: Ref) -> Result<(), Thrown> {
        add(env, wanted, LISTEN, To::Intent(Arc::new(env.global(intent))), 0).map(drop)
    }

    fn request_later(&self, env: &Env, wanted: Ref, intent: Ref) -> Result<Ref, Thrown> {
        needs::check(env, &session(env), &["CHANGE_NETWORK_STATE", "WRITE_SETTINGS"])?;
        add(env, wanted, REQUEST, To::Intent(Arc::new(env.global(intent))), 0)
    }

    fn release_later(&self, env: &Env, intent: Ref) -> Result<(), Thrown> {
        let hub = env.vm().extension::<Hub>();
        let known: Vec<(i32, To)> = hub.0.lock().all.iter().map(|l| (l.number, l.to.clone())).collect();
        for (number, to) in known {
            // An intent is another object each time, and its class knows which ones are equal.
            if let To::Intent(own) = to
                && env.call::<bool>(own.get(env), "equals", "(Ljava/lang/Object;)Z", (intent,))?
            {
                hub.0.lock().all.retain(|l| l.number != number);
            }
        }
        Ok(())
    }

    fn release(&self, env: &Env, request: Ref) -> Result<(), Thrown> {
        let number: i32 = env.field(request, "requestId")?;
        env.vm().extension::<Hub>().0.lock().all.retain(|l| l.number != number);
        Ok(())
    }
}

/// What is asked for the usual network of an app. Each one with a way to the internet will do.
fn any_internet(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/NetworkCapabilities", "()V", ())?;
    env.call::<()>(out, "clearAll", "()V", ())?;
    env.call::<Ref>(out, "addCapability", "(I)Landroid/net/NetworkCapabilities;", (INTERNET,))?;
    Ok(out)
}

/// Adds a listener and tells it of the network if that fits.
fn add(env: &Env, wanted: Ref, place: i32, to: To, timeout: i32) -> Result<Ref, Thrown> {
    let hub = env.vm().extension::<Hub>();
    let number = {
        let mut hub = hub.0.lock();
        hub.last += 1;
        hub.last
    };
    let types: Ref = env.call_static(
        "android/net/NetworkRequest$Type",
        "values",
        "()[Landroid/net/NetworkRequest$Type;",
        (),
    )?;
    let kind = env.elements::<Ref>(types)?.get(place.max(0) as usize);
    let wanted = if wanted.is_null() { any_internet(env)? } else { wanted };
    let types = "(Landroid/net/NetworkCapabilities;IILandroid/net/NetworkRequest$Type;)V";
    let request = env.new_object("android/net/NetworkRequest", types, (wanted, -1, number, kind))?;
    let is_listener = place == LISTEN;
    let listener = Listener { number, request: env.global(request), to, is_listener, told: None };
    hub.0.lock().all.push(listener);
    let fits = is_online(env.vm().os()) && fits(env, request)?;
    if fits {
        tell(env, number, AVAILABLE, None)?;
    } else if timeout > 0 {
        super::alarm::after(env, timeout.into(), move |env| {
            let waits = {
                let hub = env.vm().extension::<Hub>();
                let hub = hub.0.lock();
                hub.all.iter().any(|l| l.number == number && l.told.is_none())
            };
            if waits { tell(env, number, UNAVAILABLE, None) } else { Ok(()) }
        });
    }
    Ok(request)
}

fn fits(env: &Env, request: Ref) -> Result<bool, Thrown> {
    env.call(request, "canBeSatisfiedBy", "(Landroid/net/NetworkCapabilities;)Z", (capabilities(env)?,))
}

/// Sends a message to a listener, with the parts that it reads from it. `of` is the network that the message is about, when that
/// is not the one of now.
fn tell(env: &Env, number: i32, what: i32, of: Option<i32>) -> Result<(), Thrown> {
    let of = of.unwrap_or_else(|| number_of(kind(env)));
    let hub = env.vm().extension::<Hub>();
    let found = {
        let mut hub = hub.0.lock();
        hub.all.iter_mut().find(|l| l.number == number).map(|l| {
            match what {
                AVAILABLE => l.told = Some(of),
                LOST if l.told == Some(of) => l.told = None,
                _ => {}
            }
            (l.request.get(env), l.to.clone())
        })
    };
    let Some((request, to)) = found else { return Ok(()) };
    let messenger = match to {
        To::Messenger(messenger) => messenger.get(env),
        To::Intent(_) if what != AVAILABLE => return Ok(()),
        To::Intent(intent) => {
            // It hears of a network once.
            hub.0.lock().all.retain(|l| l.number != number);
            return fire(env, intent.get(env), |extras| {
                let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
                let put = |name: &str, object: Ref| {
                    let name = env.new_string(&format!("android.net.extra.{name}"))?;
                    env.call::<Ref>(extras, "putExtra", types, (name, object)).map(drop)
                };
                put("NETWORK", network(env)?)?;
                put("NETWORK_REQUEST", request)
            });
        }
    };
    let message: Ref = env.call_static("android/os/Message", "obtain", "()Landroid/os/Message;", ())?;
    env.set_field(message, "what", what)?;
    let data = env.new_object("android/os/Bundle", "()V", ())?;
    let put = |name: &str, object: Ref| {
        let types = "(Ljava/lang/String;Landroid/os/Parcelable;)V";
        env.call::<()>(data, "putParcelable", types, (env.new_string(name)?, object))
    };
    put("NetworkRequest", request)?;
    if what != UNAVAILABLE {
        put("Network", network_of(env, of)?)?;
    }
    if matches!(what, AVAILABLE | CAPABILITIES_CHANGED) {
        put("NetworkCapabilities", capabilities(env)?)?;
    }
    if matches!(what, AVAILABLE | LINK_CHANGED) {
        put("LinkProperties", link(env)?)?;
    }
    env.call::<()>(message, "setData", "(Landroid/os/Bundle;)V", (data,))?;
    // An app that has gone away does not listen any more.
    env.ignore(env.call::<()>(messenger, "send", "(Landroid/os/Message;)V", (message,)));
    Ok(())
}

/// Changes the network of a running session. Nothing goes the old way after this.
pub(crate) fn change(session: &Session, os: &Os, phone: &Phone, policy: NetworkPolicy) {
    shown::apply(os, phone, policy);
    // All processes have one network, and each has searches of its own.
    session.processes.runtimes().iter().for_each(super::discovery::network_changed);
}

/// Tells those who listen in this runtime what the network is now: another one, the same with other properties, or none.
pub(crate) fn tell_change(env: &Env) -> Result<(), Thrown> {
    let now = kind(env);
    let (is_online, own) = (now != NetworkKind::None, number_of(now));
    let hub = env.vm().extension::<Hub>();
    let listeners: Vec<(i32, bool, Option<i32>)> =
        hub.0.lock().all.iter().map(|l| (l.number, l.is_listener, l.told)).collect();
    for (number, is_listener, told) in listeners {
        let request = {
            let hub = hub.0.lock();
            hub.all.iter().find(|l| l.number == number).map(|l| l.request.get(env))
        };
        // It can have gone while another one heard the news.
        let Some(request) = request else { continue };
        let fits = is_online && fits(env, request)?;
        match told {
            Some(old) if fits && old == own => {
                tell(env, number, CAPABILITIES_CHANGED, None)?;
                tell(env, number, LINK_CHANGED, None)?;
            }
            Some(old) if fits => {
                // Who wants only the best network hears of the new one and not of the end of the old one.
                tell(env, number, AVAILABLE, None)?;
                if is_listener {
                    tell(env, number, LOST, Some(old))?;
                }
            }
            Some(old) => tell(env, number, LOST, Some(old))?,
            None if fits => tell(env, number, AVAILABLE, None)?,
            None => {}
        }
    }
    super::jobs::look_again(env)
}

/// Sends the broadcasts about the network to all apps.
pub(crate) fn announce(env: &Env) -> Result<(), Thrown> {
    for action in STATES {
        let broadcasts = super::activity::broadcasts::broadcasts(env);
        broadcasts.send_system(env, action, |intent| describe(env, action, intent))?;
    }
    Ok(())
}

/// `NetworkInfo` of one kind of network, which is the one in use or not there.
fn network_info(env: &Env, kind: i32) -> Result<Ref, Thrown> {
    let name = match kind {
        TYPE_MOBILE => "MOBILE",
        TYPE_ETHERNET => "ETHERNET",
        _ => "WIFI",
    };
    let (session, text) = (session(env), "(IILjava/lang/String;Ljava/lang/String;)V");
    let is_online = type_of(self::kind(env)) == Some(kind);
    let (subtype, subname) =
        if kind == TYPE_MOBILE && is_online { telephony::network_type(&session.device) } else { (0, "") };
    let names = (env.new_string(name)?, env.new_string(subname)?);
    let out = env.new_object("android/net/NetworkInfo", text, (kind, subtype, names.0, names.1))?;
    let state = if is_online { "CONNECTED" } else { "DISCONNECTED" };
    let state = env.static_field::<Ref>("android/net/NetworkInfo$DetailedState", state)?;
    let text = "(Landroid/net/NetworkInfo$DetailedState;Ljava/lang/String;Ljava/lang/String;)V";
    env.call::<()>(out, "setDetailedState", text, (state, Ref::NULL, Ref::NULL))?;
    env.call::<()>(out, "setIsAvailable", "(Z)V", (is_online,))?;
    if kind == TYPE_MOBILE {
        env.call::<()>(out, "setRoaming", "(Z)V", (is_online && shown::is_roaming(&session.device),))?;
    }
    Ok(out)
}

const CONNECTIVITY_CHANGE: &str = "android.net.conn.CONNECTIVITY_CHANGE";
/// Broadcasts with the state of the network. Each new receiver gets the last one at once.
pub(super) const STATES: [&str; 2] = [CONNECTIVITY_CHANGE, "android.net.wifi.STATE_CHANGE"];

/// Puts what a phone says about the network into one of these intents.
pub(super) fn describe(env: &Env, action: &str, intent: Ref) -> Result<(), Thrown> {
    let is_online = is_online(env.vm().os());
    // What was there says that it has gone, and a phone for Wi-Fi alone never had another one.
    let kind =
        if action == CONNECTIVITY_CHANGE { type_of(kind(env)).unwrap_or(TYPE_WIFI) } else { TYPE_WIFI };
    let info = network_info(env, kind)?;
    let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "putExtra", types, (env.new_string("networkInfo")?, info))?;
    if action != CONNECTIVITY_CHANGE {
        return Ok(());
    }
    put_int(env, intent, "networkType", kind)?;
    put_int(env, intent, "inetCondition", if is_online { 100 } else { 0 })?;
    if !is_online {
        let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", types, (env.new_string("noConnectivity")?, true))?;
    }
    Ok(())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type C = Connectivity;
    context
        .service(Connectivity)
        .method("getActiveNetwork", C::network)
        .method("getActiveNetworkInfo", C::info)
        .method("getNetworkInfo", C::info_of)
        .method("getNetworkInfoForUid", C::info)
        .method("getAllNetworkInfo", C::infos)
        .method("getAllNetworks", C::networks)
        .method("getNetworkForType", |c: &C, env: &Env, wanted: i32| {
            if type_of(kind(env)) == Some(wanted) { c.network(env) } else { Ok(Ref::NULL) }
        })
        .method("getNetworkCapabilities", C::capabilities)
        .method("getActiveLinkProperties", C::link)
        .method("getLinkProperties", C::link)
        .method("listenForNetwork", C::listen)
        .method("requestNetwork", C::request)
        .method("releaseNetworkRequest", C::release)
        .method("pendingListenForNetwork", C::listen_later)
        .method("pendingRequestForNetwork", C::request_later)
        .method("releasePendingNetworkRequest", C::release_later)
        .method("isActiveNetworkMetered", |_: &C, env: &Env| {
            is_online(env.vm().os()) && shown::is_metered(&session(env).device)
        })
        .method("isDefaultNetworkActive", |_: &C, env: &Env| is_online(env.vm().os()))
        .method("isNetworkSupported", |_: &C, env: &Env, kind: i32| {
            kind == TYPE_WIFI
                || kind == TYPE_MOBILE && telephony::has_modem(&session(env).device)
                || type_of(self::kind(env)) == Some(kind)
        })
        // `RESTRICT_BACKGROUND_STATUS_DISABLED`.
        .method("getRestrictBackgroundStatusByCaller", |_: &C, _: &Env| 1)
        .method("getMultipathPreference", |_: &C, _: &Env| 0)
        .method("getProxyForNetwork", |_: &C, _: &Env| Ref::NULL)
        .method("getGlobalProxy", |_: &C, _: &Env| Ref::NULL)
        .method("reportNetworkConnectivity", |_: &C, _: &Env| {})
        .method("registerNetworkActivityListener", |_: &C, _: &Env| {})
        .method("unregisterNetworkActivityListener", |_: &C, _: &Env| {})
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_proxies() {
        let proxy = read_proxy("socks5://me:p%40ss@example.org:1080/").unwrap();
        assert_eq!((proxy.kind, proxy.host.as_str(), proxy.port), (ProxyKind::Socks5, "example.org", 1080));
        assert_eq!(proxy.user, Some(("me".into(), "p@ss".into())));
        assert_eq!(read_proxy("http://[::1]:3128").unwrap().host, "::1");
        assert!(read_proxy("ftp://a:1").is_none() && read_proxy("http://a").is_none());
    }

    #[test]
    fn errors_have_no_password() {
        let error = policy(&Network::Proxy { url: "ftp://me:secret@host:1".into() }).unwrap_err();
        assert!(error.message.contains("host:1") && !error.message.contains("secret"));
    }
}
