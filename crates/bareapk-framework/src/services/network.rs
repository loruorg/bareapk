//! `IConnectivityManager`: one network, which is that of the host, or none. Apps hear when it comes and goes.

use std::sync::Arc;

use bareapk_control::{Failure, FailureKind, Network, OpenPort, OpenPorts};
use bareapk_os::{NetworkPolicy, Os, Proxy, ProxyKind};
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::activity::broadcasts::put_int;
use super::activity::pending::fire;
use super::{Context, needs};
use crate::java;
use crate::session::Session;

const NETWORK: i32 = 100;
/// `ConnectivityManager.TYPE_WIFI` and `NetworkCapabilities.TRANSPORT_WIFI`.
const TYPE_WIFI: i32 = 1;
/// `ConnectivityManager.TYPE_MOBILE`.
const TYPE_MOBILE: i32 = 0;
const TRANSPORT_WIFI: i32 = 1;
/// Not metered, internet, not restricted, trusted, no VPN, validated, not roaming, foreground, not congested, not suspended,
/// not managed by a carrier. Each request asks for the last one by itself. 17 is left out: it says that a login page waits.
const CAPABILITIES: [i32; 11] = [11, 12, 13, 14, 15, 16, 18, 19, 20, 21, 28];
/// Messages of `ConnectivityManager.NetworkCallback`.
const AVAILABLE: i32 = 2;
const LOST: i32 = 4;
const UNAVAILABLE: i32 = 5;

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
    /// If it has been told of the network.
    told: bool,
}

#[derive(Default)]
struct Listeners {
    all: Vec<Listener>,
    last: i32,
}

/// The listeners of a runtime.
#[derive(Default)]
struct Hub(Mutex<Listeners>);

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
    env.new_object("android/net/Network", "(I)V", (NETWORK,))
}

pub(crate) fn capabilities(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/NetworkCapabilities", "()V", ())?;
    const RESULT: &str = "(I)Landroid/net/NetworkCapabilities;";
    env.call::<Ref>(out, "addTransportType", RESULT, (TRANSPORT_WIFI,))?;
    for capability in CAPABILITIES {
        env.call::<Ref>(out, "addCapability", RESULT, (capability,))?;
    }
    for name in ["setLinkDownstreamBandwidthKbps", "setLinkUpstreamBandwidthKbps"] {
        env.call::<Ref>(out, name, RESULT, (100_000,))?;
    }
    let types = "(Landroid/net/TransportInfo;)Landroid/net/NetworkCapabilities;";
    env.call::<Ref>(out, "setTransportInfo", types, (super::wifi::info(env)?,))?;
    Ok(out)
}

fn link(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/LinkProperties", "()V", ())?;
    let name = env.new_string("wlan0")?;
    env.call::<()>(out, "setInterfaceName", "(Ljava/lang/String;)V", (name,))?;
    for (address, length) in addresses(env.vm().os()) {
        let address = env.new_inet_address(address, 0)?;
        let one =
            env.new_object("android/net/LinkAddress", "(Ljava/net/InetAddress;I)V", (address, length))?;
        env.call::<bool>(out, "addLinkAddress", "(Landroid/net/LinkAddress;)Z", (one,))?;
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
        Self::online(env, |env| network_info(env, TYPE_WIFI))
    }

    /// Older apps ask for both kinds of a phone, and expect an answer also for the one that is not there.
    fn info_of(&self, env: &Env, kind: i32) -> Result<Ref, Thrown> {
        if [TYPE_WIFI, TYPE_MOBILE].contains(&kind) { network_info(env, kind) } else { Ok(Ref::NULL) }
    }

    fn infos(&self, env: &Env) -> Result<Ref, Thrown> {
        java::array(env, "android/net/NetworkInfo", [TYPE_MOBILE, TYPE_WIFI], |kind| network_info(env, kind))
    }

    fn capabilities(&self, env: &Env, _network: Ref) -> Result<Ref, Thrown> {
        Self::online(env, capabilities)
    }

    fn link(&self, env: &Env) -> Result<Ref, Thrown> {
        Self::online(env, link)
    }

    fn listen(&self, env: &Env, wanted: Ref, messenger: Ref) -> Result<Ref, Thrown> {
        // `NetworkRequest.Type.LISTEN`.
        add(env, wanted, 1, To::Messenger(Arc::new(env.global(messenger))), 0)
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
        const WANTS: i32 = 3;
        let session = crate::session::session(env);
        match kind {
            LOOKS => needs::check(env, &session, &["ACCESS_NETWORK_STATE"])?,
            WANTS => needs::check(env, &session, &["CHANGE_NETWORK_STATE", "WRITE_SETTINGS"])?,
            _ => {}
        }
        add(env, wanted, kind, To::Messenger(Arc::new(env.global(messenger))), timeout)
    }

    fn listen_later(&self, env: &Env, wanted: Ref, intent: Ref) -> Result<(), Thrown> {
        add(env, wanted, 1, To::Intent(Arc::new(env.global(intent))), 0).map(drop)
    }

    fn request_later(&self, env: &Env, wanted: Ref, intent: Ref) -> Result<Ref, Thrown> {
        needs::check(env, &crate::session::session(env), &["CHANGE_NETWORK_STATE", "WRITE_SETTINGS"])?;
        // `NetworkRequest.Type.REQUEST`.
        add(env, wanted, 3, To::Intent(Arc::new(env.global(intent))), 0)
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

/// Adds a listener and tells it of the network if that fits.
fn add(env: &Env, wanted: Ref, kind: i32, to: To, timeout: i32) -> Result<Ref, Thrown> {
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
    let kind = env.elements::<Ref>(types)?.get(kind.max(0) as usize);
    let wanted = if wanted.is_null() { capabilities(env)? } else { wanted };
    let types = "(Landroid/net/NetworkCapabilities;IILandroid/net/NetworkRequest$Type;)V";
    let request = env.new_object("android/net/NetworkRequest", types, (wanted, -1, number, kind))?;
    let listener = Listener { number, request: env.global(request), to, told: false };
    hub.0.lock().all.push(listener);
    let fits = is_online(env.vm().os()) && fits(env, request)?;
    if fits {
        tell(env, number, AVAILABLE)?;
    } else if timeout > 0 {
        super::alarm::after(env, timeout.into(), move |env| {
            let waits = {
                let hub = env.vm().extension::<Hub>();
                let hub = hub.0.lock();
                hub.all.iter().any(|l| l.number == number && !l.told)
            };
            if waits { tell(env, number, UNAVAILABLE) } else { Ok(()) }
        });
    }
    Ok(request)
}

fn fits(env: &Env, request: Ref) -> Result<bool, Thrown> {
    env.call(request, "canBeSatisfiedBy", "(Landroid/net/NetworkCapabilities;)Z", (capabilities(env)?,))
}

/// Sends a message to a listener, with the parts that it reads from it.
fn tell(env: &Env, number: i32, what: i32) -> Result<(), Thrown> {
    let hub = env.vm().extension::<Hub>();
    let found = {
        let mut hub = hub.0.lock();
        hub.all.iter_mut().find(|l| l.number == number).map(|l| {
            l.told = what == AVAILABLE;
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
        put("Network", network(env)?)?;
    }
    if what == AVAILABLE {
        put("NetworkCapabilities", capabilities(env)?)?;
        put("LinkProperties", link(env)?)?;
    }
    env.call::<()>(message, "setData", "(Landroid/os/Bundle;)V", (data,))?;
    // An app that has gone away does not listen any more.
    env.ignore(env.call::<()>(messenger, "send", "(Landroid/os/Message;)V", (message,)));
    Ok(())
}

/// Changes the network of a running session. Nothing goes the old way after this.
pub(crate) fn change(session: &Session, os: &Os, policy: NetworkPolicy) {
    os.set_network_policy(policy);
    // All processes have one network, and each has searches of its own.
    session.processes.runtimes().iter().for_each(super::discovery::network_changed);
}

/// Tells the app that it has a network now, or none any more, if that is another state than before.
pub(crate) fn tell_change(env: &Env, was_online: bool) -> Result<(), Thrown> {
    let now = is_online(env.vm().os());
    if was_online == now {
        return Ok(());
    }
    let hub = env.vm().extension::<Hub>();
    let listeners: Vec<(i32, bool)> = hub.0.lock().all.iter().map(|l| (l.number, l.told)).collect();
    for (number, told) in listeners {
        if now {
            let request = {
                let hub = hub.0.lock();
                hub.all.iter().find(|l| l.number == number).map(|l| l.request.get(env))
            };
            if let Some(request) = request
                && fits(env, request)?
            {
                tell(env, number, AVAILABLE)?;
            }
        } else if told {
            tell(env, number, LOST)?;
        }
    }
    for action in STATES {
        let broadcasts = super::activity::broadcasts::broadcasts(env);
        broadcasts.send_system(env, action, |intent| describe(env, action, intent))?;
    }
    Ok(())
}

/// `NetworkInfo` of the wireless network, which stands for that of the host, or of the one that is never there.
fn network_info(env: &Env, kind: i32) -> Result<Ref, Thrown> {
    let is_wifi = kind == TYPE_WIFI;
    let name = env.new_string(if is_wifi { "WIFI" } else { "MOBILE" })?;
    let text = "(IILjava/lang/String;Ljava/lang/String;)V";
    let out = env.new_object("android/net/NetworkInfo", text, (kind, 0, name, env.new_string("")?))?;
    let is_online = is_wifi && is_online(env.vm().os());
    let state = if is_online { "CONNECTED" } else { "DISCONNECTED" };
    let state = env.static_field::<Ref>("android/net/NetworkInfo$DetailedState", state)?;
    let text = "(Landroid/net/NetworkInfo$DetailedState;Ljava/lang/String;Ljava/lang/String;)V";
    env.call::<()>(out, "setDetailedState", text, (state, Ref::NULL, Ref::NULL))?;
    env.call::<()>(out, "setIsAvailable", "(Z)V", (is_online,))?;
    Ok(out)
}

const CONNECTIVITY_CHANGE: &str = "android.net.conn.CONNECTIVITY_CHANGE";
/// Broadcasts with the state of the network. Each new receiver gets the last one at once.
pub(super) const STATES: [&str; 2] = [CONNECTIVITY_CHANGE, "android.net.wifi.STATE_CHANGE"];

/// Puts what a phone says about the network into one of these intents.
pub(super) fn describe(env: &Env, action: &str, intent: Ref) -> Result<(), Thrown> {
    let is_online = is_online(env.vm().os());
    let info = network_info(env, TYPE_WIFI)?;
    let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "putExtra", types, (env.new_string("networkInfo")?, info))?;
    if action != CONNECTIVITY_CHANGE {
        return Ok(());
    }
    put_int(env, intent, "networkType", TYPE_WIFI)?;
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
        .method(
            "getNetworkForType",
            |c: &C, env: &Env, kind: i32| {
                if kind == TYPE_WIFI { c.network(env) } else { Ok(Ref::NULL) }
            },
        )
        .method("getNetworkCapabilities", C::capabilities)
        .method("getActiveLinkProperties", C::link)
        .method("getLinkProperties", C::link)
        .method("listenForNetwork", C::listen)
        .method("requestNetwork", C::request)
        .method("releaseNetworkRequest", C::release)
        .method("pendingListenForNetwork", C::listen_later)
        .method("pendingRequestForNetwork", C::request_later)
        .method("releasePendingNetworkRequest", C::release_later)
        .method("isActiveNetworkMetered", |_: &C, _: &Env| false)
        .method("isDefaultNetworkActive", |_: &C, env: &Env| is_online(env.vm().os()))
        .method("isNetworkSupported", |_: &C, _: &Env, kind: i32| kind == TYPE_WIFI)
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
