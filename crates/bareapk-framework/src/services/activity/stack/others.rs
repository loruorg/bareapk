//! Activities of the other processes. There is one stack, in the first process. It sends the steps of an activity to the process
//! that has it, and that one asks for everything here, as both do with the system on a phone.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_control::ExitReason;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::{Mutex, ReentrantMutexGuard};

use super::{Item, Outcome, RESULT_CANCELED, Record, START_SUCCESS, Stack, StartOptions, State, schedule};
use crate::java;
use crate::natives::os::{binder, remote};
use crate::processes::{self, Errand};
use crate::services::activity::tasks;
use crate::services::given::Given;
use crate::services::window;
use crate::session::session;

const THREAD: &str = "Landroid/app/IApplicationThread;";

/// `IApplicationThread` of each other process, by its name.
#[derive(Default)]
pub(super) struct Threads(Mutex<HashMap<String, Arc<Global>>>);

/// Who gets the steps of an activity.
pub(super) enum Receiver {
    Thread(Ref),
    /// Its process has not come yet.
    Later,
}

/// What a second process says of itself when it can have activities: its name, and its main thread.
pub(crate) fn arrival(env: &Env) -> Result<Errand, Thrown> {
    let thread = super::super::stack(env).thread(env);
    let packed = remote::pack(env, |parcel| {
        let binder: Ref = env.call(thread, "asBinder", "()Landroid/os/IBinder;", ())?;
        env.call(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (binder,))
    })?;
    Ok(Errand::Arrive { process: session(env).process.clone(), thread: packed })
}

/// Lets the first process open an activity, for one that has no stack. What comes of it is not known here.
pub(crate) fn ask_to_open(
    env: &Env,
    intent: Ref,
    mime: Option<&str>,
    options: &StartOptions,
) -> Result<i32, Thrown> {
    let packed = remote::pack(env, |parcel| {
        let text = |text: Option<&str>| {
            env.call::<()>(parcel, "writeString", "(Ljava/lang/String;)V", (java::text(env, text)?,))
        };
        java::write_to(env, parcel, intent)?;
        text(mime)?;
        env.call::<()>(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (options.result_to,))?;
        text(options.result_who.as_deref())?;
        env.call(parcel, "writeInt", "(I)V", (options.request_code,))
    })?;
    let asked = session(env).processes.ask_first(Errand::Show(packed));
    asked.map(|()| START_SUCCESS).map_err(|why| env.throw_state(&why))
}

/// Opens what [`ask_to_open`] of another process has packed.
pub(crate) fn asked_to_open(env: &Env, parcel: Ref) -> Result<(), Thrown> {
    let text = || java::string(env, env.call(parcel, "readString", "()Ljava/lang/String;", ())?);
    let intent = java::read_from(env, parcel, "android/content/Intent")?;
    let mime = text()?;
    let result_to = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
    let result_who = text()?;
    let request_code = env.call(parcel, "readInt", "()I", ())?;
    tasks::open(env, intent, mime, StartOptions { result_to, result_who, request_code }).map(drop)
}

/// The name of an activity for the system and for its process.
pub(super) fn new_token(env: &Env, stack: &Stack) -> Result<Ref, Thrown> {
    // Another process can only get a binder that somebody has.
    if processes::can_have_others(&stack.session) {
        env.new_object("android/os/Binder", "()V", ())
    } else {
        binder::proxy(env)
    }
}

impl Record {
    /// The process that the activity runs in, when that is not the one of the stack.
    fn other_process(&self) -> Option<&str> {
        self.is_elsewhere.then_some(&*self.process)
    }
}

impl Stack {
    /// If a person works with an activity of a process now.
    pub fn is_in_front(&self, process: &str) -> bool {
        let records = self.records.lock();
        records.list.iter().any(|r| r.state == State::Resumed && r.other_process() == Some(process))
    }

    pub fn has_others(&self) -> bool {
        self.records.lock().list.iter().any(|r| r.is_elsewhere && !r.finishing)
    }

    /// This process has ended for the app, so its own activities are gone. Those of the others go on.
    pub fn leave_to_others(&self, env: &Env) -> Result<(), Thrown> {
        let vm = Arc::downgrade(env.vm());
        // Without a thread for this, those of the app go on until they end by themselves.
        let work = move || drop(vm.upgrade().map(|vm| vm.end_app_threads()));
        let _ = std::thread::Builder::new().name("end".into()).spawn(work);
        let _turn = self.turn(env);
        // One with a parcel has come after the end, and waits for the next process.
        let has_run = |r: &mut Record| !r.is_elsewhere && r.parcel.is_none();
        let gone = self.records.lock().list.extract_if(.., has_run).collect();
        self.forget(env, gone);
        self.settle(env)
    }

    /// Activities without a process are gone. Whoever waits for a result hears that there is none.
    fn forget(&self, env: &Env, gone: Vec<Record>) {
        for record in gone {
            if let Some(to) = record.result_to {
                self.with(to.id, |r| r.results.push(Outcome { to, code: RESULT_CANCELED, data: None }));
            }
            self.note_closed(record.id);
            if let Some(windows) = window::windows_of(env.vm()) {
                windows.forget_activity(env, record.token.get(env));
            }
        }
    }

    /// Ends the runtime that only serves others when an activity needs the process that it had. The next one begins with that activity.
    pub(super) fn makes_way(&self, id: u64) -> bool {
        let is_own = self.with(id, |r| !r.is_elsewhere) == Some(true);
        let makes_way = is_own && self.session.processes.only_serves();
        if makes_way {
            self.session.end_for_good(ExitReason::Finished { code: 0 });
        }
        makes_way
    }

    /// Waits until no other thread changes the order of the activities.
    pub(super) fn turn(&self, env: &Env) -> ReentrantMutexGuard<'_, ()> {
        self.order.try_lock().unwrap_or_else(|| env.blocking(|| self.order.lock()))
    }

    /// A process for activities has come, and gets what has waited for it.
    pub fn arrived(&self, env: &Env, process: &str, parcel: Ref) -> Result<(), Thrown> {
        let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
        if binder.is_null() {
            // It has ended already.
            return Ok(());
        }
        let _turn = self.turn(env);
        if self.threads.0.lock().contains_key(process) {
            // The news of the end of the one before is still on its way.
            self.lost(env, process)?;
        }
        let text = format!("(Landroid/os/IBinder;){THREAD}");
        let thread: Ref =
            env.call_static("android/app/IApplicationThread$Stub", "asInterface", &text, (binder,))?;
        self.threads.0.lock().insert(process.to_owned(), Arc::new(env.global(thread)));
        self.settle(env)
    }

    /// Tells the other processes that the device has changed, before their activities hear it.
    pub(super) fn tell_others(&self, env: &Env, configuration: Ref) -> Result<(), Thrown> {
        let all: Vec<Arc<Global>> = self.threads.0.lock().values().cloned().collect();
        all.iter().try_for_each(|thread| {
            // The platform uses an item again after its transaction, so each process gets its own.
            let item = Item::new(env, "ConfigurationChangeItem")?.set("mConfiguration", configuration);
            Given::new(env, thread.get(env))
                .tell(env, |thread| schedule(env, thread, Ref::NULL, &[item.object], None))
        })
    }

    /// Who gets the steps of the activity with a token, or without one those of this process.
    pub(super) fn receiver(&self, env: &Env, token: Ref) -> Receiver {
        let process = {
            let records = self.records.lock();
            let record = records.list.iter().find(|r| !token.is_null() && r.token.get(env) == token);
            record.and_then(Record::other_process).map(str::to_owned)
        };
        let Some(process) = process else { return Receiver::Thread(self.thread(env)) };
        let thread = self.threads.0.lock().get(&process).cloned();
        thread.map_or(Receiver::Later, |thread| Receiver::Thread(thread.get(env)))
    }

    /// Starts the process of an activity when that does not run yet. True if the activity has to wait for it.
    pub(super) fn waits_for_process(&self, id: u64) -> bool {
        let Some(process) = self.with(id, |r| r.other_process().map(str::to_owned)).flatten() else {
            return false;
        };
        if self.threads.0.lock().contains_key(&process) {
            return false;
        }
        if let Err(why) = self.session.processes.ask(&process, Errand::Open) {
            self.session
                .log_error("ActivityManager", &format!("nothing goes to the process {process}: {why}"));
        }
        true
    }

    /// A process has ended, or could not begin. An activity that has saved its state is made again when a person comes back to
    /// it, and the others are gone.
    pub fn lost(&self, env: &Env, process: &str) -> Result<(), Thrown> {
        let _turn = self.turn(env);
        self.threads.0.lock().remove(process);
        let (gone, left) = {
            let mut records = self.records.lock();
            let is_resting = |r: &Record| matches!(r.state, State::Stopped | State::Waiting);
            let keeps = |r: &Record| r.saved.is_some() && !r.finishing && is_resting(r);
            let ends = |r: &mut Record| r.other_process() == Some(process) && !keeps(r);
            let gone: Vec<Record> = records.list.extract_if(.., ends).collect();
            let kept = records.list.iter_mut().filter(|r| r.other_process() == Some(process));
            kept.for_each(|r| r.state = State::Waiting);
            (gone, records.list.len())
        };
        if gone.is_empty() {
            return Ok(());
        }
        self.forget(env, gone);
        if left == 0 {
            self.session.end(ExitReason::Finished { code: 0 });
            return Ok(());
        }
        self.settle(env)
    }
}
