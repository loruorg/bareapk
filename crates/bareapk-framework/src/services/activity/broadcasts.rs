//! Broadcasts: who receives an intent, and in which order.
//!
//! Receivers that code has registered get an unordered broadcast at once. All others wait in a queue: each one starts when
//! the one before it has finished.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use bareapk_control::LogLevel;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::stack::Stack;
use crate::java;
use crate::services::package::{info, matches};
use crate::services::policy;
use crate::session::Session;

const FLAG_REGISTERED_ONLY: i32 = 0x4000_0000;
const FLAG_INCLUDE_BACKGROUND: i32 = 0x0100_0000;
/// An app for this version or a newer one hears in its manifest only what names the app.
const NAMED_ONLY: i32 = 26;
/// Actions of the system that all manifests hear nevertheless.
const FOR_ALL: [&str; 10] = [
    "android.accounts.LOGIN_ACCOUNTS_CHANGED",
    "android.intent.action.BOOT_COMPLETED",
    "android.intent.action.DOWNLOAD_COMPLETE",
    "android.intent.action.EVENT_REMINDER",
    "android.intent.action.LOCALE_CHANGED",
    "android.intent.action.LOCKED_BOOT_COMPLETED",
    "android.intent.action.MY_PACKAGE_REPLACED",
    "android.intent.action.PROVIDER_CHANGED",
    "android.intent.action.TIMEZONE_CHANGED",
    "android.intent.action.TIME_SET",
];
/// `BatteryManager` and the action that every app may ask for at any time.
const BATTERY_CHANGED: &str = "android.intent.action.BATTERY_CHANGED";
const SUCCESS: i32 = 0;
/// `ActivityManager.PROCESS_STATE_TOP`.
const STATE_TOP: i32 = 2;

struct Registered {
    /// `IIntentReceiver`.
    receiver: Global,
    filter: Global,
    priority: i32,
}

#[derive(Clone)]
enum Target {
    Registered(Arc<Registered>),
    /// `ActivityInfo` of a receiver in the manifest, and the priority of its filter.
    Manifest(Arc<Global>, i32),
}

impl Target {
    fn priority(&self) -> i32 {
        match self {
            Target::Registered(r) => r.priority,
            Target::Manifest(_, priority) => *priority,
        }
    }
}

/// What a receiver leaves for the next one.
#[derive(Clone, Default)]
pub(crate) struct Outcome {
    pub code: i32,
    pub data: Option<String>,
    /// `Bundle`.
    pub extras: Option<Arc<Global>>,
}

struct Broadcast {
    intent: Arc<Global>,
    targets: VecDeque<Target>,
    /// Hears the last outcome.
    result_to: Option<Arc<Global>>,
    outcome: Outcome,
    ordered: bool,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Broadcast>,
    active: Option<Broadcast>,
}

pub(crate) struct Broadcasts {
    session: Arc<Session>,
    stack: Arc<Stack>,
    receivers: Mutex<Vec<Arc<Registered>>>,
    /// Last intents of `sendStickyBroadcast`, by action.
    sticky: Mutex<HashMap<String, Arc<Global>>>,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Broadcasts>>);

pub(crate) fn broadcasts(env: &Env) -> Arc<Broadcasts> {
    let make = || {
        Arc::new(Broadcasts {
            session: crate::session::session(env),
            stack: super::stack(env),
            receivers: Mutex::default(),
            sticky: Mutex::default(),
            queue: Mutex::default(),
        })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// If somebody could have registered a receiver.
pub(crate) fn exist(vm: &Vm) -> bool {
    vm.extension::<Slot>().0.get().is_some()
}

/// How a broadcast is sent.
#[derive(Default)]
pub(crate) struct Options {
    pub mime: Option<String>,
    pub result_to: Ref,
    pub outcome: Outcome,
    pub ordered: bool,
    pub sticky: bool,
    /// What a receiver must have.
    pub permissions: Vec<String>,
}

impl Broadcasts {
    fn matching(&self, env: &Env, intent: Ref, mime: Option<&str>) -> Result<Vec<Arc<Registered>>, Thrown> {
        let all = self.receivers.lock().clone();
        let mut out = Vec::new();
        for r in all {
            if matches(env, r.filter.get(env), intent, mime)? {
                out.push(r);
            }
        }
        Ok(out)
    }

    /// Receivers of the manifest for an intent. Newer apps get one for everybody only when it needs a permission that no
    /// foreign app can have.
    fn declared(&self, env: &Env, intent: Ref, for_all: bool, options: &Options) -> Result<Vec<Target>, Thrown> {
        let packages = crate::services::find(env, "package")?;
        let text = "(Landroid/content/Intent;Ljava/lang/String;JI)Landroid/content/pm/ParceledListSlice;";
        let mime = java::text(env, options.mime.as_deref())?;
        let found: Ref =
            env.call(packages, "queryIntentReceivers", text, (intent, mime, info::get::META_DATA, 0))?;
        let mut out = Vec::new();
        java::for_each(env, env.call(found, "getList", "()Ljava/util/List;", ())?, |found| {
            let activity: Ref = env.field(found, "activityInfo")?;
            let version: i32 = env.field(env.field::<Ref>(activity, "applicationInfo")?, "targetSdkVersion")?;
            if for_all
                && version >= NAMED_ONLY
                && !policy::need_signature(env, &self.session, &options.permissions)
            {
                return self.refuse(env, intent, activity);
            }
            let priority = env.field(found, "priority")?;
            out.push(Target::Manifest(Arc::new(env.global(activity)), priority));
            Ok(())
        })?;
        Ok(out)
    }

    /// Says in the log why a receiver of the manifest hears nothing, as a phone does.
    fn refuse(&self, env: &Env, intent: Ref, receiver: Ref) -> Result<(), Thrown> {
        let intent = java::string(env, env.call(intent, "toString", "()Ljava/lang/String;", ())?)?.unwrap_or_default();
        let name = info::name_of(env, receiver)?;
        let name = env.call(name, "flattenToShortString", "()Ljava/lang/String;", ())?;
        let name = java::string(env, name)?.unwrap_or_default();
        let text = format!("Background execution not allowed: receiving {intent} to {name}");
        self.session.log.write(0, LogLevel::Warn, "BroadcastQueue".into(), text);
        Ok(())
    }

    pub fn send(&self, env: &Env, intent: Ref, options: Options) -> Result<i32, Thrown> {
        // The app can go on to use its object.
        let intent = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let kept = Arc::new(env.global(intent));
        if options.sticky
            && let Some(action) = java::text_field(env, intent, "mAction")?
        {
            self.sticky.lock().insert(action, kept.clone());
        }
        let mime = options.mime.as_deref();
        let component: Ref = env.field(intent, "mComponent")?;
        let package = java::text_field(env, intent, "mPackage")?;
        if package.as_deref().is_some_and(|p| self.session.package(p).is_none()) {
            return Ok(SUCCESS);
        }
        let registered = if component.is_null() { self.matching(env, intent, mime)? } else { Vec::new() };
        let flags: i32 = env.field(intent, "mFlags")?;
        let for_all = component.is_null() && package.is_none() && flags & FLAG_INCLUDE_BACKGROUND == 0;
        let mut targets = if flags & FLAG_REGISTERED_ONLY != 0 {
            Vec::new()
        } else {
            self.declared(env, intent, for_all, &options)?
        };
        if options.ordered {
            targets.splice(0..0, registered.into_iter().map(Target::Registered));
            targets.sort_by_key(|t| std::cmp::Reverse(t.priority()));
        } else {
            for target in registered {
                self.deliver_registered(
                    env,
                    intent,
                    &target.receiver,
                    &options.outcome,
                    false,
                    options.sticky,
                )?;
            }
        }
        if targets.is_empty() && options.result_to.is_null() {
            return Ok(SUCCESS);
        }
        let result_to = options.result_to.non_null().map(|r| Arc::new(env.global(r)));
        self.queue.lock().waiting.push_back(Broadcast {
            intent: kept,
            targets: targets.into(),
            result_to,
            outcome: options.outcome,
            ordered: options.ordered,
        });
        self.go_on(env)?;
        Ok(SUCCESS)
    }

    /// Sends an intent of the system, with extras that `fill` puts into it.
    pub fn send_system(
        &self,
        env: &Env,
        action: &str,
        fill: impl FnOnce(Ref) -> Result<(), Thrown>,
    ) -> Result<(), Thrown> {
        let name = env.new_string(action)?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (name,))?;
        fill(intent)?;
        if FOR_ALL.contains(&action) {
            env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (FLAG_INCLUDE_BACKGROUND,))?;
        }
        self.send(env, intent, Options::default()).map(|_| ())
    }

    /// Starts the next receiver of the queue, if none is running.
    fn go_on(&self, env: &Env) -> Result<(), Thrown> {
        loop {
            let (intent, target, outcome, ordered) = {
                let mut queue = self.queue.lock();
                if queue.active.is_some() {
                    return Ok(());
                }
                let Some(mut next) = queue.waiting.pop_front() else { return Ok(()) };
                match next.targets.pop_front() {
                    Some(target) => {
                        let step = (next.intent.clone(), target, next.outcome.clone(), next.ordered);
                        queue.active = Some(next);
                        step
                    }
                    None => {
                        drop(queue);
                        self.tell_result(env, &next)?;
                        continue;
                    }
                }
            };
            let intent = intent.get(env);
            return match &target {
                Target::Registered(r) => {
                    self.deliver_registered(env, intent, &r.receiver, &outcome, ordered, false)
                }
                Target::Manifest(info, _) => self.deliver_declared(env, intent, info, &outcome, ordered),
            };
        }
    }

    fn tell_result(&self, env: &Env, done: &Broadcast) -> Result<(), Thrown> {
        let Some(to) = &done.result_to else { return Ok(()) };
        self.deliver_registered(env, done.intent.get(env), to, &done.outcome, false, false)
    }

    /// A receiver has ended. An ordered broadcast takes what it left, and does not go on if it said so.
    pub fn finished(&self, env: &Env, outcome: Outcome, abort: bool) -> Result<(), Thrown> {
        {
            let mut queue = self.queue.lock();
            let Some(mut active) = queue.active.take() else { return Ok(()) };
            if active.ordered {
                active.outcome = outcome;
                if abort {
                    active.targets.clear();
                }
            }
            queue.waiting.push_front(active);
        }
        self.go_on(env)
    }

    fn deliver_registered(
        &self,
        env: &Env,
        intent: Ref,
        receiver: &Global,
        outcome: &Outcome,
        ordered: bool,
        sticky: bool,
    ) -> Result<(), Thrown> {
        let thread = self.stack.thread(env);
        let intent = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let data = java::text(env, outcome.data.as_deref())?;
        let extras = outcome.extras.as_ref().map_or(Ref::NULL, |e| e.get(env));
        let package = env.new_string(self.session.app.package())?;
        let uid = env.vm().os().getuid() as i32;
        let text = "(Landroid/content/IIntentReceiver;Landroid/content/Intent;ILjava/lang/String;\
                    Landroid/os/Bundle;ZZZIIILjava/lang/String;)V";
        // Without an order nobody waits for the end of the receiver.
        let arguments = (
            receiver.get(env),
            intent,
            outcome.code,
            data,
            extras,
            ordered,
            sticky,
            !ordered,
            0,
            STATE_TOP,
            uid,
            package,
        );
        env.call(thread, "scheduleRegisteredReceiver", text, arguments)
    }

    fn deliver_declared(
        &self,
        env: &Env,
        intent: Ref,
        info: &Global,
        outcome: &Outcome,
        ordered: bool,
    ) -> Result<(), Thrown> {
        let thread = self.stack.thread(env);
        let info = info.get(env);
        super::loading::prepare(env, &java::text_field(env, info, "packageName")?.unwrap_or_default())?;
        let copy = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let name = info::name_of(env, info)?;
        let text = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
        env.call::<Ref>(copy, "setComponent", text, (name,))?;
        let compat = "android/content/res/CompatibilityInfo";
        let compat = env.static_field::<Ref>(compat, "DEFAULT_COMPATIBILITY_INFO")?;
        let data = java::text(env, outcome.data.as_deref())?;
        let extras = outcome.extras.as_ref().map_or(Ref::NULL, |e| e.get(env));
        let package = env.new_string(self.session.app.package())?;
        let uid = env.vm().os().getuid() as i32;
        let text = "(Landroid/content/Intent;Landroid/content/pm/ActivityInfo;\
                    Landroid/content/res/CompatibilityInfo;ILjava/lang/String;Landroid/os/Bundle;\
                    ZZIIILjava/lang/String;)V";
        let arguments =
            (copy, info, compat, outcome.code, data, extras, ordered, false, 0, STATE_TOP, uid, package);
        env.call(thread, "scheduleReceiver", text, arguments)
    }

    /// Adds a receiver. Gives the last intent that stays for its actions, or null.
    pub fn register(&self, env: &Env, receiver: Ref, filter: Ref) -> Result<Ref, Thrown> {
        let mut stays: Vec<Arc<Global>> = self.sticky.lock().values().cloned().collect();
        stays.push(Arc::new(env.global(self.battery(env)?)));
        let mut found = Vec::new();
        for intent in stays {
            if matches(env, filter, intent.get(env), None)? {
                found.push(intent);
            }
        }
        if !receiver.is_null() {
            let priority = env.call(filter, "getPriority", "()I", ())?;
            let new =
                Arc::new(Registered { receiver: env.global(receiver), filter: env.global(filter), priority });
            self.receivers.lock().push(new.clone());
            for intent in &found {
                self.deliver_registered(
                    env,
                    intent.get(env),
                    &new.receiver,
                    &Outcome::default(),
                    false,
                    true,
                )?;
            }
        }
        Ok(found.first().map_or(Ref::NULL, |i| i.get(env)))
    }

    pub fn unregister(&self, env: &Env, receiver: Ref) {
        self.receivers.lock().retain(|r| r.receiver.get(env) != receiver);
    }

    /// The intent with the state of the battery.
    fn battery(&self, env: &Env) -> Result<Ref, Thrown> {
        let action = env.new_string(BATTERY_CHANGED)?;
        let out = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let state = self.session.device.state();
        let full = state.battery_percent == 100;
        // `BatteryManager.EXTRA_*`: charging 2, discharging 3, full 5, plugged into the wall 1, good health 2.
        let status = if !state.charging {
            3
        } else if full {
            5
        } else {
            2
        };
        for (name, value) in [
            ("level", state.battery_percent.into()),
            ("scale", 100),
            ("status", status),
            ("plugged", state.charging.into()),
            ("health", 2),
            ("voltage", 4200),
            ("temperature", 250),
        ] {
            put_int(env, out, name, value)?;
        }
        let (name, value) = (env.new_string("present")?, true);
        env.call::<Ref>(out, "putExtra", "(Ljava/lang/String;Z)Landroid/content/Intent;", (name, value))?;
        let (name, value) = (env.new_string("technology")?, env.new_string("Li-ion")?);
        let text = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(out, "putExtra", text, (name, value))?;
        Ok(out)
    }

    /// The controller has changed the battery.
    pub fn battery_changed(&self, env: &Env) -> Result<(), Thrown> {
        let intent = self.battery(env)?;
        self.send(env, intent, Options::default())?;
        let state = self.session.device.state();
        let connected = if state.charging { "CONNECTED" } else { "DISCONNECTED" };
        self.send_system(env, &format!("android.intent.action.ACTION_POWER_{connected}"), |_| Ok(()))
    }
}

pub(crate) fn put_int(env: &Env, intent: Ref, name: &str, value: i32) -> Result<(), Thrown> {
    let name = env.new_string(name)?;
    let text = "(Ljava/lang/String;I)Landroid/content/Intent;";
    env.call::<Ref>(intent, "putExtra", text, (name, value)).map(|_| ())
}
