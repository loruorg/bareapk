//! The activities of the app and their life: which one is on top, and what each is told next.
//!
//! The app is told with `ClientTransaction`s, which its main thread runs later. It answers through
//! `IActivityClientController`, and the answer to one step starts the next.

mod changes;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;

use bareapk_apk::manifest::Component;
use bareapk_control::{Event, ExitReason};
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::sleep;
use crate::java;
use crate::launch::Waiting;
use crate::natives::os::{binder, looper};
use crate::services::alarm;
use crate::services::package::info;
use crate::services::{shortcut, window};
use crate::session::Session;

const PROCESS_STATE_TOP: i32 = 2;
/// Milliseconds after which a phone no longer waits until a new activity rests.
const IDLE_TIMEOUT: i64 = 10_000;
/// Results of `startActivity`.
const START_SUCCESS: i32 = 0;
const START_DELIVERED_TO_TOP: i32 = 3;
const RESULT_CANCELED: i32 = 0;
/// `ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN`.
const TRIM_UI_HIDDEN: i32 = 20;

/// Flags of an intent.
const FLAG_NEW_TASK: i32 = 0x1000_0000;
const FLAG_SINGLE_TOP: i32 = 0x2000_0000;
const FLAG_CLEAR_TOP: i32 = 0x0400_0000;
const FLAG_CLEAR_TASK: i32 = 0x0000_8000;
const FLAG_FORWARD_RESULT: i32 = 0x0200_0000;
const FLAG_NO_HISTORY: i32 = 0x4000_0000;
const FLAG_REORDER_TO_FRONT: i32 = 0x0002_0000;

const HOME: &str = "android.intent.category.HOME";

const LAUNCH_SINGLE_TOP: i32 = 1;
const LAUNCH_SINGLE_TASK: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Waits until the activity below has paused.
    Waiting,
    Resumed,
    Pausing,
    Paused,
    Stopped,
    Destroying,
}

/// If an activity is a home screen.
fn is_home(activity: &Component) -> bool {
    activity.filters.iter().any(|f| f.has_category(HOME))
}

/// Who gets the result of an activity.
#[derive(Clone)]
struct ResultTo {
    id: u64,
    /// The fragment or other part that asked.
    who: Option<String>,
    code: i32,
}

/// A result that waits for its activity.
struct Outcome {
    to: ResultTo,
    code: i32,
    data: Option<Global>,
}

struct Record {
    id: u64,
    /// `android:process`. All run in one, so it matters only when that ends.
    process: String,
    /// The intent for a new process, if this is not the one of the activity.
    parcel: Option<Vec<u8>>,
    token: Arc<Global>,
    package: String,
    class: String,
    intent: Arc<Global>,
    /// `ActivityInfo`.
    info: Arc<Global>,
    no_history: bool,
    state: State,
    finishing: bool,
    /// Whether what lies below can be seen through it.
    translucent: bool,
    result_to: Option<ResultTo>,
    /// Orientation that the activity asked for.
    orientation: i32,
    results: Vec<Outcome>,
    /// `ReferrerIntent`s that came before the activity was made.
    new_intents: Vec<Global>,
    /// `Bundle` of a stopped activity.
    saved: Option<Global>,
    /// Changes of the device that the activity has not heard of, as `ActivityInfo.CONFIG_*`.
    changes: i32,
}

#[derive(Default)]
struct Records {
    list: Vec<Record>,
    next: u64,
}

pub(crate) struct Stack {
    session: Arc<Session>,
    records: Mutex<Records>,
    /// `IApplicationThread` of the app.
    thread: Mutex<Option<Arc<Global>>>,
    /// `IActivityClientController`.
    controller: Mutex<Option<Arc<Global>>>,
    /// The end of the session: activities that have not stopped yet, and who waits for them.
    closing: Mutex<Option<(Vec<u64>, SyncSender<()>)>>,
    /// Nobody sees the screen, so no activity is resumed.
    unseen: AtomicBool,
    /// More activities come at once, so none is started yet.
    held: AtomicBool,
    /// Another program was in front since a person last touched the app.
    visited: AtomicBool,
}

/// Everything that a start needs beside the intent.
#[derive(Clone, Default)]
pub(crate) struct StartOptions {
    pub result_to: Ref,
    pub result_who: Option<String>,
    pub request_code: i32,
}

/// Makes a transaction item and fills its fields by name, so that versions of the platform with other factories work.
struct Item<'a> {
    env: &'a Env,
    object: Ref,
}

impl<'a> Item<'a> {
    fn new(env: &'a Env, name: &str) -> Result<Self, Thrown> {
        let class = format!("android/app/servertransaction/{name}");
        Ok(Self { env, object: env.new_object(&class, "()V", ())? })
    }

    /// Sets a field. A version that does not have it needs no value.
    fn set<T: bareapk_vm::JavaType>(self, name: &str, value: T) -> Self {
        // A failure inside of the class library is the same for the caller as a missing field.
        self.env.ignore(java::set_known(self.env, self.object, name, value));
        self
    }
}

/// If the theme of an activity lets what lies below shine through, as a dialog does.
fn is_translucent(env: &Env, info: Ref) -> Result<bool, Thrown> {
    let theme: i32 = env.call(info, "getThemeResource", "()I", ())?;
    let types = "()Landroid/app/Application;";
    let app: Ref = env.call_static("android/app/ActivityThread", "currentApplication", types, ())?;
    if theme == 0 || app.is_null() {
        return Ok(false);
    }
    let resources: Ref = env.call(app, "getResources", "()Landroid/content/res/Resources;", ())?;
    let types = "()Landroid/content/res/Resources$Theme;";
    let style: Ref = env.call(resources, "newTheme", types, ())?;
    env.call::<()>(style, "applyStyle", "(IZ)V", (theme, true))?;
    let value = env.new_object("android/util/TypedValue", "()V", ())?;
    for name in ["windowIsTranslucent", "windowIsFloating"] {
        let attribute = crate::system::resource(env, "attr", name)?;
        let types = "(ILandroid/util/TypedValue;Z)Z";
        if env.call::<bool>(style, "resolveAttribute", types, (attribute, value, true))?
            && env.field::<i32>(value, "data")? != 0
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// An intent as the bytes of a `Parcel`. One with open files or binders cannot leave its process and loses its extras.
fn to_bytes(env: &Env, intent: Ref) -> Result<Vec<u8>, Thrown> {
    java::to_parcel(env, intent).or_else(|thrown| {
        env.catch(thrown);
        let plain = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        env.set_field(plain, "mExtras", Ref::NULL)?;
        java::to_parcel(env, plain)
    })
}

impl Stack {
    /// The process that follows this one, if an activity waits for it.
    pub fn next_process(&self) -> Option<Waiting> {
        let records = self.records.lock();
        let waits = |r: &&Record| !r.finishing && r.parcel.is_some();
        let next = records.list.iter().rev().find(waits)?;
        Some(Waiting { process: next.process.clone(), intent: next.parcel.clone()? })
    }

    pub fn new(session: Arc<Session>) -> Self {
        Self {
            session,
            records: Mutex::default(),
            thread: Mutex::default(),
            controller: Mutex::default(),
            closing: Mutex::default(),
            unseen: AtomicBool::new(false),
            held: AtomicBool::new(false),
            visited: AtomicBool::new(false),
        }
    }

    pub fn set_thread(&self, env: &Env, thread: Ref) {
        *self.thread.lock() = Some(Arc::new(env.global(thread)));
    }

    pub fn thread(&self, env: &Env) -> Ref {
        let thread = self.thread.lock().clone();
        thread.map_or(Ref::NULL, |t| t.get(env))
    }

    pub fn set_controller(&self, env: &Env, controller: Ref) {
        *self.controller.lock() = Some(Arc::new(env.global(controller)));
    }

    /// Number of an activity by its token.
    fn find(&self, env: &Env, token: Ref) -> Option<u64> {
        let records = self.records.lock();
        records.list.iter().find(|r| r.token.get(env) == token).map(|r| r.id)
    }

    fn with<R>(&self, id: u64, run: impl FnOnce(&mut Record) -> R) -> Option<R> {
        self.records.lock().list.iter_mut().find(|r| r.id == id).map(run)
    }

    /// The highest activity that is not about to end.
    fn top(&self) -> Option<u64> {
        self.records.lock().list.iter().rev().find(|r| !r.finishing).map(|r| r.id)
    }

    pub fn visible_class(&self) -> Option<String> {
        let records = self.records.lock();
        records.list.iter().rev().find(|r| r.state == State::Resumed).map(|r| r.class.clone())
    }

    /// Class and state of every activity, the highest first.
    pub fn states(&self) -> Vec<(String, String, &'static str)> {
        let name = |state: State| match state {
            State::Waiting => "INITIALIZING",
            State::Resumed => "RESUMED",
            State::Pausing => "PAUSING",
            State::Paused => "PAUSED",
            State::Stopped => "STOPPED",
            State::Destroying => "DESTROYING",
        };
        let records = self.records.lock();
        records.list.iter().rev().map(|r| (r.package.clone(), r.class.clone(), name(r.state))).collect()
    }

    pub fn is_root(&self, env: &Env, token: Ref) -> bool {
        self.records.lock().list.first().is_some_and(|r| r.token.get(env) == token)
    }

    pub fn is_top(&self, env: &Env, token: Ref) -> bool {
        self.find(env, token).is_some_and(|id| self.top() == Some(id))
    }

    pub fn class_of(&self, env: &Env, token: Ref) -> Option<String> {
        self.find(env, token).and_then(|id| self.with(id, |r| r.class.clone()))
    }

    /// The class of the activity that waits for the result of another one.
    pub fn caller_of(&self, env: &Env, token: Ref) -> Option<String> {
        let id = self.find(env, token)?;
        let caller = self.with(id, |r| r.result_to.as_ref().map(|to| to.id)).flatten()?;
        self.with(caller, |r| r.class.clone())
    }

    pub fn orientation(&self, env: &Env, token: Ref) -> i32 {
        self.find(env, token).and_then(|id| self.with(id, |r| r.orientation)).unwrap_or(-1)
    }

    pub fn set_orientation(&self, env: &Env, token: Ref, orientation: i32) -> Result<(), Thrown> {
        if let Some(id) = self.find(env, token) {
            self.with(id, |r| r.orientation = orientation);
        }
        self.follow_orientation(env)
    }

    /// Says whether the activity shows what is below it. Gives the value before.
    pub fn set_translucent(&self, env: &Env, token: Ref, translucent: bool) -> Option<bool> {
        let id = self.find(env, token)?;
        self.with(id, |r| std::mem::replace(&mut r.translucent, translucent))
    }

    /// Starts an activity of the app. `info` is its `ActivityInfo`.
    pub fn start(&self, env: &Env, intent: Ref, info: Ref, options: StartOptions) -> Result<i32, Thrown> {
        if self.session.tests.is_some() {
            // They come back from the home screen with their next activity.
            self.unseen.store(false, Ordering::Relaxed);
        }
        let mut flags: i32 = env.field(intent, "mFlags")?;
        let mode: i32 = env.field(info, "launchMode")?;
        let class = java::text_field(env, info, "name")?.unwrap_or_default();
        let single_task = mode >= LAUNCH_SINGLE_TASK;
        if single_task {
            flags |= FLAG_NEW_TASK | FLAG_CLEAR_TOP | FLAG_SINGLE_TOP;
        }
        let asker = self.find(env, options.result_to);
        let mut result_to = asker.filter(|_| options.request_code >= 0).map(|id| ResultTo {
            id,
            who: options.result_who.clone(),
            code: options.request_code,
        });
        if flags & FLAG_FORWARD_RESULT != 0 {
            // The asker hands over its own duty to give a result.
            result_to = asker.and_then(|id| self.with(id, |r| r.result_to.take()).flatten());
        }
        if flags & FLAG_CLEAR_TASK != 0 && flags & FLAG_NEW_TASK != 0 {
            let all: Vec<u64> = self.records.lock().list.iter().map(|r| r.id).collect();
            all.into_iter().try_for_each(|id| self.finish_id(env, id, RESULT_CANCELED, None, false))?;
        }
        let again = |mode: i32| flags & FLAG_SINGLE_TOP != 0 || mode == LAUNCH_SINGLE_TOP;
        let top = self.top();
        if let Some(id) = top
            && self.with(id, |r| r.class == class && r.state != State::Waiting) == Some(true)
            && again(mode)
        {
            self.new_intent(env, id, intent)?;
            return Ok(START_DELIVERED_TO_TOP);
        }
        let known = {
            let records = self.records.lock();
            records.list.iter().rev().find(|r| r.class == class && !r.finishing).map(|r| r.id)
        };
        if let Some(id) = known
            && flags & FLAG_CLEAR_TOP != 0
        {
            let above: Vec<u64> = {
                let records = self.records.lock();
                records.list.iter().rev().take_while(|r| r.id != id).map(|r| r.id).collect()
            };
            if again(mode) {
                self.new_intent(env, id, intent)?;
                above.into_iter().try_for_each(|id| self.finish_id(env, id, RESULT_CANCELED, None, false))?;
                self.settle(env)?;
                return Ok(START_DELIVERED_TO_TOP);
            }
            above
                .into_iter()
                .chain([id])
                .try_for_each(|id| self.finish_id(env, id, RESULT_CANCELED, None, false))?;
        } else if let Some(id) = known
            && flags & FLAG_REORDER_TO_FRONT != 0
        {
            self.move_to_front(id);
            self.new_intent(env, id, intent)?;
            self.settle(env)?;
            return Ok(START_DELIVERED_TO_TOP);
        }
        self.add(env, intent, info, class, flags, result_to)?;
        self.settle(env)?;
        Ok(START_SUCCESS)
    }

    #[allow(clippy::too_many_arguments)] // One caller, which has just taken all of them apart.
    fn add(
        &self,
        env: &Env,
        intent: Ref,
        info: Ref,
        class: String,
        flags: i32,
        result_to: Option<ResultTo>,
    ) -> Result<(), Thrown> {
        let process = java::text_field(env, info, "processName")?.unwrap_or_default();
        let package = java::text_field(env, info, "packageName")?.unwrap_or_default();
        super::loading::prepare(env, &package)?;
        let token = binder::proxy(env)?;
        let copy = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        // Who answers the intent is decided here, and the app must not decide again.
        let types = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
        env.call::<Ref>(copy, "setComponent", types, (info::name_of(env, info)?,))?;
        let orientation = env.field(info, "screenOrientation")?;
        let info_flags: i32 = env.field(info, "flags")?;
        let parcel = if self.session.runs(&process) { None } else { Some(to_bytes(env, copy)?) };
        let record = Record {
            id: 0,
            process,
            parcel,
            token: Arc::new(env.global(token)),
            package,
            class,
            intent: Arc::new(env.global(copy)),
            info: Arc::new(env.global(info)),
            no_history: flags & FLAG_NO_HISTORY != 0 || info_flags & 0x80 != 0,
            state: State::Waiting,
            finishing: false,
            translucent: is_translucent(env, info)?,
            result_to,
            orientation,
            results: Vec::new(),
            new_intents: Vec::new(),
            saved: None,
            changes: 0,
        };
        let mut records = self.records.lock();
        records.next += 1;
        let id = records.next;
        records.list.push(Record { id, ..record });
        Ok(())
    }

    fn move_to_front(&self, id: u64) {
        let mut records = self.records.lock();
        if let Some(at) = records.list.iter().position(|r| r.id == id) {
            let record = records.list.remove(at);
            records.list.push(record);
        }
    }

    /// Runs `work`, which starts several activities. Only the last one runs then. Those below it start when a person goes back.
    pub fn together<R>(&self, env: &Env, work: impl FnOnce() -> Result<R, Thrown>) -> Result<R, Thrown> {
        self.held.store(true, Ordering::Relaxed);
        let result = work();
        self.held.store(false, Ordering::Relaxed);
        let result = result?;
        self.settle(env)?;
        Ok(result)
    }

    /// Brings the activities into the state that their order asks for: the top one resumed, all others paused.
    fn settle(&self, env: &Env) -> Result<(), Thrown> {
        if self.closing.lock().is_some() || self.held.load(Ordering::Relaxed) {
            return Ok(());
        }
        let (top, resumed) = {
            let records = self.records.lock();
            let top = records.list.iter().rev().find(|r| !r.finishing).map(|r| (r.id, r.state));
            let resumed =
                records.list.iter().find(|r| r.state == State::Resumed).map(|r| (r.id, r.finishing));
            let pausing = records.list.iter().any(|r| r.state == State::Pausing);
            if pausing {
                // The answer to the pause comes back here.
                return Ok(());
            }
            (top, resumed)
        };
        if self.unseen.load(Ordering::Relaxed) && top.is_some() {
            return match (resumed, top) {
                (Some((resumed, finishing)), _) => self.pause(env, resumed, finishing),
                // It may turn the screen on. If it does not, it stops as soon as the app is idle.
                (None, Some((top, State::Waiting))) if sleep::is_asleep(env.vm()) => {
                    if self.turns_screen_on(env, top)? {
                        sleep::wake(env, false)
                    } else {
                        self.launch(env, top)
                    }
                }
                _ => self.stop_all(env),
            };
        }
        match (top, resumed) {
            (Some((top, _)), Some((resumed, false))) if top == resumed => Ok(()),
            (_, Some((resumed, finishing))) => self.pause(env, resumed, finishing),
            (Some((top, state)), None) => {
                self.follow_orientation(env)?;
                if state == State::Waiting { self.launch(env, top) } else { self.resume(env, top) }
            }
            (None, None) => self.end(env),
        }
    }

    /// If the manifest says that an activity turns the screen on.
    fn turns_screen_on(&self, env: &Env, id: u64) -> Result<bool, Thrown> {
        // `ActivityInfo.FLAG_TURN_SCREEN_ON`.
        const TURNS_ON: i32 = 0x100_0000;
        let Some(info) = self.with(id, |r| r.info.clone()) else { return Ok(false) };
        Ok(env.field::<i32>(info.get(env), "flags")? & TURNS_ON != 0)
    }

    /// Sends items to an activity.
    fn send(&self, env: &Env, id: u64, callbacks: &[Ref], state: Option<Ref>) -> Result<(), Thrown> {
        let Some(token) = self.with(id, |r| r.token.clone()) else { return Ok(()) };
        self.send_to(env, token.get(env), callbacks, state)
    }

    /// Sends items to the activity with a token, or without one to the process.
    fn send_to(&self, env: &Env, token: Ref, callbacks: &[Ref], state: Option<Ref>) -> Result<(), Thrown> {
        let thread = self.thread(env);
        let transaction: Ref = env.call_static(
            "android/app/servertransaction/ClientTransaction",
            "obtain",
            "(Landroid/app/IApplicationThread;Landroid/os/IBinder;)Landroid/app/servertransaction/ClientTransaction;",
            (thread, token),
        )?;
        for item in callbacks {
            let text = "(Landroid/app/servertransaction/ClientTransactionItem;)V";
            env.call::<()>(transaction, "addCallback", text, (*item,))?;
        }
        if let Some(state) = state {
            let text = "(Landroid/app/servertransaction/ActivityLifecycleItem;)V";
            env.call::<()>(transaction, "setLifecycleStateRequest", text, (state,))?;
        }
        let text = "(Landroid/app/servertransaction/ClientTransaction;)V";
        env.call(thread, "scheduleTransaction", text, (transaction,))
    }

    /// The window of an activity is on the screen with its first picture. No window moves in, so it is at its place then. Apps
    /// begin work that a movement would disturb, and tests go on.
    pub fn entered(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        env.call(self.thread(env), "scheduleEnterAnimationComplete", "(Landroid/os/IBinder;)V", (token,))
    }

    fn resume_item(&self, env: &Env) -> Result<Ref, Thrown> {
        let item = Item::new(env, "ResumeActivityItem")?;
        Ok(item
            .set("mProcState", PROCESS_STATE_TOP)
            .set("mUpdateProcState", true)
            .set("mIsForward", true)
            .object)
    }

    /// The results that wait for an activity, as a list of `ResultInfo`.
    fn results(&self, env: &Env, id: u64) -> Result<Option<Ref>, Thrown> {
        let results = self.with(id, |r| std::mem::take(&mut r.results)).unwrap_or_default();
        if results.is_empty() {
            return Ok(None);
        }
        let list = java::list(env, results, |one| {
            let who = java::text(env, one.to.who.as_deref())?;
            let data = one.data.as_ref().map_or(Ref::NULL, |d| d.get(env));
            let text = "(Ljava/lang/String;IILandroid/content/Intent;)V";
            env.new_object("android/app/ResultInfo", text, (who, one.to.code, one.code, data))
        })?;
        Ok(Some(list))
    }

    fn launch(&self, env: &Env, id: u64) -> Result<(), Thrown> {
        let Some((token, intent, info, saved)) =
            self.with(id, |r| (r.token.clone(), r.intent.clone(), r.info.clone(), r.saved.take()))
        else {
            return Ok(());
        };
        let config = self.session.device.configuration(env)?;
        let overrides = self.session.device.overrides(env)?;
        let results = self.results(env, id)?;
        let intents = self.with(id, |r| std::mem::take(&mut r.new_intents)).unwrap_or_default();
        let intents = java::list(env, intents, |i| Ok(i.get(env)))?;
        let controller = self.controller.lock().clone();
        let referrer = env.new_string(self.session.app.package())?;
        let shareable = env.new_object("android/os/Binder", "()V", ())?;
        let assist = env.new_object("android/os/Binder", "()V", ())?;
        let item = Item::new(env, "LaunchActivityItem")?
            .set("mIntent", intent.get(env))
            .set("mIdent", id as i32)
            .set("mInfo", info.get(env))
            .set("mCurConfig", config)
            .set("mOverrideConfig", overrides)
            .set("mReferrer", referrer)
            .set("mProcState", PROCESS_STATE_TOP)
            .set("mState", saved.map_or(Ref::NULL, |s| s.get(env)))
            .set("mPendingResults", results.unwrap_or_default())
            .set("mPendingNewIntents", intents)
            .set("mIsForward", true)
            .set("mAssistToken", assist)
            .set("mShareableActivityToken", shareable)
            .set("mActivityClientController", controller.map_or(Ref::NULL, |c| c.get(env)))
            // Versions since Android 15 have the token here and not in the transaction.
            .set("mActivityToken", token.get(env));
        self.with(id, |r| r.state = State::Resumed);
        self.come_to_front(env, id);
        let resume = self.resume_item(env)?;
        self.send(env, id, &[item.object], Some(resume))?;
        self.expect_idle(env, id);
        Ok(())
    }

    /// A main thread that never rests does not say so. After some time the activities that it covers are stopped anyway.
    fn expect_idle(&self, env: &Env, id: u64) {
        let Some(token) = self.with(id, |r| r.token.clone()) else { return };
        alarm::after(env, IDLE_TIMEOUT, move |env| super::stack(env).idle(env, token.get(env)));
    }

    fn resume(&self, env: &Env, id: u64) -> Result<(), Thrown> {
        let mut items = self.missed_changes(env, id)?.items;
        let has_missed = !items.is_empty();
        if let Some(results) = self.results(env, id)? {
            items.push(Item::new(env, "ActivityResultItem")?.set("mResultInfoList", results).object);
        }
        self.with(id, |r| r.state = State::Resumed);
        self.come_to_front(env, id);
        let resume = self.resume_item(env)?;
        self.send(env, id, &items, Some(resume))?;
        self.uncover(env)?;
        let (Some(windows), Some(token)) = (window::windows_of(env.vm()), self.with(id, |r| r.token.clone()))
        else {
            return Ok(());
        };
        if has_missed {
            windows.activity_changed(env, token.get(env))?;
        }
        // Its picture is there already, so it does not draw a first one again.
        if windows.shows(env, token.get(env)) { self.drawn(env, token.get(env)) } else { Ok(()) }
    }

    /// The window of an activity has a picture, so nobody sees the finished ones below it any more. An app that moves all the
    /// time never says that it is idle, and the others must not wait for that.
    pub fn drawn(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        const TRANSITION: i64 = 500;
        let Some(id) = self.find(env, token) else { return Ok(()) };
        if self.with(id, |r| r.state == State::Resumed) != Some(true) {
            return Ok(());
        }
        self.remove_finished(env)?;
        let has_paused = self.records.lock().list.iter().any(|r| r.state == State::Paused);
        if !has_paused {
            return Ok(());
        }
        let token = env.global(token);
        alarm::after(env, TRANSITION, move |env| super::stack(env).idle(env, token.get(env)));
        Ok(())
    }

    fn remove_finished(&self, env: &Env) -> Result<(), Thrown> {
        let finished = |r: &&Record| r.finishing && !matches!(r.state, State::Destroying | State::Pausing);
        let gone: Vec<u64> = self.records.lock().list.iter().filter(finished).map(|r| r.id).collect();
        gone.into_iter().try_for_each(|id| self.destroy(env, id))
    }

    /// Gives an activity a result that no other activity made.
    pub fn add_result(
        &self,
        env: &Env,
        token: Ref,
        who: Option<String>,
        request: i32,
        code: i32,
        data: Ref,
    ) -> Result<(), Thrown> {
        let Some(id) = self.find(env, token) else { return Ok(()) };
        let data = data.non_null().map(|d| env.global(d));
        let to = ResultTo { id, who, code: request };
        let shown = self.with(id, |r| {
            r.results.push(Outcome { to, code, data });
            r.state == State::Resumed
        });
        // Others get it when they come to the front.
        if shown == Some(true)
            && let Some(results) = self.results(env, id)?
        {
            let item = Item::new(env, "ActivityResultItem")?.set("mResultInfoList", results).object;
            self.send(env, id, &[item], None)?;
        }
        Ok(())
    }

    fn come_to_front(&self, env: &Env, id: u64) {
        if let Some((name, token)) = self.with(id, |r| (r.class.clone(), r.token.clone())) {
            self.session.host.event(Event::Activity { name });
            if let Some(windows) = window::windows_of(env.vm()) {
                windows.set_front(env, token.get(env));
            }
        }
    }

    fn pause(&self, env: &Env, id: u64, finished: bool) -> Result<(), Thrown> {
        self.with(id, |r| r.state = State::Pausing);
        let item = Item::new(env, "PauseActivityItem")?.set("mFinished", finished).set("mUserLeaving", false);
        self.send(env, id, &[], Some(item.object))
    }

    fn new_intent(&self, env: &Env, id: u64, intent: Ref) -> Result<(), Thrown> {
        let referrer = env.new_string(self.session.app.package())?;
        let text = "(Landroid/content/Intent;Ljava/lang/String;)V";
        let intent =
            env.new_object("com/android/internal/content/ReferrerIntent", text, (intent, referrer))?;
        if self.with(id, |r| r.state) == Some(State::Waiting) {
            let intent = env.global(intent);
            self.with(id, |r| r.new_intents.push(intent));
            return Ok(());
        }
        let list = java::list(env, [intent], Ok)?;
        let resumed = self.with(id, |r| r.state == State::Resumed).unwrap_or(false);
        let item = Item::new(env, "NewIntentItem")?.set("mIntents", list).set("mResume", resumed);
        self.send(env, id, &[item.object], None)
    }

    /// The app has paused an activity.
    pub fn paused(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        let Some(id) = self.find(env, token) else { return Ok(()) };
        self.with(id, |r| r.state = State::Paused);
        self.settle(env)
    }

    /// The app has nothing to do after it showed an activity. Now the others can be stopped or removed.
    pub fn idle(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        let Some(id) = self.find(env, token) else { return Ok(()) };
        if self.with(id, |r| r.state == State::Resumed) != Some(true) {
            return Ok(());
        }
        if self.unseen.load(Ordering::Relaxed) {
            return self.settle(env);
        }
        let hidden: Vec<(u64, bool)> = {
            let records = self.records.lock();
            let covered = |at: usize| records.list[at + 1..].iter().any(|r| !r.translucent && !r.finishing);
            let from_top = records.list.iter().enumerate().rev();
            let paused = from_top.filter(|(_, r)| r.state == State::Paused);
            paused.filter(|(at, r)| !r.finishing && covered(*at)).map(|(_, r)| (r.id, r.no_history)).collect()
        };
        self.remove_finished(env)?;
        for (id, no_history) in hidden {
            if no_history {
                self.with(id, |r| r.finishing = true);
                self.destroy(env, id)?;
                continue;
            }
            self.with(id, |r| r.state = State::Stopped);
            let item = Item::new(env, "StopActivityItem")?;
            self.send(env, id, &[], Some(item.object))?;
        }
        Ok(())
    }

    /// Somebody sees the screen or nobody does, as when another app comes in front of this one.
    pub fn set_seen(&self, env: &Env, seen: bool) -> Result<(), Thrown> {
        if self.unseen.swap(!seen, Ordering::Relaxed) == seen { self.settle(env) } else { Ok(()) }
    }

    /// Another program opens something for the app. On a phone it comes in front, and the activity goes on when the person
    /// comes back. Here the app stays in sight: its activity pauses, and `paused` lets it go on at once.
    pub fn visit_other(&self, env: &Env) -> Result<(), Thrown> {
        // An app that opens an address each time it goes on would never come to an end.
        if self.visited.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        let resumed = |r: &&Record| r.state == State::Resumed && !r.finishing;
        let id = self.records.lock().list.iter().find(resumed).map(|r| r.id);
        id.map_or(Ok(()), |id| self.pause(env, id, false))
    }

    pub fn touched(&self) {
        self.visited.store(false, Ordering::Relaxed);
    }

    fn stop_all(&self, env: &Env) -> Result<(), Thrown> {
        let paused: Vec<u64> = {
            let mut records = self.records.lock();
            let paused = records.list.iter_mut().filter(|r| r.state == State::Paused && !r.finishing);
            paused.map(|r| (r.state = State::Stopped, r.id).1).collect()
        };
        for id in paused {
            let item = Item::new(env, "StopActivityItem")?;
            self.send(env, id, &[], Some(item.object))?;
        }
        Ok(())
    }

    /// The app has stopped an activity and gives its state.
    pub fn stopped(&self, env: &Env, token: Ref, saved: Ref) -> Result<(), Thrown> {
        let saved = saved.non_null().map(|s| env.global(s));
        if let Some(id) = self.find(env, token) {
            self.with(id, |r| r.saved = saved);
            let mut closing = self.closing.lock();
            if let Some((waiting, tell)) = &mut *closing {
                waiting.retain(|w| *w != id);
                if waiting.is_empty() {
                    // Whoever waited may have given up.
                    let _ = tell.try_send(());
                }
            }
        }
        let shows = |r: &Record| matches!(r.state, State::Resumed | State::Pausing | State::Paused);
        let hidden = !self.records.lock().list.iter().any(shows);
        if hidden && self.unseen.load(Ordering::Relaxed) {
            // Nobody sees the app now, so it gives up what it only needs for drawing.
            env.call::<()>(self.thread(env), "scheduleTrimMemory", "(I)V", (TRIM_UI_HIDDEN,))?;
        }
        Ok(())
    }

    /// Stops all activities because the session ends, and tells `done` when they have saved their state. The platform waits
    /// in `onStop` for settings that are still to be written.
    pub fn close(&self, env: &Env, done: SyncSender<()>) -> Result<(), Thrown> {
        let open: Vec<u64> = {
            let records = self.records.lock();
            let is_open = |r: &&Record| matches!(r.state, State::Resumed | State::Pausing | State::Paused);
            records.list.iter().filter(is_open).map(|r| r.id).collect()
        };
        if open.is_empty() {
            let _ = done.try_send(());
        }
        *self.closing.lock() = Some((open.clone(), done));
        for id in open {
            // The app goes through the states in between by itself.
            let item = Item::new(env, "StopActivityItem")?;
            self.send(env, id, &[], Some(item.object))?;
        }
        Ok(())
    }

    fn destroy(&self, env: &Env, id: u64) -> Result<(), Thrown> {
        self.with(id, |r| r.state = State::Destroying);
        let item = Item::new(env, "DestroyActivityItem")?.set("mFinished", true);
        self.send(env, id, &[], Some(item.object))
    }

    pub fn destroyed(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        let Some(id) = self.find(env, token) else { return Ok(()) };
        let empty = {
            let mut records = self.records.lock();
            records.list.retain(|r| r.id != id);
            records.list.is_empty()
        };
        // Tests open the next activity when they like.
        if empty && self.session.tests.is_none() {
            self.session.end(ExitReason::Finished { code: 0 });
        }
        Ok(())
    }

    /// Nothing is left to show. The last activities go away, and then the session ends. When the app has left notifications
    /// or services, a person still needs them, and the home screen comes.
    fn end(&self, env: &Env) -> Result<(), Thrown> {
        let was_home = self.records.lock().list.iter().any(|r| r.class == crate::system::HOME);
        if !was_home && super::has_remains(env, &self.session) {
            return self.open_home(env);
        }
        window::windows(env).leave();
        // The windows hear first that they have lost the focus.
        match looper::main(env.vm()) {
            Some(main) => {
                main.post(|env| super::stack(env).destroy_all(env));
                Ok(())
            }
            None => self.destroy_all(env),
        }
    }

    fn destroy_all(&self, env: &Env) -> Result<(), Thrown> {
        let left: Vec<u64> = {
            let records = self.records.lock();
            records.list.iter().filter(|r| r.state != State::Destroying).map(|r| r.id).collect()
        };
        left.into_iter().try_for_each(|id| self.destroy(env, id))
    }

    /// An activity ends itself. The answer is yes too when it ends already: it must not go on as if it were shown.
    pub fn finish(&self, env: &Env, token: Ref, code: i32, data: Ref) -> Result<bool, Thrown> {
        let Some(id) = self.find(env, token) else { return Ok(true) };
        if self.with(id, |r| r.finishing) != Some(false) {
            return Ok(true);
        }
        self.finish_id(env, id, code, data.non_null(), true)?;
        Ok(true)
    }

    /// The person goes back from an activity that does not care. It ends itself through `callback`, so its result comes with it.
    /// The first screen of a home app stays: behind it is nothing.
    pub fn back(&self, env: &Env, token: Ref, callback: Ref) -> Result<(), Thrown> {
        let first = {
            let records = self.records.lock();
            let alone = records.list.iter().filter(|r| !r.finishing).count() == 1;
            let first = records.list.iter().find(|r| !r.finishing).filter(|r| r.token.get(env) == token);
            first.filter(|_| alone).map(|r| r.class.clone())
        };
        let shows_home = |class: &str| {
            let own = self.session.app.manifest.activities.iter().find(|a| a.name == class);
            own.is_some_and(is_home)
        };
        match first {
            // A phone keeps the last activity in memory, and it does not hear that it ends.
            Some(class) if !shows_home(&class) => {
                self.finish(env, token, RESULT_CANCELED, Ref::NULL).map(drop)
            }
            Some(_) => Ok(()),
            None => env.call(callback, "requestFinish", "()V", ()),
        }
    }

    fn finish_id(
        &self,
        env: &Env,
        id: u64,
        code: i32,
        data: Option<Ref>,
        settle: bool,
    ) -> Result<(), Thrown> {
        let data = data.map(|d| env.global(d));
        let result_to = self.with(id, |r| {
            r.finishing = true;
            r.result_to.take()
        });
        if let Some(Some(to)) = result_to {
            self.with(to.id, |r| r.results.push(Outcome { to, code, data }));
        }
        let hidden = self.with(id, |r| matches!(r.state, State::Stopped | State::Waiting | State::Paused));
        if hidden == Some(true) && self.with(id, |r| r.state) == Some(State::Waiting) {
            // The app never saw it.
            self.records.lock().list.retain(|r| r.id != id);
        } else if hidden == Some(true) && settle {
            self.destroy(env, id)?;
        }
        if settle { self.settle(env) } else { Ok(()) }
    }

    /// Ends an activity and those below it that have the same affinity, which here is all of them.
    pub fn finish_affinity(&self, env: &Env, token: Ref) -> Result<bool, Thrown> {
        let Some(id) = self.find(env, token) else { return Ok(false) };
        let ids: Vec<u64> = {
            let records = self.records.lock();
            let below = records.list.iter().take_while(|r| r.id != id).map(|r| r.id);
            below.chain([id]).collect()
        };
        for id in ids {
            self.finish_id(env, id, RESULT_CANCELED, None, false)?;
        }
        self.settle(env)?;
        Ok(true)
    }

    /// Shows the home screen: that of the app, if it is one, else the one of the system. That one has a process of its own,
    /// which cannot take the place of tests, so their activities only go away.
    pub fn open_home(&self, env: &Env) -> Result<(), Thrown> {
        let action = env.new_string("android.intent.action.MAIN")?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let types = "(Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "addCategory", types, (env.new_string(HOME)?,))?;
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (FLAG_NEW_TASK,))?;
        let app = &self.session.app;
        let own = app.manifest.activities.iter().filter(|a| app.is_enabled(a));
        let own = own.into_iter().find(|a| is_home(a));
        let info = match own {
            Some(own) => {
                let names = (env.new_string(app.package())?, env.new_string(&own.name)?);
                let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
                env.call::<Ref>(intent, "setClassName", types, names)?;
                info::component(env, &self.session.app, own, 0)?
            }
            None if self.session.tests.is_some() => {
                window::windows(env).leave();
                return self.set_seen(env, false);
            }
            None => crate::system::home(env)?,
        };
        self.start(env, intent, info, StartOptions { request_code: -1, ..StartOptions::default() })?;
        Ok(())
    }

    /// Shows the activities of the app again when the home screen of the system is over them.
    pub fn leave_home(&self, env: &Env) -> Result<(), Thrown> {
        let home = {
            let records = self.records.lock();
            let mut open = records.list.iter().rev().filter(|r| !r.finishing);
            let top = open.next().filter(|r| r.class == crate::system::HOME).map(|r| r.id);
            top.filter(|_| open.next().is_some())
        };
        let Some(home) = home else { return Ok(()) };
        self.finish_id(env, home, RESULT_CANCELED, None, false)?;
        self.settle(env)
    }

    /// Opens the first activity of the session.
    pub fn open_main(&self, env: &Env) -> Result<(), Thrown> {
        use bareapk_apk::manifest::ComponentKind::Activity;
        let app = &self.session.app;
        if self.session.is_update {
            let broadcasts = super::broadcasts::broadcasts(env);
            broadcasts.send_system(env, "android.intent.action.MY_PACKAGE_REPLACED", |_| Ok(()))?;
        }
        if let Some(waiting) = self.session.waiting.lock().take() {
            let intent = java::from_parcel(env, "android/content/Intent", &waiting.intent)?;
            let class =
                java::text_field(env, env.field(intent, "mComponent")?, "mClass")?.unwrap_or_default();
            if let Some(component) = app.component(Activity, &class) {
                let info = info::component(env, &self.session.app, component, 0)?;
                let options = StartOptions { request_code: -1, ..StartOptions::default() };
                return self.start(env, intent, info, options).map(|_| ());
            }
        }
        // The icon of the app opens its main activity later.
        let is_first = self.records.lock().next == 0;
        if let Some(id) = self.session.options.shortcut.as_ref().filter(|_| is_first) {
            if shortcut::open(env, id)? {
                return Ok(());
            }
            self.session.log_error("ShortcutService", &format!("the app has no shortcut {id:?}"));
        }
        let named = self.session.options.activity.as_ref().map(|name| app.full_name(name));
        let component = match &named {
            Some(name) => app.component(Activity, name),
            None => app.manifest.main_activity(),
        };
        let component = match (component, named) {
            (Some(component), _) => component,
            (None, Some(name)) => {
                let text = format!("the app has no activity {name}");
                return Err(env.throw("android/content/ActivityNotFoundException", &text));
            }
            // Widgets, tiles and other parts are on the screen of the system.
            (None, None) => return self.open_home(env),
        };
        let action = env.new_string("android.intent.action.MAIN")?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let category = env.new_string("android.intent.category.LAUNCHER")?;
        let text = "(Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "addCategory", text, (category,))?;
        let (package, class) = (env.new_string(app.package())?, env.new_string(&component.name)?);
        let text = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setClassName", text, (package, class))?;
        // `FLAG_ACTIVITY_NEW_TASK` and `FLAG_ACTIVITY_RESET_TASK_IF_NEEDED`, as the home screen has them.
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (FLAG_NEW_TASK | 0x0020_0000,))?;
        let info = info::component(env, &self.session.app, component, 0)?;
        self.start(env, intent, info, StartOptions { request_code: -1, ..StartOptions::default() })?;
        Ok(())
    }
}
