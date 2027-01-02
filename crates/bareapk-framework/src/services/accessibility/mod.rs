//! `IAccessibilityManager`: the accessibility services of the app. A person switches them on in `system::home`, as in the
//! settings of a phone. A service then hears what the windows of the app do, can look at keys first, and can ask for the views
//! and press them. Tests and tools that control an app are such a service too.

mod connection;
mod gesture;
mod reader;
mod windows;

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::Context;
use super::alarm;
use super::bound::{self, Bound};
use super::given::{Audience, binder_of};
use super::package::info;
use super::provider::settings;
use super::switched::Switched;
use crate::java;
use crate::natives::os::remote;
use crate::natives::view::input::{FROM_SYSTEM, Key};
use crate::session::{Session, session};

const ACTION: &str = "android.accessibilityservice.AccessibilityService";
/// Names the services that a person has allowed.
pub(super) const SETTING: &str = "enabled_accessibility_services";
const SWITCHED: Switched = Switched(SETTING);
/// `AccessibilityManager.STATE_FLAG_ACCESSIBILITY_ENABLED`.
const ENABLED: i32 = 1;
/// `AccessibilityServiceInfo.FLAG_REQUEST_FILTER_KEY_EVENTS`.
const FILTER_KEYS: i32 = 0x20;
/// `AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS`.
const REPORT_VIEW_IDS: i32 = 0x10;
/// `CAPABILITY_CAN_RETRIEVE_WINDOW_CONTENT`, `CAN_REQUEST_TOUCH_EXPLORATION`, `CAN_REQUEST_FILTER_KEY_EVENTS` and
/// `CAN_PERFORM_GESTURES`.
const TOOL_CAPABILITIES: i32 = 1 | 2 | 8 | 0x20;
/// `AccessibilityEvent.TYPES_ALL_MASK` and `AccessibilityServiceInfo.FEEDBACK_GENERIC`.
const ALL_EVENTS: i32 = -1;
const FEEDBACK: i32 = 0x10;
/// The name of a test or a tool in the list of services. No class has it.
const TOOL: &str = "UiAutomation";
/// `AccessibilityEvent.WINDOWS_CHANGE_ADDED`.
const WINDOW_ADDED: i32 = 1;

/// A service that runs.
struct Running {
    class: String,
    /// Tells a tool from the next one. 0 for a service.
    tool: i32,
    /// `AccessibilityServiceInfo`.
    info: Arc<Global>,
    bound: Option<Bound>,
    /// `IAccessibilityServiceClient`, once the service has answered.
    client: Option<Arc<Global>>,
    /// Ends with the process that has registered a tool. Nobody hears of the end of an object that is collected.
    _owner: Option<Global>,
}

/// A key that a service looks at.
struct Held {
    sequence: i32,
    key: Key,
}

fn send(env: &Env, key: Key) {
    if let Some(windows) = crate::services::window::windows_of(env.vm()) {
        windows.send_key(key);
    }
}

#[derive(Default)]
struct State {
    running: Vec<Running>,
    held: Vec<Held>,
    last: i32,
    /// When somebody outside of the session has looked at the views, for some time after that.
    looked: Option<Instant>,
}

pub(crate) struct Accessibility {
    session: Arc<Session>,
    state: Mutex<State>,
    /// `IAccessibilityManagerClient`s of the app.
    listeners: Audience,
    windows: windows::Known,
}

type A = Arc<Accessibility>;

#[derive(Default)]
struct Slot(OnceLock<A>);

pub(crate) fn accessibility(env: &Env) -> A {
    let make = || {
        let session = session(env);
        let (listeners, windows) = (Audience::default(), Default::default());
        Arc::new(Accessibility { session, state: Mutex::default(), listeners, windows })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// The services, if somebody has asked for them in this session.
pub(crate) fn of(vm: &Vm) -> Option<A> {
    vm.extension::<Slot>().0.get().cloned()
}

/// Starts the services that were on when the device was last used.
pub(crate) fn start(env: &Env) -> Result<(), Thrown> {
    if SWITCHED.all(env).is_empty() { Ok(()) } else { follow(env) }
}

/// Starts and ends services as the setting says. A second setting tells apps if there is any.
pub(super) fn follow(env: &Env) -> Result<(), Thrown> {
    const ANY: &str = "accessibility_enabled";
    let (all, wanted) = (accessibility(env), SWITCHED.all(env));
    let running: Vec<String> = all.state.lock().running.iter().map(|r| r.class.clone()).collect();
    let gone = running.iter().filter(|class| *class != TOOL && !wanted.contains(class));
    gone.into_iter().try_for_each(|class| all.disconnect(env, class))?;
    wanted.iter().try_for_each(|class| all.connect(env, class))?;
    let any = if all.runs() { "1" } else { "0" };
    match settings::of(env.vm()).filter(|s| s.get("secure", ANY).as_deref() != Some(any)) {
        Some(settings) => {
            settings.set("secure", ANY, Some(any));
            settings::changed(env, "secure", ANY)
        }
        None => Ok(()),
    }
}

impl Accessibility {
    /// The services in the manifest of the app.
    pub fn components(&self) -> impl Iterator<Item = &Component> {
        bound::components(&self.session, ACTION)
    }

    pub fn is_on(&self, env: &Env, class: &str) -> bool {
        SWITCHED.has(env, class)
    }

    /// `AccessibilityServiceInfo` of a service.
    pub fn info(&self, env: &Env, component: &Component) -> Result<Ref, Thrown> {
        let found = env.new_object("android/content/pm/ResolveInfo", "()V", ())?;
        env.set_field(
            found,
            "serviceInfo",
            info::component(env, &self.session.app, component, info::get::META_DATA)?,
        )?;
        let types = "(Landroid/content/pm/ResolveInfo;Landroid/content/Context;)V";
        let class = "android/accessibilityservice/AccessibilityServiceInfo";
        env.new_object(class, types, (found, bound::application(env)?))
    }

    pub fn switch(&self, env: &Env, class: &str, on: bool) -> Result<(), Thrown> {
        SWITCHED.set(env, class, on)
    }

    fn connect(self: &Arc<Self>, env: &Env, class: &str) -> Result<(), Thrown> {
        // A new version of the app may not have the service any more.
        let Some(component) = self.components().find(|c| c.name == class) else { return Ok(()) };
        if self.state.lock().running.iter().any(|r| r.class == class) {
            return Ok(());
        }
        let info = Arc::new(env.global(self.info(env, component)?));
        self.state.lock().running.push(Running {
            class: class.to_owned(),
            tool: 0,
            info,
            bound: None,
            client: None,
            _owner: None,
        });
        let intent = bound::intent_for(env, &self.session, ACTION, class)?;
        let (own, name) = (self.clone(), class.to_owned());
        let (other, gone) = (self.clone(), class.to_owned());
        let bound = Bound::that_ends(
            env,
            intent,
            move |env, binder| own.connected(env, &name, binder),
            move |env, is_stopped| other.lost(env, &gone, is_stopped),
        )?;
        if let Some(running) = self.state.lock().running.iter_mut().find(|r| r.class == class) {
            running.bound = Some(bound);
        }
        self.tell_state(env)
    }

    /// The service is gone with its process, and comes back by itself. But who stops an app also switches off its service.
    fn lost(self: &Arc<Self>, env: &Env, class: &str, is_stopped: bool) -> Result<(), Thrown> {
        /// Milliseconds until it is bound again.
        const AFTER_END: i64 = 1000;
        if is_stopped {
            return self.switch(env, class, false);
        }
        alarm::after(env, AFTER_END, follow);
        self.disconnect(env, class)
    }

    /// The service has given its binder. It gets the way back to the system.
    fn connected(self: &Arc<Self>, env: &Env, class: &str, binder: Ref) -> Result<(), Thrown> {
        const STUB: &str = "android/accessibilityservice/IAccessibilityServiceClient$Stub";
        let types = "(Landroid/os/IBinder;)Landroid/accessibilityservice/IAccessibilityServiceClient;";
        let client: Ref = env.call_static(STUB, "asInterface", types, (binder,))?;
        self.open(env, class, client)
    }

    /// Gives a client the way back to the system.
    fn open(self: &Arc<Self>, env: &Env, class: &str, client: Ref) -> Result<(), Thrown> {
        let number = {
            let mut state = self.state.lock();
            state.last += 1;
            let number = state.last;
            let Some(running) = state.running.iter_mut().find(|r| r.class == class) else { return Ok(()) };
            running.client = Some(Arc::new(env.global(client)));
            number
        };
        let connection = connection::make(env, self.clone(), class.to_owned(), number)?;
        let token = env.new_object("android/os/Binder", "()V", ())?;
        let types = "(Landroid/accessibilityservice/IAccessibilityServiceConnection;ILandroid/os/IBinder;)V";
        env.call(client, "init", types, (connection, number, token))
    }

    /// Connects a test or a tool, which sees everything. `client` is its `IAccessibilityServiceClient`.
    pub fn connect_tool(self: &Arc<Self>, env: &Env, client: Ref) -> Result<(), Thrown> {
        let known = self.state.lock().running.iter().find(|r| r.class == TOOL).map(|r| r.client.clone());
        if let Some(client) = known {
            let binder = client.map(|client| binder_of(env, client.get(env)));
            // The news of the end of a tool can come later than the next tool.
            if binder.is_none_or(|binder| env.call(binder, "isBinderAlive", "()Z", ()).unwrap_or(true)) {
                return Err(env.throw_state("UiAutomationService already registered!"));
            }
            self.disconnect_tool(env)?;
        }
        let info = env.new_object("android/accessibilityservice/AccessibilityServiceInfo", "()V", ())?;
        env.set_field(info, "eventTypes", ALL_EVENTS)?;
        env.set_field(info, "feedbackType", FEEDBACK)?;
        env.set_field(info, "flags", env.field::<i32>(info, "flags")? | REPORT_VIEW_IDS)?;
        env.call::<()>(info, "setCapabilities", "(I)V", (TOOL_CAPABILITIES,))?;
        let info = Arc::new(env.global(info));
        let tool = {
            let mut state = self.state.lock();
            state.last += 1;
            let tool = state.last;
            let class = TOOL.to_owned();
            state.running.push(Running { class, tool, info, bound: None, client: None, _owner: None });
            tool
        };
        // The windows open their way for services when they hear that there is one.
        self.tell_state(env)?;
        let own = Arc::downgrade(self);
        remote::when_gone(env, binder_of(env, client), move |env| {
            let is_it = |own: &A| own.state.lock().running.iter().any(|r| r.tool == tool);
            if let Some(own) = own.upgrade().filter(is_it) {
                env.ignore(own.disconnect_tool(env));
            }
        })?;
        self.open(env, TOOL, client)
    }

    /// If each window on the screen has opened its way for services.
    pub fn sees_windows(&self, env: &Env) -> Result<bool, Thrown> {
        self.windows.are_open(env)
    }

    pub fn disconnect_tool(&self, env: &Env) -> Result<(), Thrown> {
        self.disconnect(env, TOOL)
    }

    /// Connects a tool from a process without an app, until it goes or that process ends.
    fn register_tool(self: &Arc<Self>, env: &Env, owner: Ref, client: Ref) -> Result<(), Thrown> {
        self.connect_tool(env, client)?;
        let life = env.global(owner);
        if let Some(tool) = self.state.lock().running.iter_mut().find(|r| r.class == TOOL) {
            tool._owner = Some(life);
        }
        let own = self.clone();
        remote::when_gone(env, owner, move |env| {
            env.ignore(own.disconnect_tool(env));
        })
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
        let state = self.state.lock();
        if state.running.is_empty() && state.looked.is_none() { 0 } else { ENABLED }
    }

    fn tell_state(&self, env: &Env) -> Result<(), Thrown> {
        let flags = self.flags();
        self.listeners.tell(env, |listener| {
            env.call::<()>(listener, "setState", "(I)V", (flags,))?;
            // The list of services can be another one in the same state. None of them asks for more time to look at things.
            env.call(listener, "notifyServicesStateChanged", "(J)V", (0i64,))
        })
    }

    /// The services that run. A test or a tool is not among them, as on a phone: apps see only that accessibility is on.
    fn infos(&self, env: &Env, kinds: i32) -> Result<Ref, Thrown> {
        let all: Vec<_> =
            self.state.lock().running.iter().filter(|r| r.class != TOOL).map(|r| r.info.clone()).collect();
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        for info in all.iter().map(|info| info.get(env)).chain(self.reader(env)?) {
            if env.field::<i32>(info, "feedbackType")? & kinds != 0 {
                env.call::<bool>(out, "add", "(Ljava/lang/Object;)Z", (info,))?;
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

    /// The windows of the screen may be others now. Services forget what they know about them.
    pub fn windows_changed(&self, env: &Env) -> Result<(), Thrown> {
        if !self.runs() || !self.windows.have_changed(env)? {
            return Ok(());
        }
        let types = "(III)Landroid/view/accessibility/AccessibilityEvent;";
        let class = "android/view/accessibility/AccessibilityEvent";
        let event = env.call_static(class, "obtainWindowsChangedEvent", types, (0, -1, WINDOW_ADDED))?;
        self.event(env, event)
    }

    pub fn runs(&self) -> bool {
        !self.state.lock().running.is_empty()
    }

    /// Shows a key to the service. The app gets it when the service does not keep it.
    pub fn filter(&self, env: &Env, key: Key) -> Result<(), Thrown> {
        for (client, info) in self.clients() {
            if env.field::<i32>(info.get(env), "flags")? & FILTER_KEYS != 0 {
                let event = crate::natives::view::input::key_object(env, &key, FROM_SYSTEM)?;
                let sequence = {
                    let mut state = self.state.lock();
                    state.last += 1;
                    let sequence = state.last;
                    state.held.push(Held { sequence, key });
                    sequence
                };
                let types = "(Landroid/view/KeyEvent;I)V";
                return env.call(client.get(env), "onKeyEvent", types, (event, sequence));
            }
        }
        send(env, key);
        Ok(())
    }

    fn key_done(&self, env: &Env, handled: bool, sequence: i32) {
        let held = {
            let mut state = self.state.lock();
            let at = state.held.iter().position(|h| h.sequence == sequence);
            at.map(|at| state.held.remove(at))
        };
        if let Some(held) = held.filter(|_| !handled) {
            send(env, held.key);
        }
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(accessibility(env))
        .method("addClient", |a: &A, env: &Env, client: Ref| {
            a.listeners.add(env, client, ())?;
            // The state is in the high half, and the kinds of events that somebody wants are in the low one. A service says
            // later which ones it takes, so these are all.
            Ok(i64::from(a.flags()) << 32 | i64::from(u32::MAX))
        })
        .method("removeClient", |a: &A, env: &Env, client: Ref| {
            a.listeners.remove(env, client);
            true
        })
        .method(
            "registerUiTestAutomationService",
            |a: &A, env: &Env, owner: Ref, client: Ref, _info: Ref, _user: i32, _flags: i32| {
                a.register_tool(env, owner, client)
            },
        )
        .method("unregisterUiTestAutomationService", |a: &A, env: &Env, _client: Ref| a.disconnect_tool(env))
        .method("getInstalledAccessibilityServiceList", |a: &A, env: &Env| a.installed(env))
        .method("getEnabledAccessibilityServiceList", |a: &A, env: &Env, kinds: i32| a.infos(env, kinds))
        .method("getRecommendedTimeoutMillis", |_: &A, _: &Env| 0i64)
        .method(
            "addAccessibilityInteractionConnection",
            |a: &A, env: &Env, window: Ref, _token: Ref, views: Ref| a.windows.add(env, window, views),
        )
        .method("removeAccessibilityInteractionConnection", |a: &A, env: &Env, window: Ref| {
            a.windows.remove(env, window);
        })
        .method("setAccessibilityWindowAttributes", |_: &A, _: &Env| {})
        .method("getFocusStrokeWidth", |_: &A, _: &Env| 4)
        .method("getFocusColor", |_: &A, _: &Env| 0xbf39_b500_u32 as i32)
        .method("sendAccessibilityEvent", |a: &A, env: &Env, event: Ref| a.event(env, event))
        .build(env)
}
