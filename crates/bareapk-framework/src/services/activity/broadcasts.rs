//! Broadcasts: who receives an intent, and in which order.
//!
//! Receivers that code has registered get an unordered broadcast at once. All others wait in a queue: each one starts when
//! the one before it has finished.

mod others;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock, Weak};

use bareapk_control::LogLevel;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::apart::{self, Part};
use super::stack::Stack;
use crate::java;
use crate::processes;
use crate::services::given::{Given, binder_of};
use crate::services::needs::is_system;
use crate::services::network;
use crate::services::package::platform::platform;
use crate::services::package::{info, matches};
use crate::services::policy;
use crate::session::{Session, app_user};
pub(crate) use others::{ended, receive, take};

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
/// The class of a receiver that an app has registered.
const RECEIVER_OF_APP: &str = "android/app/LoadedApk$ReceiverDispatcher$InnerReceiver";
/// The class of one that another process has registered.
const RECEIVER_ELSEWHERE: &str = "android/content/IIntentReceiver$Stub$Proxy";
/// `Process.INVALID_UID`
const INVALID_UID: i32 = -1;

/// `Context.RECEIVER_EXPORTED` and `RECEIVER_NOT_EXPORTED`.
const EXPORTED: i32 = 0x2;
const NOT_EXPORTED: i32 = 0x4;
/// Since Android 14 an app must say which of the two it wants, and what it sends to everybody reaches only what is exported.
const ANDROID_14: u32 = 34;
const MUST_SAY_EXPORTED: i64 = 161_145_287;
const ONLY_EXPORTED: i64 = 229_362_273;

/// Who hears a broadcast: an `IIntentReceiver`, and the `IApplicationThread` of its process.
#[derive(Clone)]
struct Ear {
    receiver: Given,
    thread: Given,
}

struct Registered {
    /// Name of the package that added it.
    package: Option<String>,
    ear: Ear,
    filter: Global,
    priority: i32,
    exported: bool,
    /// What a sender must have.
    permission: Option<String>,
}

/// What the code of an app says about a receiver that it adds.
#[derive(Default)]
pub(crate) struct Wish {
    pub package: Option<String>,
    pub permission: Option<String>,
    pub flags: i32,
}

/// Who sends a broadcast.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Sender {
    #[default]
    App,
    System,
    /// The command line and everything else that works from outside.
    Tool,
}

/// A receiver of the manifest.
#[derive(Clone)]
struct Declared {
    /// `ActivityInfo`.
    info: Arc<Global>,
    /// That of its filter.
    priority: i32,
    /// The process that it runs in, when that is not the first one.
    process: Option<String>,
}

#[derive(Clone)]
enum Target {
    Registered(Arc<Registered>),
    Manifest(Declared),
}

impl Target {
    fn priority(&self) -> i32 {
        match self {
            Target::Registered(r) => r.priority,
            Target::Manifest(declared) => declared.priority,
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
    /// The one that has it now.
    current: Option<Target>,
    /// Hears the last outcome.
    result_to: Option<Ear>,
    outcome: Outcome,
    ordered: bool,
    sender: Sender,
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

/// If somebody could have registered a receiver. Only the first process knows.
pub(crate) fn exist(vm: &Vm) -> bool {
    vm.extension::<Slot>().0.get().is_some() || crate::session::of(vm).is_some_and(|s| s.other().is_some())
}

/// How a broadcast is sent.
#[derive(Default)]
pub(crate) struct Options {
    pub mime: Option<String>,
    pub result_to: Ref,
    /// `IApplicationThread` of the process with `result_to`. Null for this one.
    pub thread: Ref,
    pub outcome: Outcome,
    pub ordered: bool,
    pub sticky: bool,
    /// What a receiver must have, and what it must not have.
    pub permissions: Vec<String>,
    pub excluded: Vec<String>,
    pub from: Sender,
}

impl Options {
    pub fn of_system() -> Self {
        Self { from: Sender::System, ..Self::default() }
    }
}

/// What decides if a receiver gets a broadcast.
struct Door<'a> {
    exported: bool,
    /// What a sender must have.
    permission: Option<&'a str>,
}

/// If what an app sends to everybody reaches only parts that are exported.
pub(crate) fn needs_exported(session: &Session) -> bool {
    session.has_change(ONLY_EXPORTED, ANDROID_14)
}

/// Refuses what only the system may tell others.
pub(crate) fn check_sender(env: &Env, session: &Session, intent: Ref, is_sticky: bool) -> Result<(), Thrown> {
    let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
    if is_system() {
        return Ok(());
    }
    if is_protected(env, &action) {
        let os = env.vm().os();
        let (pid, uid) = (os.getpid(), app_user(env));
        let text =
            format!("Permission Denial: not allowed to send broadcast {action} from pid={pid}, uid={uid}");
        return Err(env.throw("java/lang/SecurityException", &text));
    }
    if is_sticky {
        check_sticky(env, session, "broadcastIntent() requesting a sticky broadcast from")
    } else {
        Ok(())
    }
}

pub(crate) fn check_sticky(env: &Env, session: &Session, what: &str) -> Result<(), Thrown> {
    const STICKY: &str = "android.permission.BROADCAST_STICKY";
    if is_system() || session.may(STICKY) {
        return Ok(());
    }
    let os = env.vm().os();
    let (pid, uid) = (os.getpid(), app_user(env));
    let text = format!("Permission Denial: {what} pid={pid}, uid={uid} requires {STICKY}");
    Err(env.throw("java/lang/SecurityException", &text))
}

/// Broadcasts that most apps wait for. The description of the platform has all, but it takes a while to read.
const OFTEN: [&str; 14] = [
    "android.app.action.NEXT_ALARM_CLOCK_CHANGED",
    "android.intent.action.ACTION_POWER_CONNECTED",
    "android.intent.action.ACTION_POWER_DISCONNECTED",
    "android.intent.action.BATTERY_CHANGED",
    "android.intent.action.CONFIGURATION_CHANGED",
    "android.intent.action.HEADSET_PLUG",
    "android.intent.action.LOCALE_CHANGED",
    "android.intent.action.SCREEN_OFF",
    "android.intent.action.SCREEN_ON",
    "android.intent.action.TIMEZONE_CHANGED",
    "android.intent.action.TIME_SET",
    "android.intent.action.TIME_TICK",
    "android.intent.action.USER_PRESENT",
    "android.net.conn.CONNECTIVITY_CHANGE",
];

/// The actions of a filter.
fn actions(env: &Env, filter: Ref) -> Result<Vec<String>, Thrown> {
    let count: i32 = env.call(filter, "countActions", "()I", ())?;
    let name = |at| java::string(env, env.call(filter, "getAction", "(I)Ljava/lang/String;", (at,))?);
    Ok((0..count).map(name).collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
}

/// If only the system may send a broadcast.
pub(crate) fn is_protected(env: &Env, action: &str) -> bool {
    OFTEN.contains(&action)
        || (action.starts_with("android.") || action.starts_with("com.android."))
            && platform(env).is_some_and(|p| p.manifest.protected_broadcasts.iter().any(|p| p == action))
}

impl Broadcasts {
    fn matching(
        &self,
        env: &Env,
        intent: Ref,
        for_all: bool,
        options: &Options,
    ) -> Result<Vec<Arc<Registered>>, Thrown> {
        let all = self.receivers.lock().clone();
        let mut out = Vec::new();
        for r in all {
            if !matches(env, r.filter.get(env), intent, options.mime.as_deref())? {
                continue;
            }
            let door = Door { exported: r.exported, permission: r.permission.as_deref() };
            match self.refusal(&door, for_all, options) {
                Some(why) => self.refuse(env, intent, "a receiver of the app", &why)?,
                None => out.push(r),
            }
        }
        Ok(out)
    }

    /// Why a receiver may not get a broadcast, if there is a reason. All packages of the process have the same permissions.
    fn refusal(&self, door: &Door<'_>, for_all: bool, options: &Options) -> Option<String> {
        let has = |name: &String| self.session.may(name);
        if let Some(name) = options.permissions.iter().find(|name| !has(name)) {
            return Some(format!("Permission Denial: it needs {name}"));
        }
        if let Some(name) = options.excluded.iter().find(|name| has(name)) {
            return Some(format!("Permission Denial: it must not have {name}"));
        }
        let of_app = options.from == Sender::App;
        if !door.exported && options.from == Sender::Tool {
            return Some("Permission Denial: it is not exported".into());
        }
        if !door.exported && of_app && for_all && needs_exported(&self.session) {
            return Some("Implicit intents reach only what is exported".into());
        }
        let missing = door.permission.filter(|name| of_app && !self.session.may(name));
        missing.map(|name| format!("Permission Denial: its senders need {name}"))
    }

    /// Receivers of the manifest for an intent. Newer apps get one for everybody only when it needs a permission that no
    /// foreign app can have.
    fn declared(
        &self,
        env: &Env,
        intent: Ref,
        for_all: bool,
        options: &Options,
    ) -> Result<Vec<Target>, Thrown> {
        let flags: i32 = env.field(intent, "mFlags")?;
        let packages = crate::services::find(env, "package")?;
        let text = "(Landroid/content/Intent;Ljava/lang/String;JI)Landroid/content/pm/ParceledListSlice;";
        let mime = java::text(env, options.mime.as_deref())?;
        let found: Ref =
            env.call(packages, "queryIntentReceivers", text, (intent, mime, info::get::META_DATA, 0))?;
        let mut out = Vec::new();
        java::for_each(env, env.call(found, "getList", "()Ljava/util/List;", ())?, |found| {
            let activity: Ref = env.field(found, "activityInfo")?;
            // Broadcasts do not start an app that somebody has stopped.
            let package = java::text_field(env, activity, "packageName")?.unwrap_or_default();
            if super::loading::is_stopped(&self.session, &package) {
                return Ok(());
            }
            let version: i32 =
                env.field(env.field::<Ref>(activity, "applicationInfo")?, "targetSdkVersion")?;
            let permission = java::text_field(env, activity, "permission")?;
            // A tool that names a part of the app reaches it, as it does with activities.
            let is_named = options.from == Sender::Tool && !env.field::<Ref>(intent, "mComponent")?.is_null();
            let exported = is_named || env.field(activity, "exported")?;
            let door = Door { exported, permission: permission.as_deref() };
            let mut why = self.refusal(&door, for_all, options);
            let is_wide = for_all && flags & FLAG_INCLUDE_BACKGROUND == 0 && version >= NAMED_ONLY;
            if is_wide && !policy::need_signature(env, &self.session, &options.permissions) {
                why = Some("Background execution not allowed".into());
            }
            if let Some(why) = why {
                let name = info::name_of(env, activity)?;
                let name = env.call(name, "flattenToShortString", "()Ljava/lang/String;", ())?;
                return self.refuse(env, intent, &java::string(env, name)?.unwrap_or_default(), &why);
            }
            let priority = env.field(found, "priority")?;
            let process = processes::elsewhere(env, &self.session, activity)?;
            let info = Arc::new(env.global(activity));
            out.push(Target::Manifest(Declared { info, priority, process }));
            Ok(())
        })?;
        Ok(out)
    }

    /// Says in the log why a receiver hears nothing, as a phone does.
    fn refuse(&self, env: &Env, intent: Ref, receiver: &str, why: &str) -> Result<(), Thrown> {
        let intent = java::string(env, env.call(intent, "toString", "()Ljava/lang/String;", ())?)?;
        let text = format!("{why}: receiving {} to {receiver}", intent.unwrap_or_default());
        self.session.log.write(0, LogLevel::Warn, "BroadcastQueue".into(), text);
        Ok(())
    }

    pub fn send(&self, env: &Env, intent: Ref, options: Options) -> Result<i32, Thrown> {
        if self.session.other().is_some() {
            return others::send(env, intent, &options).map(|()| SUCCESS);
        }
        // The app can go on to use its object.
        let intent = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let kept = Arc::new(env.global(intent));
        if options.sticky
            && let Some(action) = java::text_field(env, intent, "mAction")?
        {
            self.sticky.lock().insert(action, kept.clone());
        }
        let component: Ref = env.field(intent, "mComponent")?;
        let package = java::text_field(env, intent, "mPackage")?;
        if package.as_deref().is_some_and(|p| self.session.package(p).is_none()) {
            return Ok(SUCCESS);
        }
        let for_all = component.is_null() && package.is_none();
        let registered =
            if component.is_null() { self.matching(env, intent, for_all, &options)? } else { Vec::new() };
        let flags: i32 = env.field(intent, "mFlags")?;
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
                self.deliver_registered(env, intent, &target.ear, &options.outcome, false, options.sticky)?;
            }
        }
        if targets.is_empty() && options.result_to.is_null() {
            return Ok(SUCCESS);
        }
        let result_to = options.result_to.non_null().map(|to| self.ear(env, to, options.thread));
        self.queue.lock().waiting.push_back(Broadcast {
            intent: kept,
            targets: targets.into(),
            current: None,
            result_to,
            outcome: options.outcome,
            ordered: options.ordered,
            sender: options.from,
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
        self.send(env, intent, Options::of_system()).map(|_| ())
    }

    /// What the receiver that runs now hears from the system, if the system has sent it.
    pub fn system_action(&self, env: &Env) -> Result<Option<String>, Thrown> {
        let intent = {
            let queue = self.queue.lock();
            queue.active.as_ref().filter(|b| b.sender == Sender::System).map(|b| b.intent.clone())
        };
        intent.map_or(Ok(None), |intent| java::text_field(env, intent.get(env), "mAction"))
    }

    /// Takes back an intent that stays for new receivers.
    pub fn forget_sticky(&self, env: &Env, intent: Ref) -> Result<(), Thrown> {
        if let Some(action) = java::text_field(env, intent, "mAction")? {
            self.sticky.lock().remove(&action);
        }
        Ok(())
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
                        next.current = Some(target.clone());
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
                    self.deliver_registered(env, intent, &r.ear, &outcome, ordered, false)
                }
                Target::Manifest(Declared { info, process, .. }) => match process
                    .clone()
                    // It can have waited until after the end of the first process.
                    .or_else(|| processes::instead_of_first(&self.session))
                {
                    None => self.deliver_declared(env, intent, info.get(env), &outcome, ordered),
                    Some(process) => {
                        self.deliver_elsewhere(env, &process, intent, info.get(env), &outcome, ordered)
                    }
                },
            };
        }
    }

    fn tell_result(&self, env: &Env, done: &Broadcast) -> Result<(), Thrown> {
        let Some(to) = &done.result_to else { return Ok(()) };
        self.deliver_registered(env, done.intent.get(env), to, &done.outcome, false, false)
    }

    /// The receiver that has the broadcast now is gone, so the next one gets it.
    fn skip(&self, env: &Env) -> Result<(), Thrown> {
        let outcome = self.queue.lock().active.as_ref().map(|active| active.outcome.clone());
        outcome.map_or(Ok(()), |outcome| self.finished(env, outcome, false))
    }

    /// If the receiver that has a broadcast now is like this.
    fn waits_for(&self, is_it: impl Fn(&Target) -> bool) -> bool {
        self.queue.lock().active.as_ref().and_then(|active| active.current.as_ref()).is_some_and(is_it)
    }

    /// The process of a receiver has ended.
    fn lost(&self, env: &Env, gone: &Weak<Registered>) -> Result<(), Thrown> {
        let is_it = |r: &Arc<Registered>| std::ptr::eq(Arc::as_ptr(r), gone.as_ptr());
        let waits = self.waits_for(|target| matches!(target, Target::Registered(r) if is_it(r)));
        self.receivers.lock().retain(|r| !is_it(r));
        if waits { self.skip(env) } else { Ok(()) }
    }

    fn ear(&self, env: &Env, receiver: Ref, thread: Ref) -> Ear {
        let thread = thread.non_null().unwrap_or_else(|| self.stack.thread(env));
        Ear { receiver: Given::new(env, receiver), thread: Given::new(env, thread) }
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
        ear: &Ear,
        outcome: &Outcome,
        ordered: bool,
        sticky: bool,
    ) -> Result<(), Thrown> {
        let intent = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let data = java::text(env, outcome.data.as_deref())?;
        let extras = outcome.extras.as_ref().map_or(Ref::NULL, |e| e.get(env));
        // Only the receivers of the platform can hear who sends. For one of the shell, a sender is an error in the log.
        let receiver = ear.receiver.get(env);
        let hears_sender = [RECEIVER_OF_APP, RECEIVER_ELSEWHERE]
            .into_iter()
            .try_fold(false, |hears, class| Ok(hears || env.is_instance(receiver, env.find_class(class)?)))?;
        let (uid, package) = if hears_sender {
            (app_user(env) as i32, env.new_string(self.session.app.package())?)
        } else {
            (INVALID_UID, Ref::NULL)
        };
        let text = "(Landroid/content/IIntentReceiver;Landroid/content/Intent;ILjava/lang/String;\
                    Landroid/os/Bundle;ZZZIIILjava/lang/String;)V";
        // Without an order nobody waits for the end of the receiver.
        let arguments = (
            receiver,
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
        ear.thread.tell(env, |thread| env.call(thread, "scheduleRegisteredReceiver", text, arguments))
    }

    fn deliver_declared(
        &self,
        env: &Env,
        intent: Ref,
        info: Ref,
        outcome: &Outcome,
        ordered: bool,
    ) -> Result<(), Thrown> {
        super::loading::prepare(env, &java::text_field(env, info, "packageName")?.unwrap_or_default())?;
        apart::note(env, Part::Receiver, info)?;
        self.hand_over(env, self.stack.thread(env), intent, info, outcome, ordered)
    }

    /// Gives a broadcast to a receiver of the manifest in another process, and starts that one when it does not run.
    fn deliver_elsewhere(
        &self,
        env: &Env,
        process: &str,
        intent: Ref,
        info: Ref,
        outcome: &Outcome,
        ordered: bool,
    ) -> Result<(), Thrown> {
        let package = java::text_field(env, info, "packageName")?.unwrap_or_default();
        // The receivers that code has added hear of a broadcast through the same binder, and that keeps the order.
        if let Some(thread) = self.stack.thread_of(process, &package) {
            return thread.tell(env, |thread| self.hand_over(env, thread, intent, info, outcome, ordered));
        }
        let errand = others::pack(env, intent, info, outcome, ordered)?;
        if let Err(why) = self.session.processes.ask(process, errand) {
            let text = format!("nothing goes to the process {process}: {why}");
            self.session.log_error("ActivityManager", &text);
            return self.skip(env);
        }
        Ok(())
    }

    /// Gives a broadcast for a receiver of the manifest to the `IApplicationThread` of its process.
    fn hand_over(
        &self,
        env: &Env,
        thread: Ref,
        intent: Ref,
        info: Ref,
        outcome: &Outcome,
        ordered: bool,
    ) -> Result<(), Thrown> {
        let copy = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let name = info::name_of(env, info)?;
        let text = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
        env.call::<Ref>(copy, "setComponent", text, (name,))?;
        let compat = "android/content/res/CompatibilityInfo";
        let compat = env.static_field::<Ref>(compat, "DEFAULT_COMPATIBILITY_INFO")?;
        let data = java::text(env, outcome.data.as_deref())?;
        let extras = outcome.extras.as_ref().map_or(Ref::NULL, |e| e.get(env));
        let package = env.new_string(self.session.app.package())?;
        let uid = app_user(env) as i32;
        let text = "(Landroid/content/Intent;Landroid/content/pm/ActivityInfo;\
                    Landroid/content/res/CompatibilityInfo;ILjava/lang/String;Landroid/os/Bundle;\
                    ZZIIILjava/lang/String;)V";
        let arguments =
            (copy, info, compat, outcome.code, data, extras, ordered, false, 0, STATE_TOP, uid, package);
        env.call(thread, "scheduleReceiver", text, arguments)
    }

    /// Forgets the receivers that the code of a package has added.
    pub fn stop_package(&self, package: &str) {
        self.receivers.lock().retain(|r| r.package.as_deref() != Some(package));
    }

    /// Adds a receiver of the process with this `IApplicationThread`. Gives the last intent that stays for its actions, or null.
    pub fn register(
        &self,
        env: &Env,
        (receiver, thread): (Ref, Ref),
        filter: Ref,
        wish: Wish,
    ) -> Result<Ref, Thrown> {
        if wish.flags & EXPORTED != 0 && wish.flags & NOT_EXPORTED != 0 {
            let text = "Receiver can't specify both RECEIVER_EXPORTED and RECEIVER_NOT_EXPORTED flag";
            return Err(env.throw("java/lang/IllegalArgumentException", text));
        }
        let actions = actions(env, filter)?;
        let must_say = !receiver.is_null() && wish.flags & (EXPORTED | NOT_EXPORTED) == 0;
        if must_say
            && self.session.has_change(MUST_SAY_EXPORTED, ANDROID_14)
            && !actions.iter().all(|action| is_protected(env, action))
        {
            let text = format!(
                "{}: One of RECEIVER_EXPORTED or RECEIVER_NOT_EXPORTED should be specified when a receiver isn't \
                 being registered exclusively for system broadcasts",
                self.session.app.package()
            );
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        let mut stays: Vec<Arc<Global>> = self.sticky.lock().values().cloned().collect();
        for action in &actions {
            stays.extend(self.state(env, action)?.map(|intent| Arc::new(env.global(intent))));
        }
        let mut found = Vec::new();
        for intent in stays {
            if matches(env, filter, intent.get(env), None)? {
                found.push(intent);
            }
        }
        if !receiver.is_null() {
            let priority = env.call(filter, "getPriority", "()I", ())?;
            let new = Arc::new(Registered {
                package: wish.package,
                ear: self.ear(env, receiver, thread),
                filter: env.global(filter),
                priority,
                exported: wish.flags & NOT_EXPORTED == 0,
                permission: wish.permission,
            });
            self.receivers.lock().push(new.clone());
            let weak = Arc::downgrade(&new);
            new.ear.receiver.when_gone(env, move |env| {
                env.ignore(broadcasts(env).lost(env, &weak));
            })?;
            for intent in &found {
                self.deliver_registered(env, intent.get(env), &new.ear, &Outcome::default(), false, true)?;
            }
        }
        Ok(found.first().map_or(Ref::NULL, |i| i.get(env)))
    }

    pub fn unregister(&self, env: &Env, receiver: Ref) {
        let binder = binder_of(env, receiver);
        self.receivers.lock().retain(|r| !r.ear.receiver.has(env, binder));
    }

    /// The last broadcast of the system about a part of the device, which each new receiver gets at once.
    fn state(&self, env: &Env, action: &str) -> Result<Option<Ref>, Thrown> {
        if action == BATTERY_CHANGED {
            return self.battery(env).map(Some);
        }
        let is_wifi = action == "android.net.wifi.WIFI_STATE_CHANGED";
        let is_ringer = action == "android.media.RINGER_MODE_CHANGED";
        if !is_wifi && !is_ringer && !network::STATES.contains(&action) {
            return Ok(None);
        }
        let intent =
            env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (env.new_string(action)?,))?;
        if is_wifi {
            // `WifiManager.WIFI_STATE_ENABLED` after `WIFI_STATE_ENABLING`.
            put_int(env, intent, "wifi_state", 3)?;
            put_int(env, intent, "previous_wifi_state", 2)?;
        } else if is_ringer {
            let audio = crate::services::interface(env, "audio")?;
            let mode = env.call(audio, "getRingerModeExternal", "()I", ())?;
            put_int(env, intent, "android.media.EXTRA_RINGER_MODE", mode)?;
        } else {
            network::describe(env, action, intent)?;
        }
        Ok(Some(intent))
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
        self.send(env, intent, Options::of_system())?;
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
