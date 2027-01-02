//! Activities of the other processes. There is one stack, in the first process. It sends the steps of an activity to the process
//! that has it, and that one asks for everything here, as both do with the system on a phone.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::ExitReason;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::{Mutex, ReentrantMutexGuard};

use super::{Item, Outcome, RESULT_CANCELED, Record, START_SUCCESS, Stack, StartOptions, State, schedule};
use crate::java;
use crate::launch::Open;
use crate::natives::os::{binder, remote};
use crate::processes::{self, Errand};
use crate::services::activity::loading::is_stopped;
use crate::services::activity::tasks;
use crate::services::given::Given;
use crate::services::window;
use crate::session::session;

const THREAD: &str = "Landroid/app/IApplicationThread;";

/// `IApplicationThread` of each other process, by its number.
#[derive(Default)]
pub(super) struct Threads(Mutex<HashMap<u64, Given>>);

/// Who gets the steps of an activity.
pub(super) enum Receiver {
    Thread(Ref),
    /// Its process has not come yet.
    Later,
}

/// What a second process says of itself when it can have activities: its number, and its main thread.
pub(crate) fn arrival(env: &Env) -> Result<Errand, Thrown> {
    let thread = super::super::stack(env).thread(env);
    let packed = remote::pack(env, |parcel| {
        let binder: Ref = env.call(thread, "asBinder", "()Landroid/os/IBinder;", ())?;
        env.call(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (binder,))
    })?;
    Ok(Errand::Arrive { number: session(env).number(), thread: packed })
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

    /// If an activity of the process with a number is in front, or waits until that process is there.
    pub fn opens_in(&self, number: u64) -> bool {
        let is_its = |r: &Record| {
            r.number == Some(number) && !r.finishing && matches!(r.state, State::Waiting | State::Resumed)
        };
        self.records.lock().list.iter().any(is_its)
    }

    pub fn has_others(&self) -> bool {
        self.records.lock().list.iter().any(|r| r.is_elsewhere && !r.finishing)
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

    /// An activity needs the first process, which has ended. When nothing else of the app runs, a new runtime takes the place of this
    /// one, with all activities that wait. True if it does.
    pub(super) fn makes_way(&self, env: &Env, id: u64) -> Result<bool, Thrown> {
        let processes = &self.session.processes;
        let needs_it = |r: &mut Record| {
            r.is_elsewhere && r.process == self.session.process && r.package != crate::system::PACKAGE
        };
        if !processes.only_serves() || self.with(id, needs_it) != Some(true) {
            return Ok(false);
        }
        if self.session.has_ended() {
            // The next runtime is on its way already, with what the activities had. They have nothing more to give.
            return Ok(true);
        }
        let runs = |r: &Record| !r.finishing && r.number.is_some();
        if self.records.lock().list.iter().any(runs) || processes.have_work() {
            return Ok(false);
        }
        *self.kept.lock() = self.carry_over(env, "")?;
        self.session.end_for_good(ExitReason::Finished { code: 0 });
        Ok(true)
    }

    pub fn has_kept(&self) -> bool {
        !self.kept.lock().is_empty()
    }

    pub fn take_kept(&self) -> Vec<Open> {
        std::mem::take(&mut *self.kept.lock())
    }

    /// Waits until no other thread changes the order of the activities. The list has no process then that has ended already: who sees
    /// the end of a process and then asks for something must not meet its activities.
    pub(super) fn turn(&self, env: &Env) -> ReentrantMutexGuard<'_, ()> {
        let turn = self.wait_for_others(env);
        if !self.session.has_ended() {
            let mut numbers: Vec<u64> = self.records.lock().list.iter().filter_map(|r| r.number).collect();
            numbers.sort_unstable();
            numbers.dedup();
            for number in numbers {
                if let Some(has_crashed) = self.session.processes.end_of(number) {
                    env.ignore(self.lost(env, number, has_crashed));
                }
            }
        }
        turn
    }

    fn wait_for_others(&self, env: &Env) -> ReentrantMutexGuard<'_, ()> {
        self.order.try_lock().unwrap_or_else(|| env.blocking(|| self.order.lock()))
    }

    /// A process for activities has come, and gets what has waited for it.
    pub fn arrived(&self, env: &Env, number: u64, parcel: Ref) -> Result<(), Thrown> {
        let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
        if binder.is_null() {
            // It has ended already.
            return Ok(());
        }
        let text = format!("(Landroid/os/IBinder;){THREAD}");
        let thread: Ref =
            env.call_static("android/app/IApplicationThread$Stub", "asInterface", &text, (binder,))?;
        let _turn = self.turn(env);
        let thread = Given::new(env, thread);
        self.threads.0.lock().insert(number, thread);
        self.settle(env)
    }

    /// `IApplicationThread` of another process that runs with a package.
    pub fn thread_of(&self, process: &str, package: &str) -> Option<Given> {
        let number = self.session.processes.number_of(process, package)?;
        self.threads.0.lock().get(&number).cloned()
    }

    /// Calls `tell` with the `IApplicationThread` of each other process.
    pub(super) fn tell_other_threads(
        &self,
        env: &Env,
        tell: impl Fn(Ref) -> Result<(), Thrown>,
    ) -> Result<(), Thrown> {
        let all: Vec<Given> = self.threads.0.lock().values().cloned().collect();
        all.iter().try_for_each(|thread| thread.tell(env, &tell))
    }

    /// Tells the other processes that the device has changed, before their activities hear it.
    pub(super) fn tell_others(&self, env: &Env, configuration: Ref) -> Result<(), Thrown> {
        self.tell_other_threads(env, |thread| {
            // The platform uses an item again after its transaction, so each process gets its own.
            let item = Item::new(env, "ConfigurationChangeItem")?.set("mConfiguration", configuration);
            schedule(env, thread, Ref::NULL, &[item.object], None)
        })
    }

    /// Waits until the other processes have taken what this one has told them. Binder keeps the order of calls only for one object, so the
    /// news of another service could come first. A process that is slow gets it later in any case.
    pub(super) fn wait_until_told(&self, env: &Env) {
        const LONGEST: Duration = Duration::from_millis(100);
        let (own, end) = (self.session.os.getpid(), Instant::now() + LONGEST);
        let all = self.session.processes.runtimes();
        let others: Vec<_> =
            all.iter().filter_map(|vm| vm.os().binder()).filter(|b| b.pid() != own).collect();
        env.blocking(|| {
            while others.iter().any(|binder| binder.is_called_by(own)) && Instant::now() < end {
                std::thread::sleep(Duration::from_micros(200));
            }
        });
    }

    /// Who gets the steps of the activity with a token, or without one those of this process.
    pub(super) fn receiver(&self, env: &Env, token: Ref) -> Receiver {
        let number = {
            let records = self.records.lock();
            let record = records.list.iter().find(|r| !token.is_null() && r.token.get(env) == token);
            record.filter(|r| r.is_elsewhere).map(|r| r.number)
        };
        let Some(number) = number else { return Receiver::Thread(self.thread(env)) };
        let thread = number.and_then(|number| self.threads.0.lock().get(&number).cloned());
        thread.map_or(Receiver::Later, |thread| Receiver::Thread(thread.get(env)))
    }

    /// Gives an activity to its process, and starts that one when it does not run yet. True if the activity has to wait for it.
    pub(super) fn waits_for_process(&self, id: u64) -> bool {
        let place = self.with(id, |r| (r.other_process().map(str::to_owned), r.package.clone()));
        let Some((Some(process), package)) = place else {
            self.with(id, |r| r.number = Some(processes::FIRST));
            return false;
        };
        let asked = self.session.processes.ask(&process, Errand::Open { package });
        let asked = asked.inspect_err(|why| {
            self.session
                .log_error("ActivityManager", &format!("nothing goes to the process {process}: {why}"));
        });
        let Ok(Some(number)) = asked else { return true };
        self.with(id, |r| r.number = Some(number));
        !self.threads.0.lock().contains_key(&number)
    }

    /// A process has ended, or could not begin. An activity that has saved its state is made again when a person comes back to
    /// it, one that has not been there yet goes to the next process, and the others are gone. So is the one in front after a crash,
    /// also when it was about to resume.
    pub fn lost(&self, env: &Env, number: u64, has_crashed: bool) -> Result<(), Thrown> {
        if self.session.other().is_some() {
            // The list is in the first process.
            return Ok(());
        }
        let _turn = self.wait_for_others(env);
        self.threads.0.lock().remove(&number);
        let is_first = number == processes::FIRST;
        let mut tokens = if is_first { self.tokens_for_others(env)? } else { HashMap::new() };
        let (gone, kept, left) = {
            let mut records = self.records.lock();
            if is_first {
                // The next process with its name is one like the others.
                for r in records.list.iter_mut().filter(|r| !r.is_elsewhere) {
                    let is_of_system = r.package == crate::system::PACKAGE;
                    r.is_elsewhere = true;
                    r.process = if is_of_system {
                        self.session.home_process().to_owned()
                    } else {
                        self.session.process.clone()
                    };
                }
            }
            let was_there = |r: &Record| r.number == Some(number);
            // One that should resume while its process died has its state still. A process that ends before an activity gets there
            // would do that each time.
            let keeps = |r: &Record| match r.state {
                State::Waiting => false,
                State::Resumed if has_crashed => false,
                _ if is_stopped(&self.session, &r.package) => false,
                _ => !r.finishing && r.saved.is_some(),
            };
            let gone: Vec<Record> = records.list.extract_if(.., |r| was_there(r) && !keeps(r)).collect();
            for r in &mut records.list {
                if let Some(token) = tokens.remove(&r.id) {
                    r.token = token;
                }
            }
            let mut kept = 0;
            for r in records.list.iter_mut().filter(|r| was_there(r)) {
                (r.state, r.number) = (State::Waiting, None);
                // The next process begins with the device as it is then.
                (r.changes, r.large_changes) = (0, 0);
                kept += 1;
            }
            (gone, kept, records.list.len())
        };
        if !is_first && gone.is_empty() && kept == 0 {
            return Ok(());
        }
        self.forget(env, gone);
        self.go_on(env, left == 0)
    }

    /// New tokens for the activities of this process, by their numbers. Another process cannot name those of before, because nobody else
    /// was there when they were made.
    fn tokens_for_others(&self, env: &Env) -> Result<HashMap<u64, Arc<Global>>, Thrown> {
        let own: Vec<u64> =
            self.records.lock().list.iter().filter(|r| !r.is_elsewhere).map(|r| r.id).collect();
        let token = |id| Ok((id, Arc::new(env.global(env.new_object("android/os/Binder", "()V", ())?))));
        own.into_iter().map(token).collect()
    }

    /// Takes all activities of a package away. Nobody asks them.
    pub fn drop_package(&self, env: &Env, package: &str) -> Result<(), Thrown> {
        let _turn = self.turn(env);
        let (gone, is_empty) = {
            let mut records = self.records.lock();
            let gone: Vec<Record> = records.list.extract_if(.., |r| r.package == package).collect();
            (gone, records.list.is_empty())
        };
        if gone.is_empty() {
            return Ok(());
        }
        self.forget(env, gone);
        self.go_on(env, is_empty)
    }

    /// Activities went away. Without any other the app ends, and whoever controls the device sees the home screen.
    fn go_on(&self, env: &Env, is_empty: bool) -> Result<(), Thrown> {
        if !is_empty {
            self.settle(env)
        } else if self.session.is_controlled() {
            self.open_home(env)
        } else {
            self.session.end_for_good(ExitReason::Finished { code: 0 });
            Ok(())
        }
    }
}
