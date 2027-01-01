//! `IMediaRouterService`: where the sound goes. This device has its speaker, and a headset when the phone has one.

use bareapk_vm::{Env, Ref, Thrown};

use super::given::Audience;
use super::{Context, audio};
use crate::java;
use crate::natives::media::outlets;
use crate::system::ui::resource;

/// Who offers the speaker. The names of the route and of its session begin with it.
const PROVIDER: &str = "android/.SystemMediaRoute2Provider";
const ROUTE: &str = "DEVICE_ROUTE";
const SESSION: &str = "SYSTEM_SESSION";
/// What the speaker is good for, as `MediaRoute2Info.FEATURE_*`.
const FEATURES: [&str; 3] = ["LIVE_AUDIO", "LIVE_VIDEO", "LOCAL_PLAYBACK"];
/// `MediaRoute2Info.TYPE_BUILTIN_SPEAKER` and `TYPE_WIRED_HEADPHONES`.
const SPEAKER: i32 = 2;
const HEADSET: i32 = 4;
/// `MediaRoute2Info.CONNECTION_STATE_CONNECTED`.
const CONNECTED: i32 = 2;
/// `MediaRoute2Info.PLAYBACK_VOLUME_VARIABLE`.
const VARIABLE: i32 = 1;
/// `AudioManager.STREAM_MUSIC`.
const MUSIC: i32 = 3;

fn volume(env: &Env) -> Result<i32, Thrown> {
    env.call(super::interface(env, "audio")?, "getStreamVolume", "(I)I", (MUSIC,))
}

/// Gives a builder the numbers that a route and a session have in common.
fn describe(env: &Env, builder: Ref, class: &str) -> Result<(), Thrown> {
    let int =
        |name: &str, value: i32| env.call::<Ref>(builder, name, &format!("(I)L{class};"), (value,)).map(drop);
    int("setVolumeHandling", VARIABLE)?;
    int("setVolumeMax", audio::highest(env, MUSIC))?;
    int("setVolume", volume(env)?)?;
    let provider = env.new_string(PROVIDER)?;
    env.call::<Ref>(builder, "setProviderId", &format!("(Ljava/lang/String;)L{class};"), (provider,))
        .map(drop)
}

/// `IMediaRouter2`s that have begun to listen.
#[derive(Default)]
struct Routers(Audience);

/// The name of the route that is in use, and its type. A phone has the words of Android for it.
fn way(env: &Env) -> Result<(Ref, i32), Thrown> {
    let phone = crate::session::session(env).device.phone();
    let has_headset = outlets::has_headset(&phone);
    let kind = if has_headset { HEADSET } else { SPEAKER };
    if !has_headset && !phone.is_named() {
        return Ok((env.new_string("Speaker")?, kind));
    }
    let name = if has_headset { "default_audio_route_name_headphones" } else { "default_audio_route_name" };
    let text = "()Landroid/content/res/Resources;";
    let resources: Ref = env.call_static("android/content/res/Resources", "getSystem", text, ())?;
    let id = resource(env, "string", name)?;
    Ok((env.call(resources, "getString", "(I)Ljava/lang/String;", (id,))?, kind))
}

/// `MediaRoute2Info` of the speaker, or of the headset that takes its place.
fn speaker(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/media/MediaRoute2Info$Builder";
    let (id, (name, kind)) = (env.new_string(ROUTE)?, way(env)?);
    let builder = env.new_object(CLASS, "(Ljava/lang/String;Ljava/lang/CharSequence;)V", (id, name))?;
    describe(env, builder, CLASS)?;
    for feature in FEATURES {
        let feature = env.new_string(&format!("android.media.route.feature.{feature}"))?;
        env.call::<Ref>(builder, "addFeature", &format!("(Ljava/lang/String;)L{CLASS};"), (feature,))?;
    }
    env.call::<Ref>(builder, "setType", &format!("(I)L{CLASS};"), (kind,))?;
    env.call::<Ref>(builder, "setConnectionState", &format!("(I)L{CLASS};"), (CONNECTED,))?;
    env.call::<Ref>(builder, "setSystemRoute", &format!("(Z)L{CLASS};"), (true,))?;
    env.call(builder, "build", "()Landroid/media/MediaRoute2Info;", ())
}

fn routes(_: &(), env: &Env) -> Result<Ref, Thrown> {
    java::list(env, [()], |()| speaker(env))
}

/// `RoutingSessionInfo` of everything that plays.
fn session(_: &(), env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/media/RoutingSessionInfo$Builder";
    let types = "(Ljava/lang/String;Ljava/lang/String;)V";
    let builder = env.new_object(CLASS, types, (env.new_string(SESSION)?, env.new_string("")?))?;
    describe(env, builder, CLASS)?;
    let route = env.new_string(ROUTE)?;
    env.call::<Ref>(builder, "addSelectedRoute", &format!("(Ljava/lang/String;)L{CLASS};"), (route,))?;
    env.call::<Ref>(builder, "setSystemSession", &format!("(Z)L{CLASS};"), (true,))?;
    env.call(builder, "build", "()Landroid/media/RoutingSessionInfo;", ())
}

/// `router` is the `IMediaRouter2` of a `MediaRouter2` that has begun to listen.
fn register(_: &(), env: &Env, router: Ref, _package: Ref) -> Result<(), Thrown> {
    let types = "(Ljava/util/List;Landroid/media/RoutingSessionInfo;)V";
    env.vm().extension::<Routers>().0.add(env, router, ())?;
    env.call(router, "notifyRouterRegistered", types, (routes(&(), env)?, session(&(), env)?))
}

/// Tells all routers that the sound takes another way.
pub(super) fn tell_change(env: &Env) -> Result<(), Thrown> {
    let (routes, own) = (routes(&(), env)?, session(&(), env)?);
    env.vm().extension::<Routers>().0.tell(env, |router| {
        env.call::<()>(router, "notifyRoutesUpdated", "(Ljava/util/List;)V", (routes,))?;
        env.call(router, "notifySessionInfoChanged", "(Landroid/media/RoutingSessionInfo;)V", (own,))
    })
}

/// The volume of the speaker or of its session, which are one.
fn set_volume(_: &(), env: &Env, router: Ref, _what: Ref, volume: i32) -> Result<(), Thrown> {
    let package = env.new_string(crate::session::session(env).app.package())?;
    let types = "(IIILjava/lang/String;)V";
    env.call::<()>(super::interface(env, "audio")?, "setStreamVolume", types, (MUSIC, volume, 0, package))?;
    if router.is_null() {
        return Ok(());
    }
    let types = "(Landroid/media/RoutingSessionInfo;)V";
    env.call(router, "notifySessionInfoChanged", types, (session(&(), env)?,))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn no(_: &(), _: &Env) {}
    context
        .service(())
        .method("registerClientAsUser", no)
        .method("unregisterClient", no)
        .method("registerClientGroupId", no)
        .method("getState", |_: &(), _: &Env| Ref::NULL)
        .method("setDiscoveryRequest", no)
        .method("setSelectedRoute", no)
        .method("setBluetoothA2dpOn", no)
        .method("isPlaybackActive", |_: &(), _: &Env| false)
        .method("getSystemRoutes", routes)
        .method("getSystemSessionInfo", session)
        .method("registerRouter2", register)
        .method("unregisterRouter2", |_: &(), env: &Env, router: Ref| {
            env.vm().extension::<Routers>().0.remove(env, router);
        })
        .method("setDiscoveryRequestWithRouter2", no)
        .method("setRouteListingPreference", no)
        .method("setRouteVolumeWithRouter2", set_volume)
        .method("setSessionVolumeWithRouter2", set_volume)
        // The sound is there already.
        .method("transferToRouteWithRouter2", no)
        // No provider can take the sound to another place. Null says so.
        .method("requestCreateSessionWithRouter2", |_: &(), env: &Env, router: Ref, request: i32| {
            let types = "(ILandroid/media/RoutingSessionInfo;)V";
            env.call::<()>(router, "notifySessionCreated", types, (request, Ref::NULL))
        })
        .method("showMediaOutputSwitcher", |_: &(), _: &Env| false)
        .build(env)
}
