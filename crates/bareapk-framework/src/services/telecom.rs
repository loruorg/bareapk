//! `ITelecomService`: the calls that an app makes and takes over the network, in its own screens. The service knows the phone
//! accounts of the app, asks its `ConnectionService` for each call, and tells it where the sound goes. The device has no
//! phone line, so there are no other calls.

mod link;
mod sound;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use super::bound::{self, Bound};
use super::needs;
use super::roles::{DIALER, roles};
use crate::java;
use crate::phone::packages::{Role, with_role};
use crate::session::{Session, session};
use link::ask;
use sound::{EARPIECE, SPEAKER};

/// The action of a `ConnectionService`.
const ACTION: &str = "android.telecom.ConnectionService";
const BIND: &str = "android.permission.BIND_TELECOM_CONNECTION_SERVICE";
const OWN_CALLS: &str = "android.permission.MANAGE_OWN_CALLS";
/// `PhoneAccount.CAPABILITY_SELF_MANAGED` and `CAPABILITY_SUPPORTS_TRANSACTIONAL_OPERATIONS`.
const SELF_MANAGED: i32 = 1 << 11;
const TRANSACTIONS: i32 = 1 << 18;
/// The result of a transaction, in the numbers of `TelecomManager` and `CallException`.
const DONE: i32 = 0;
const UNREGISTERED: i32 = 1;

/// What makes two `PhoneAccountHandle` equal: the class of the service, and the name that the app chose.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    class: String,
    id: String,
}

struct Account {
    key: Key,
    handle: Arc<Global>,
    account: Arc<Global>,
    capabilities: i32,
}

/// How the app hears of a call.
#[derive(Clone)]
enum Link {
    /// Its `ConnectionService` is being bound. It gets this `ConnectionRequest`.
    Waiting(Arc<Global>),
    /// `IConnectionService`
    Service(Arc<Global>),
    /// `ICallEventCallback`
    Events(Arc<Global>),
}

#[derive(Clone)]
struct Call {
    id: String,
    account: Key,
    link: Link,
    is_incoming: bool,
    is_over: bool,
    /// Where its sound goes, as `CallAudioState.ROUTE_*`.
    route: i32,
}

/// A `ConnectionService` of the app that has calls.
#[derive(Default)]
struct Served {
    bound: Option<Bound>,
    /// `IConnectionService`, once the service is there.
    service: Option<Arc<Global>>,
}

#[derive(Default)]
struct State {
    accounts: Vec<Account>,
    calls: Vec<Call>,
    /// By class.
    services: HashMap<String, Served>,
    /// How many calls there were.
    count: u64,
}

#[derive(Default)]
struct Calls {
    state: Mutex<State>,
    /// `IConnectionServiceAdapter` for all calls.
    adapter: OnceLock<Global>,
    endpoints: OnceLock<[Global; 2]>,
}

fn calls(env: &Env) -> Arc<Calls> {
    env.vm().extension::<Calls>()
}

fn key(env: &Env, handle: Ref) -> Result<Key, Thrown> {
    if handle.is_null() {
        return Err(env.throw_null("the PhoneAccountHandle is null"));
    }
    let component: Ref = env.call(handle, "getComponentName", "()Landroid/content/ComponentName;", ())?;
    let class = super::package::component_name(env, component)?.map(|(_, class)| class).unwrap_or_default();
    let id = java::string(env, env.call(handle, "getId", "()Ljava/lang/String;", ())?)?.unwrap_or_default();
    Ok(Key { class, id })
}

fn refuse<T>(env: &Env, text: &str) -> Result<T, Thrown> {
    Err(env.throw("java/lang/SecurityException", text))
}

fn parcelable(env: &Env, bundle: Ref, name: &str) -> Result<Ref, Thrown> {
    if bundle.is_null() {
        return Ok(Ref::NULL);
    }
    let name = env.new_string(name)?;
    env.call(bundle, "getParcelable", "(Ljava/lang/String;)Landroid/os/Parcelable;", (name,))
}

fn number(env: &Env, bundle: Ref, name: &str) -> Result<i32, Thrown> {
    if bundle.is_null() {
        return Ok(0);
    }
    env.call(bundle, "getInt", "(Ljava/lang/String;)I", (env.new_string(name)?,))
}

impl Calls {
    fn register(&self, env: &Env, session: &Session, account: Ref) -> Result<(), Thrown> {
        let handle: Ref =
            env.call(account, "getAccountHandle", "()Landroid/telecom/PhoneAccountHandle;", ())?;
        let key = key(env, handle)?;
        let mut capabilities: i32 = env.call(account, "getCapabilities", "()I", ())?;
        if capabilities & TRANSACTIONS != 0 {
            capabilities |= SELF_MANAGED;
        }
        if capabilities & SELF_MANAGED != 0 && !session.may(OWN_CALLS) {
            return refuse(
                env,
                &format!("Self-managed phone accounts must have MANAGE_OWN_CALLS permission: {OWN_CALLS}"),
            );
        }
        // Everybody could bind a service without this line in the manifest.
        let is_guarded = bound::components(session, ACTION)
            .any(|service| service.name == key.class && service.permission.as_deref() == Some(BIND));
        if capabilities & TRANSACTIONS == 0 && !is_guarded {
            let text = "PhoneAccount connection service requires BIND_TELECOM_CONNECTION_SERVICE permission.";
            return refuse(env, text);
        }
        let account = java::copy(env, account)?;
        env.set_field(account, "mCapabilities", capabilities)?;
        // A person turns on the others in the settings. A phone without a line has no screen for that.
        env.call::<()>(account, "setIsEnabled", "(Z)V", (capabilities & SELF_MANAGED != 0,))?;
        let (handle, account) = (Arc::new(env.global(handle)), Arc::new(env.global(account)));
        let new = Account { key, handle, account, capabilities };
        let mut state = self.state.lock();
        state.accounts.retain(|a| a.key != new.key);
        state.accounts.push(new);
        Ok(())
    }

    fn unregister(&self, env: &Env, handle: Ref) -> Result<(), Thrown> {
        let key = key(env, handle)?;
        self.state.lock().accounts.retain(|a| a.key != key);
        Ok(())
    }

    /// The handles of the accounts that can do something, as a `ParceledListSlice`.
    fn handles(&self, env: &Env, can: i32) -> Result<Ref, Thrown> {
        let state = self.state.lock();
        let found = state.accounts.iter().filter(|a| a.capabilities & can == can);
        let handles: Vec<_> = found.map(|a| a.handle.clone()).collect();
        drop(state);
        let list = java::list(env, handles, |handle| Ok(handle.get(env)))?;
        java::slice(env, list)
    }

    fn account(&self, env: &Env, handle: Ref) -> Result<Ref, Thrown> {
        let key = key(env, handle)?;
        let found = self.state.lock().accounts.iter().find(|a| a.key == key).map(|a| a.account.clone());
        found.map_or(Ok(Ref::NULL), |account| java::copy(env, account.get(env)))
    }

    /// If the app can have calls with an account in its own screens.
    fn may_call(&self, env: &Env, handle: Ref) -> Result<bool, Thrown> {
        if handle.is_null() {
            return Ok(false);
        }
        let key = key(env, handle)?;
        let is_own = |a: &Account| a.key == key && a.capabilities & SELF_MANAGED != 0;
        Ok(self.state.lock().accounts.iter().any(is_own))
    }

    fn has_calls(&self) -> bool {
        self.state.lock().calls.iter().any(|c| !c.is_over)
    }

    /// Adds a call and gives its number.
    fn add(&self, account: Key, link: Link, is_incoming: bool, video: i32, id: Option<String>) -> String {
        let mut state = self.state.lock();
        state.count += 1;
        let id = id.unwrap_or_else(|| format!("TC@{}", state.count));
        let route = if video != 0 { SPEAKER } else { EARPIECE };
        state.calls.push(Call { id: id.clone(), account, link, is_incoming, is_over: false, route });
        id
    }

    fn find(&self, id: &str) -> Option<Call> {
        self.state.lock().calls.iter().find(|c| c.id == id).cloned()
    }

    fn change(&self, id: &str, change: impl FnOnce(&mut Call)) {
        if let Some(call) = self.state.lock().calls.iter_mut().find(|c| c.id == id) {
            change(call);
        }
    }

    fn place(&self, env: &Env, address: Ref, extras: Ref) -> Result<(), Thrown> {
        let handle = parcelable(env, extras, "android.telecom.extra.PHONE_ACCOUNT_HANDLE")?;
        if !self.may_call(env, handle)? {
            let text = "the call was not placed: the device has no phone line, and the app named no account of its own";
            session(env).log_error("Telecom", text);
            return Ok(());
        }
        let own = parcelable(env, extras, "android.telecom.extra.OUTGOING_CALL_EXTRAS")?;
        let video = number(env, extras, "android.telecom.extra.START_CALL_WITH_VIDEO_STATE")?;
        ask(self, env, handle, address, own, video, false)
    }

    fn take(&self, env: &Env, handle: Ref, extras: Ref) -> Result<(), Thrown> {
        if !self.may_call(env, handle)? {
            return refuse(env, "This PhoneAccountHandle is not registered for this user!");
        }
        let address = parcelable(env, extras, "android.telecom.extra.INCOMING_CALL_ADDRESS")?;
        let video = number(env, extras, "android.telecom.extra.INCOMING_VIDEO_STATE")?;
        ask(self, env, handle, address, extras, video, true)
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    context
        .service(context.session.clone())
        .method("registerPhoneAccount", |s: &S, env: &Env, account: Ref| calls(env).register(env, s, account))
        .method("unregisterPhoneAccount", |_: &S, env: &Env, handle: Ref| calls(env).unregister(env, handle))
        .method("clearAccounts", |_: &S, env: &Env| calls(env).state.lock().accounts.clear())
        .method("getPhoneAccount", |_: &S, env: &Env, handle: Ref| calls(env).account(env, handle))
        .method("getPhoneAccountsForPackage", |_: &S, env: &Env| calls(env).handles(env, 0))
        .method("getSelfManagedPhoneAccounts", |_: &S, env: &Env| calls(env).handles(env, SELF_MANAGED))
        .method("getOwnSelfManagedPhoneAccounts", |_: &S, env: &Env| calls(env).handles(env, SELF_MANAGED))
        .method("isIncomingCallPermitted", |_: &S, env: &Env, handle: Ref| calls(env).may_call(env, handle))
        .method("isOutgoingCallPermitted", |_: &S, env: &Env, handle: Ref| calls(env).may_call(env, handle))
        .method("getDefaultDialerPackage", |_: &S, env: &Env, _package: Ref| {
            java::text(env, roles(env).holder(DIALER).as_deref())
        })
        .method("getDefaultDialerPackageForUser", |_: &S, env: &Env, _user: i32| {
            java::text(env, roles(env).holder(DIALER).as_deref())
        })
        // This device shows no notification for a missed call, so there is none to take away.
        .method("cancelMissedCallsNotification", |s: &S, env: &Env, package: Option<String>| {
            let is_holder = package.is_some() && roles(env).holder(DIALER) == package;
            if is_holder { Ok(()) } else { needs::check(env, s, &["MODIFY_PHONE_STATE"]) }
        })
        .method("getSystemDialerPackage", |_: &S, env: &Env, _package: Ref| {
            let app = with_role(env, Role::Dialer);
            java::text(env, app.as_ref().map(|app| app.package()))
        })
        .method("isInCall", |_: &S, env: &Env| calls(env).has_calls())
        .method("placeCall", |_: &S, env: &Env, address: Ref, extras: Ref| {
            calls(env).place(env, address, extras)
        })
        .method("addNewIncomingCall", |_: &S, env: &Env, handle: Ref, extras: Ref| {
            calls(env).take(env, handle, extras)
        })
        .method("addCall", |_: &S, env: &Env, call: Ref, events: Ref, id: String| {
            link::add_call(&calls(env), env, call, events, id)
        })
        .build(env)
}
