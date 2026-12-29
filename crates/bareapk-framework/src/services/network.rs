//! `IConnectivityManager`: one network, which is that of the host, or none.

use std::sync::Arc;

use bareapk_control::Network;
use bareapk_vm::{Env, Ref, Service, Thrown};

use super::Context;
use crate::java;
use crate::session::Session;

const NETWORK: i32 = 100;
/// `ConnectivityManager.TYPE_WIFI` and `NetworkCapabilities.TRANSPORT_WIFI`.
const TYPE_WIFI: i32 = 1;
const TRANSPORT_WIFI: i32 = 1;
/// Not metered, internet, not restricted, trusted, no VPN, validated, no portal, not roaming, foreground, not congested,
/// not suspended.
const CAPABILITIES: [i32; 11] = [11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21];

struct Connectivity(Arc<Session>);

impl Connectivity {
    fn is_online(&self) -> bool {
        self.0.options.network != Network::Off
    }

    /// Runs `make` when there is a network.
    fn online(&self, make: impl FnOnce() -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
        if self.is_online() { make() } else { Ok(Ref::NULL) }
    }

    fn network(&self, env: &Env) -> Result<Ref, Thrown> {
        self.online(|| env.new_object("android/net/Network", "(I)V", (NETWORK,)))
    }

    fn networks(&self, env: &Env) -> Result<Ref, Thrown> {
        let all = self.is_online().then_some(());
        java::array(env, "android/net/Network", all, |()| self.network(env))
    }

    fn info(&self, env: &Env) -> Result<Ref, Thrown> {
        self.online(|| {
            let (name, none) = (env.new_string("WIFI")?, env.new_string("")?);
            let text = "(IILjava/lang/String;Ljava/lang/String;)V";
            let out = env.new_object("android/net/NetworkInfo", text, (TYPE_WIFI, 0, name, none))?;
            let connected = env.static_field::<Ref>("android/net/NetworkInfo$DetailedState", "CONNECTED")?;
            let text = "(Landroid/net/NetworkInfo$DetailedState;Ljava/lang/String;Ljava/lang/String;)V";
            env.call::<()>(out, "setDetailedState", text, (connected, Ref::NULL, Ref::NULL))?;
            env.call::<()>(out, "setIsAvailable", "(Z)V", (true,))?;
            Ok(out)
        })
    }

    fn info_of(&self, env: &Env, kind: i32) -> Result<Ref, Thrown> {
        if kind == TYPE_WIFI { self.info(env) } else { Ok(Ref::NULL) }
    }

    fn capabilities(&self, env: &Env, _network: Ref) -> Result<Ref, Thrown> {
        self.online(|| {
            let out = env.new_object("android/net/NetworkCapabilities", "()V", ())?;
            const RESULT: &str = "(I)Landroid/net/NetworkCapabilities;";
            env.call::<Ref>(out, "addTransportType", RESULT, (TRANSPORT_WIFI,))?;
            for capability in CAPABILITIES {
                env.call::<Ref>(out, "addCapability", RESULT, (capability,))?;
            }
            for name in ["setLinkDownstreamBandwidthKbps", "setLinkUpstreamBandwidthKbps"] {
                env.call::<Ref>(out, name, RESULT, (100_000,))?;
            }
            Ok(out)
        })
    }

    fn link(&self, env: &Env) -> Result<Ref, Thrown> {
        self.online(|| {
            let out = env.new_object("android/net/LinkProperties", "()V", ())?;
            let name = env.new_string("wlan0")?;
            env.call::<()>(out, "setInterfaceName", "(Ljava/lang/String;)V", (name,))?;
            Ok(out)
        })
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type C = Connectivity;
    Service::new(
        context.class,
        "android/os/Binder",
        &[context.interface],
        Connectivity(context.session.clone()),
    )
    .method("getActiveNetwork", C::network)
    .method("getActiveNetworkInfo", C::info)
    .method("getNetworkInfo", C::info_of)
    .method("getNetworkInfoForUid", C::info)
    .method("getAllNetworks", C::networks)
    .method("getNetworkCapabilities", C::capabilities)
    .method("getActiveLinkProperties", C::link)
    .method("getLinkProperties", C::link)
    .method("isActiveNetworkMetered", |_: &C, _: &Env| false)
    .method("isDefaultNetworkActive", |c: &C, _: &Env| c.is_online())
    .method("isNetworkSupported", |_: &C, _: &Env, kind: i32| kind == TYPE_WIFI)
    // `RESTRICT_BACKGROUND_STATUS_DISABLED`.
    .method("getRestrictBackgroundStatusByCaller", |_: &C, _: &Env| 1)
    .method("getProxyForNetwork", |_: &C, _: &Env| Ref::NULL)
    .method("getGlobalProxy", |_: &C, _: &Env| Ref::NULL)
    .build(env)
}
