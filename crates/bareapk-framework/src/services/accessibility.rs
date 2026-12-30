//! `IAccessibilityManager`: the accessibility services of the app. A person switches them on in `system::home`, as in the
//! settings of a phone. A service then hears what the windows of the app do, and can look at keys first.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Service, Thrown, Vm};
use parking_lot::Mutex;

use super::Context;
use super::bound::{self, Bound};
use super::package::info;
use crate::java;
use crate::natives::view::input::{Channel, FROM_SYSTEM, InputEvent, Key};
use crate::session::{Session, session};

const ACTION: &str = "android.accessibilityservice.AccessibilityService";
const FILE: &str = "accessibility.json";
/// `AccessibilityManager.STATE_FLAG_ACCESSIBILITY_ENABLED`.
const ENABLED: i32 = 1;
/// `AccessibilityServiceInfo.FLAG_REQUEST_FILTER_KEY_EVENTS`.
const FILTER_KEYS: i32 = 0x20;
/// `AccessibilityService.GLOBAL_ACTION_BACK` and `GLOBAL_ACTION_HOME`, with their keys.
const GLOBAL_KEYS: [(i32, i32); 2] = [(1, 4), (2, 3)];

/// A service that runs.
struct Running {
    class: String,
    /// `AccessibilityServiceInfo`.
    info: Arc<Global>,
    bound: Option<Bound>,
    /// `IAccessibilityServiceClient`, once the service has answered.
    client: Option<Arc<Global>>,
}

/// A key that a service looks at.
struct Held {
    sequence: i32,
    key: Key,
    to: Option<Arc<Channel>>,
}

#[derive(Default)]
struct State {
    /// Classes of the services that are switched on.
    enabled: Vec<String>,
    running: Vec<Running>,
    /// `IAccessibilityManagerClient` of the app.
    listeners: Vec<Arc<Global>>,
    held: Vec<Held>,
    last: i32,
}

pub(crate) struct Accessibility {
    session: Arc<Session>,
    state: Mutex<State>,
}

type A = Arc<Accessibility>;

#[derive(Default)]
struct Slot(OnceLock<A>);

fn file(session: &Session) -> PathBuf {
    session.options.profile.join(FILE)
}

pub(crate) fn accessibility(env: &Env) -> A {
    let make = || {
        let session = session(env);
        let text = std::fs::read(file(&session)).unwrap_or_default();
        let enabled = serde_json::from_slice(&text).unwrap_or_default();
        Arc::new(Accessibility { session, state: Mutex::new(State { enabled, ..State::default() }) })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// The services, if somebody has asked for them in this session.
pub(crate) fn of(vm: &Vm) -> Option<A> {
    vm.extension::<Slot>().0.get().cloned()
}

/// Starts the services that were on when the device was last used.
pub(crate) fn start(env: &Env) -> Result<(), Thrown> {
    if !file(&session(env)).exists() {
        return Ok(());
    }
    let all = accessibility(env);
    let enabled = all.state.lock().enabled.clone();
    enabled.iter().try_for_each(|class| all.connect(env, class))
}

impl Accessibility {
    /// The services in the manifest of the app.
    pub fn components(&self) -> impl Iterator<Item = &Component> {
        bound::components(&self.session, ACTION)
    }

    pub fn is_on(&self, class: &str) -> bool {
        self.state.lock().enabled.iter().any(|c| c == class)
    }

    /// `AccessibilityServiceInfo` of a service.
    pub fn info(&self, env: &Env, component: &Component) -> Result<Ref, Thrown> {
        let found = env.new_object("android/content/pm/ResolveInfo", "()V", ())?;
        env.set_field(
            found,
            "serviceInfo",
            info::component(env, &self.session, component, info::get::META_DATA)?,
        )?;
        let types = "(Landroid/content/pm/ResolveInfo;Landroid/content/Context;)V";
        let class = "android/accessibilityservice/AccessibilityServiceInfo";
        env.new_object(class, types, (found, bound::application(env)?))
    }

    pub fn switch(self: &Arc<Self>, env: &Env, class: &str, on: bool) -> Result<(), Thrown> {
        {
            let mut state = self.state.lock();
            state.enabled.retain(|c| c != class);
            if on {
                state.enabled.push(class.to_owned());
            }
            // A profile that cannot be written loses this only at its next start.
            if let Ok(text) = serde_json::to_vec(&state.enabled) {
                let _ = std::fs::write(file(&self.session), text);
            }
        }
        if on { self.connect(env, class) } else { self.disconnect(env, class) }
    }

    fn connect(self: &Arc<Self>, env: &Env, class: &str) -> Result<(), Thrown> {
        // A new version of the app may not have the service any more.
        let Some(component) = self.components().find(|c| c.name == class) else { return Ok(()) };
        if self.state.lock().running.iter().any(|r| r.class == class) {
            return Ok(());
        }
        let info = Arc::new(env.global(self.info(env, component)?));
        self.state.lock().running.push(Running { class: class.to_owned(), info, bound: None, client: None });
        let intent = bound::intent_for(env, &self.session, ACTION, class)?;
        let (own, name) = (self.clone(), class.to_owned());
        let bound = Bound::new(env, intent, move |env, binder| own.connected(env, &name, binder))?;
        if let Some(running) = self.state.lock().running.iter_mut().find(|r| r.class == class) {
            running.bound = Some(bound);
        }
        self.tell_state(env)
    }

    /// The service has given its binder. It gets the way back to the system.
    fn connected(self: &Arc<Self>, env: &Env, class: &str, binder: Ref) -> Result<(), Thrown> {
        const STUB: &str = "android/accessibilityservice/IAccessibilityServiceClient$Stub";
        let types = "(Landroid/os/IBinder;)Landroid/accessibilityservice/IAccessibilityServiceClient;";
        let client: Ref = env.call_static(STUB, "asInterface", types, (binder,))?;
        let (number, kept) = {
            let mut state = self.state.lock();
            state.last += 1;
            let number = state.last;
            let Some(running) = state.running.iter_mut().find(|r| r.class == class) else { return Ok(()) };
            running.client = Some(Arc::new(env.global(client)));
            (number, running.class.clone())
        };
        let connection = make_connection(env, self.clone(), kept, number)?;
        let token = env.new_object("android/os/Binder", "()V", ())?;
        let types = "(Landroid/accessibilityservice/IAccessibilityServiceConnection;ILandroid/os/IBinder;)V";
        env.call(client, "init", types, (connection, number, token))
    }

    fn disconnect(&self, env: &Env, class: &str) -> Result<(), Thrown> {
        let gone = {
            let mut state = self.state.lock();
            let at = state.running.iter().position(|r| r.class == class);
            at.map(|at| state.running.remove(at))
        };
        if let Some(bound) = gone.and_then(|g| g.bound) {
            bound.end(env)?;
        }
        self.tell_state(env)
    }

    /// `AccessibilityManager` switches the events of all views on and off with this.
    fn flags(&self) -> i32 {
        if self.state.lock().running.is_empty() { 0 } else { ENABLED }
    }

    fn tell_state(&self, env: &Env) -> Result<(), Thrown> {
        let (flags, listeners) = (self.flags(), self.state.lock().listeners.clone());
        listeners.iter().try_for_each(|l| env.call(l.get(env), "setState", "(I)V", (flags,)))
    }

    fn infos(&self, env: &Env, kinds: i32) -> Result<Ref, Thrown> {
        let all: Vec<_> = self.state.lock().running.iter().map(|r| r.info.clone()).collect();
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        for info in all {
            if env.field::<i32>(info.get(env), "feedbackType")? & kinds != 0 {
                env.call::<bool>(out, "add", "(Ljava/lang/Object;)Z", (info.get(env),))?;
            }
        }
        Ok(out)
    }

    fn installed(&self, env: &Env) -> Result<Ref, Thrown> {
        java::list(env, self.components(), |c| self.info(env, c))
    }

    /// The clients that run, with their descriptions.
    fn clients(&self) -> Vec<(Arc<Global>, Arc<Global>)> {
        let state = self.state.lock();
        state.running.iter().filter_map(|r| Some((r.client.clone()?, r.info.clone()))).collect()
    }

    fn event(&self, env: &Env, event: Ref) -> Result<(), Thrown> {
        let kind: i32 = env.call(event, "getEventType", "()I", ())?;
        for (client, info) in self.clients() {
            if env.field::<i32>(info.get(env), "eventTypes")? & kind != 0 {
                let types = "(Landroid/view/accessibility/AccessibilityEvent;)V";
                let class = "android/view/accessibility/AccessibilityEvent";
                let copy = env.new_object(class, types, (event,))?;
                let types = "(Landroid/view/accessibility/AccessibilityEvent;Z)V";
                env.call::<()>(client.get(env), "onAccessibilityEvent", types, (copy, true))?;
            }
        }
        Ok(())
    }

    pub fn runs(&self) -> bool {
        !self.state.lock().running.is_empty()
    }

    /// Shows a key to the service. `to` gets it when the service does not keep it.
    pub fn filter(&self, env: &Env, key: Key, to: Option<Arc<Channel>>) -> Result<(), Thrown> {
        for (client, info) in self.clients() {
            if env.field::<i32>(info.get(env), "flags")? & FILTER_KEYS != 0 {
                let event = crate::natives::view::input::key_object(env, &key, FROM_SYSTEM)?;
                let sequence = {
                    let mut state = self.state.lock();
                    state.last += 1;
                    let sequence = state.last;
                    state.held.push(Held { sequence, key, to });
                    sequence
                };
                let types = "(Landroid/view/KeyEvent;I)V";
                return env.call(client.get(env), "onKeyEvent", types, (event, sequence));
            }
        }
        if let Some(to) = to {
            to.send(InputEvent::Key(key));
        }
        Ok(())
    }

    fn key_done(&self, handled: bool, sequence: i32) {
        let held = {
            let mut state = self.state.lock();
            let at = state.held.iter().position(|h| h.sequence == sequence);
            at.map(|at| state.held.remove(at))
        };
        if let Some(Held { key, to: Some(to), .. }) = held.filter(|_| !handled) {
            to.send(InputEvent::Key(key));
        }
    }
}

/// The value behind `IAccessibilityServiceConnection`.
struct Connection {
    all: A,
    class: String,
}

impl Connection {
    fn info(&self, env: &Env) -> Ref {
        let state = self.all.state.lock();
        let own = state.running.iter().find(|r| r.class == self.class);
        own.map_or(Ref::NULL, |r| r.info.get(env))
    }

    /// The service changes what it wants to hear. Its name and rights stay.
    fn set_info(&self, env: &Env, new: Ref) -> Result<(), Thrown> {
        let own = self.info(env);
        if own.is_null() || new.is_null() {
            return Ok(());
        }
        for name in ["eventTypes", "feedbackType", "flags"] {
            env.set_field(own, name, env.field::<i32>(new, name)?)?;
        }
        env.set_field(own, "notificationTimeout", env.field::<i64>(new, "notificationTimeout")?)?;
        env.set_field(own, "packageNames", env.field::<Ref>(new, "packageNames")?)
    }

    fn global_action(&self, env: &Env, action: i32) -> Result<bool, Thrown> {
        let Some((_, code)) = GLOBAL_KEYS.iter().find(|(a, _)| *a == action) else { return Ok(false) };
        crate::engine::input::press_key(env, *code)?;
        Ok(true)
    }
}

fn make_connection(env: &Env, all: A, class: String, number: i32) -> Result<Ref, Thrown> {
    type C = Connection;
    const INTERFACE: &str = "android/accessibilityservice/IAccessibilityServiceConnection";
    let name = format!("com/bareapk/service/accessibility_connection_{number}");
    let service = Service::new(&name, "android/os/Binder", &[INTERFACE], C { all, class })
        .otherwise(java::empty)
        .method("getServiceInfo", |c: &C, env: &Env| c.info(env))
        .method("setServiceInfo", C::set_info)
        .method("performGlobalAction", C::global_action)
        .method("disableSelf", |c: &C, env: &Env| c.all.switch(env, &c.class, false))
        .method("setOnKeyEventResult", |c: &C, _: &Env, handled: bool, sequence: i32| {
            c.all.key_done(handled, sequence);
        })
        .method("setAttributionTag", |_: &C, _: &Env| {})
        .method("setCacheEnabled", |_: &C, _: &Env| {})
        .method("isAccessibilityButtonAvailable", |_: &C, _: &Env| false)
        .method("isFingerprintGestureDetectionAvailable", |_: &C, _: &Env| false)
        .method("getMagnificationScale", |_: &C, _: &Env| 1.0f32)
        .method("getOverlayWindowToken", |_: &C, env: &Env| env.new_object("android/os/Binder", "()V", ()))
        .build(env)?;
    super::publish(env, service, INTERFACE)
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(accessibility(env))
        .method("addClient", |a: &A, env: &Env, client: Ref| {
            a.state.lock().listeners.push(Arc::new(env.global(client)));
            // The state is in the low half, and the kinds of events that somebody wants are in the high one.
            i64::from(a.flags()) | if a.flags() == 0 { 0 } else { -1i64 << 32 }
        })
        .method("removeClient", |a: &A, env: &Env, client: Ref| {
            a.state.lock().listeners.retain(|l| l.get(env) != client);
            true
        })
        .method("getInstalledAccessibilityServiceList", |a: &A, env: &Env| a.installed(env))
        .method("getEnabledAccessibilityServiceList", |a: &A, env: &Env, kinds: i32| a.infos(env, kinds))
        .method("getRecommendedTimeoutMillis", |_: &A, _: &Env| 0i64)
        // `AccessibilityWindowInfo.UNDEFINED_WINDOW_ID`.
        .method("addAccessibilityInteractionConnection", |_: &A, _: &Env| -1)
        .method("removeAccessibilityInteractionConnection", |_: &A, _: &Env| {})
        .method("getFocusStrokeWidth", |_: &A, _: &Env| 4)
        .method("getFocusColor", |_: &A, _: &Env| 0xbf39_b500_u32 as i32)
        .method("sendAccessibilityEvent", |a: &A, env: &Env, event: Ref| a.event(env, event))
        .build(env)
}
