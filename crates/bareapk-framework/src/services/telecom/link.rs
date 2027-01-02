//! The two ways to an app: its `ConnectionService`, and the callbacks of `TelecomManager.addCall`.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Kind, Ref, Service, This, Thrown};

use super::{ACTION, Call, Calls, DONE, Link, Served, TRANSACTIONS, UNREGISTERED, calls, key};
use crate::services::bound::{Bound, intent_for};
use crate::session::session;

const SERVICE: &str = "com/android/internal/telecom/IConnectionService";
const ADAPTER: &str = "com/android/internal/telecom/IConnectionServiceAdapter";
/// `Connection.STATE_DISCONNECTED`
const DISCONNECTED: i32 = 6;

/// Asks the service of an account for a call. It is bound for the first one.
pub(super) fn ask(
    hub: &Calls,
    env: &Env,
    handle: Ref,
    address: Ref,
    extras: Ref,
    video: i32,
    is_incoming: bool,
) -> Result<(), Thrown> {
    const BUILDER: &str = "android/telecom/ConnectionRequest$Builder";
    let account = key(env, handle)?;
    let class = account.class.clone();
    let extras = if extras.is_null() { env.new_object("android/os/Bundle", "()V", ())? } else { extras };
    let builder = env.new_object(BUILDER, "()V", ())?;
    let set = |name: &str, kind: &str, value: Ref| {
        env.call::<Ref>(builder, name, &format!("({kind})L{BUILDER};"), (value,)).map(drop)
    };
    set("setAccountHandle", "Landroid/telecom/PhoneAccountHandle;", handle)?;
    set("setAddress", "Landroid/net/Uri;", address)?;
    set("setExtras", "Landroid/os/Bundle;", extras)?;
    env.call::<Ref>(builder, "setVideoState", &format!("(I)L{BUILDER};"), (video,))?;
    // The app shows its own calls, unless another app has one.
    env.call::<Ref>(builder, "setShouldShowIncomingCallUi", &format!("(Z)L{BUILDER};"), (true,))?;
    let waiting = |request: Ref| Link::Waiting(Arc::new(env.global(request)));
    let id = hub.add(account, waiting(Ref::NULL), is_incoming, video, None);
    set("setTelecomCallId", "Ljava/lang/String;", env.new_string(&id)?)?;
    let request: Ref = env.call(builder, "build", "()Landroid/telecom/ConnectionRequest;", ())?;
    hub.change(&id, |call| call.link = waiting(request));
    let known = {
        let mut state = hub.state.lock();
        let is_new = !state.services.contains_key(&class);
        let served = state.services.entry(class.clone()).or_default();
        (!is_new).then(|| served.service.clone())
    };
    match known {
        Some(Some(service)) => create(hub, env, &class, &service),
        // It is being bound for another call.
        Some(None) => Ok(()),
        None => {
            let intent = intent_for(env, &session(env), ACTION, &class)?;
            let name = class.clone();
            let bound =
                Bound::new(env, intent, move |env, binder| connected(&calls(env), env, &name, binder))?;
            if let Some(served) = hub.state.lock().services.get_mut(&class) {
                served.bound = Some(bound);
            }
            Ok(())
        }
    }
}

fn connected(hub: &Calls, env: &Env, class: &str, binder: Ref) -> Result<(), Thrown> {
    let text = format!("(Landroid/os/IBinder;)L{SERVICE};");
    let service: Ref = env.call_static(&format!("{SERVICE}$Stub"), "asInterface", &text, (binder,))?;
    let service = Arc::new(env.global(service));
    let adapter = adapter(hub, env)?;
    tell(env, &service, "addConnectionServiceAdapter", &format!("L{ADAPTER};"), (adapter, Ref::NULL))?;
    if let Some(served) = hub.state.lock().services.get_mut(class) {
        served.service = Some(service.clone());
    }
    create(hub, env, class, &service)
}

/// Calls a method of `IConnectionService`. The last argument is the session of a log, which is always null here.
pub(super) fn tell(
    env: &Env,
    service: &Global,
    name: &str,
    types: &str,
    arguments: impl bareapk_vm::Args,
) -> Result<(), Thrown> {
    let text = format!("({types}Landroid/telecom/Logging/Session$Info;)V");
    env.call(service.get(env), name, &text, arguments)
}

/// Gives the service all calls that wait for it.
fn create(hub: &Calls, env: &Env, class: &str, service: &Arc<Global>) -> Result<(), Thrown> {
    let waiting: Vec<(Call, Arc<Global>)> = {
        let mut state = hub.state.lock();
        let of_class = state.calls.iter_mut().filter(|c| c.account.class == class);
        let take = |call: &mut Call| match std::mem::replace(&mut call.link, Link::Service(service.clone())) {
            Link::Waiting(request) => Some((call.clone(), request)),
            other => {
                call.link = other;
                None
            }
        };
        of_class.filter_map(take).collect()
    };
    for (call, request) in waiting {
        let types =
            "Landroid/telecom/PhoneAccountHandle;Ljava/lang/String;Landroid/telecom/ConnectionRequest;ZZ";
        let id = env.new_string(&call.id)?;
        let arguments = (Ref::NULL, id, request.get(env), call.is_incoming, false, Ref::NULL);
        tell(env, service, "createConnection", types, arguments)?;
    }
    Ok(())
}

/// What a `ConnectionService` says about its calls.
fn adapter(hub: &Calls, env: &Env) -> Result<Ref, Thrown> {
    if let Some(known) = hub.adapter.get() {
        return Ok(known.get(env));
    }
    let mut made =
        Service::new("com/android/internal/service/telecom_adapter", "android/os/Binder", &[ADAPTER], ())
            .method(
                "handleCreateConnectionComplete",
                |_: &(), env: &Env, id: String, _request: Ref, call: Ref| {
                    created(&calls(env), env, &id, call)
                },
            )
            .method("setDisconnected", |_: &(), env: &Env, id: String| {
                calls(env).change(&id, |c| c.is_over = true)
            })
            .method("removeCall", |_: &(), env: &Env, id: String| remove(&calls(env), env, &id))
            .method("queryRemoteConnectionServices", |_: &(), env: &Env, answer: Ref| {
                // Only the app that makes the calls of the phone line gets the services of others. A service waits for this answer
                // before its first call.
                let list = || env.new_object("java/util/ArrayList", "()V", ());
                env.call::<()>(answer, "onResult", "(Ljava/util/List;Ljava/util/List;)V", (list()?, list()?))
            })
            .method("setAudioRoute", |_: &(), env: &Env, id: String, route: i32| {
                calls(env).set_route(env, &id, route)
            })
            .method("requestCallEndpointChange", |_: &(), env: &Env, id: String, to: Ref, answer: Ref| {
                calls(env).set_endpoint(env, &id, to, answer)
            });
    // The app shows these itself, and nobody else asks for them.
    for name in [
        "onConnectionEvent",
        "onConnectionServiceFocusReleased",
        "putExtras",
        "removeExtras",
        "resetConnectionTime",
        "setActive",
        "setAddress",
        "setCallDirection",
        "setCallerDisplayName",
        "setConferenceableConnections",
        "setConnectionCapabilities",
        "setConnectionProperties",
        "setDialing",
        "setIsVoipAudioMode",
        "setOnHold",
        "setRingbackRequested",
        "setRinging",
        "setStatusHints",
        "setVideoProvider",
        "setVideoState",
    ] {
        made = made.method(name, |_: &(), _: &Env| {});
    }
    let made = made.build(env)?;
    Ok(hub.adapter.get_or_init(|| env.global(made)).get(env))
}

/// The app has made a `Connection` for a call, or one that says why there is none.
fn created(hub: &Calls, env: &Env, id: &str, connection: Ref) -> Result<(), Thrown> {
    let Some(call) = hub.find(id) else { return Ok(()) };
    if env.call::<i32>(connection, "getState", "()I", ())? == DISCONNECTED {
        return remove(hub, env, id);
    }
    if let Link::Service(service) = &call.link {
        let id = env.new_string(id)?;
        tell(env, service, "createConnectionComplete", "Ljava/lang/String;", (id, Ref::NULL))?;
    }
    hub.tell_sound(env, &call)
}

/// Forgets a call. The service can go when it has no others.
fn remove(hub: &Calls, env: &Env, id: &str) -> Result<(), Thrown> {
    let served = {
        let mut state = hub.state.lock();
        let Some(at) = state.calls.iter().position(|c| c.id == id) else { return Ok(()) };
        let class = state.calls.remove(at).account.class;
        let is_used = state.calls.iter().any(|c| c.account.class == class);
        if is_used { None } else { state.services.remove(&class) }
    };
    let Some(Served { bound, service }) = served else { return Ok(()) };
    if let Some(service) = service {
        let adapter = adapter(hub, env)?;
        let types = format!("L{ADAPTER};");
        tell(env, &service, "removeConnectionServiceAdapter", &types, (adapter, Ref::NULL))?;
    }
    bound.map_or(Ok(()), |bound| bound.end(env))
}

/// `TelecomManager.addCall`: the app has no service, but callbacks. Its orders come through an `ICallControl`.
pub(super) fn add_call(
    hub: &Calls,
    env: &Env,
    attributes: Ref,
    events: Ref,
    id: String,
) -> Result<(), Thrown> {
    const INTERFACE: &str = "com/android/internal/telecom/ICallControl";
    const CONTROL: &str = "com/android/internal/service/telecom_control";
    /// `CallAttributes.DIRECTION_INCOMING` and `VIDEO_CALL`.
    const INCOMING: i32 = 1;
    const VIDEO: i32 = 2;
    let answer = |result: i32, control: Ref, error: Ref| {
        let text = format!("(Ljava/lang/String;IL{INTERFACE};Landroid/telecom/CallException;)V");
        let id = env.new_string(&id)?;
        env.call::<()>(events, "onAddCallControl", &text, (id, result, control, error))
    };
    let text = "()Landroid/telecom/PhoneAccountHandle;";
    let account = key(env, env.call(attributes, "getPhoneAccountHandle", text, ())?)?;
    let can = |a: &super::Account| a.key == account && a.capabilities & TRANSACTIONS != 0;
    if !hub.state.lock().accounts.iter().any(can) {
        let text = env.new_string("the phone account is not registered for calls of this kind")?;
        let error =
            env.new_object("android/telecom/CallException", "(Ljava/lang/String;I)V", (text, UNREGISTERED))?;
        return answer(UNREGISTERED, Ref::NULL, error);
    }
    let is_incoming = env.call::<i32>(attributes, "getDirection", "()I", ())? == INCOMING;
    let video = i32::from(env.call::<i32>(attributes, "getCallType", "()I", ())? == VIDEO);
    let link = Link::Events(Arc::new(env.global(events)));
    hub.add(account, link, is_incoming, video, Some(id.clone()));
    let done = |env: &Env, answer: Ref| result(env, answer, DONE);
    let describe = || {
        Kind::new(CONTROL, "android/os/Binder", &[INTERFACE])
            .method("setActive", move |_: &This<String>, env: &Env, _id: Ref, answer: Ref| done(env, answer))
            .method("setInactive", move |_: &This<String>, env: &Env, _id: Ref, answer: Ref| {
                done(env, answer)
            })
            .method("answer", move |_: &This<String>, env: &Env, _video: i32, _id: Ref, answer: Ref| {
                done(env, answer)
            })
            .method("disconnect", move |own: &This<String>, env: &Env, _id: Ref, _why: Ref, answer: Ref| {
                let hub = calls(env);
                let call = hub.find(own);
                hub.state.lock().calls.retain(|c| c.id != **own);
                done(env, answer)?;
                let Some(Link::Events(events)) = call.map(|c| c.link) else { return Ok(()) };
                let name = "removeCallFromTransactionalServiceWrapper";
                env.call(events.get(env), name, "(Ljava/lang/String;)V", (env.new_string(own)?,))
            })
            .method("requestCallEndpointChange", |own: &This<String>, env: &Env, to: Ref, answer: Ref| {
                calls(env).set_endpoint(env, own, to, answer)
            })
            // There is no other device to which a call could go.
            .method("startCallStreaming", |_: &This<String>, env: &Env, _id: Ref, answer: Ref| {
                result(env, answer, 1)
            })
            .method("sendEvent", |_: &This<String>, _: &Env| {})
    };
    Kind::ensure(env, CONTROL, describe)?;
    let control = env.new_of_kind(CONTROL, "()V", (), id.clone())?;
    answer(DONE, control, Ref::NULL)?;
    hub.find(&id).map_or(Ok(()), |call| hub.tell_sound(env, &call))
}

/// Answers through a `ResultReceiver`.
pub(super) fn result(env: &Env, to: Ref, code: i32) -> Result<(), Thrown> {
    if to.is_null() {
        return Ok(());
    }
    let nothing = env.new_object("android/os/Bundle", "()V", ())?;
    env.call(to, "send", "(ILandroid/os/Bundle;)V", (code, nothing))
}
