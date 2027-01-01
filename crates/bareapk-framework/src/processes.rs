//! The processes of an app beside its first one. Each is a runtime of its own in this process of the host, on a kernel that comes
//! from that of the first one. So files, pipes and the network are the same for all, and static fields, threads and the number of
//! the process are not.
//!
//! The first process has the window and the list of activities. When it ends while a person still works with an activity of another
//! one, its runtime stays as the system of the device, without the app. A part of the app that needs the first process after that gets a
//! new one, which is then a process beside like the others.
//!
//! Each package beside the app has processes of its own, as on a phone. So has a tool that controls the device: a stop or a crash of
//! the app leaves it alone.

mod ends;
mod kind;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_apk::manifest::{Component, attr};
use bareapk_control::{ExitReason, LogLevel};
use bareapk_os::binder::Packed;
use bareapk_os::{Actor, Child, ChildEnd, SignalSink};
use bareapk_shell::JavaProgram;
use bareapk_vm::{Env, Frozen, Ref, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use crate::app::InstalledApp;
use crate::compiler::Keeper;
use crate::engine::Settings;
use crate::instrument::Tests;
use crate::natives::os::{looper, remote};
use crate::services::activity::{broadcasts, providers};
use crate::services::app_ops::app_ops;
use crate::services::provider::settings;
use crate::services::{self, activity, policy, window};
use crate::session::{self, Session};
use crate::{java, launch, system};
use kind::{Kind, owner_of};

/// How long the end of a process waits for its start, and for the last frame of its thread for OpenGL.
const PATIENCE: Duration = Duration::from_secs(10);
const FAREWELL: Duration = Duration::from_secs(2);
const NO_MAIN: &str = "its main thread has not started";
const SIGQUIT: i32 = 3;
const SIGUSR1: i32 = 10;
const SIGKILL: i32 = 9;

/// The number of the first process. Each one that starts later has the next number, so that two with the same name are not the same.
pub(crate) const FIRST: u64 = 0;

/// What one process asks of another. No object can go over, so each of these has a parcel that [`remote::pack`] has made.
pub(crate) enum Errand {
    /// An intent.
    Start(Packed),
    Stop(Packed),
    /// An intent, the binder of the connection, the flags, and the name of the instance.
    Bind(Packed),
    /// The binder of the connection.
    Unbind(Packed),
    /// The next start of a service whose process has died.
    Again(Packed),
    /// A broadcast for the first process, which sends it.
    Broadcast(Packed),
    /// A broadcast for a receiver of the manifest that lives in the process.
    Receive(Packed),
    /// Something that all share has changed.
    Hear(News),
    /// An activity of a package waits for the process.
    Open {
        package: String,
    },
    /// What the first process needs to open an activity.
    Show(Packed),
    /// A second process has begun, and the stack of activities gets the binder of its main thread.
    Arrive {
        number: u64,
        thread: Packed,
    },
}

/// A change of something that all processes share. Those of the app that watch it can be in each of them.
#[derive(Clone)]
pub(crate) enum News {
    /// The app has a permission more or less.
    Permission {
        package: String,
        name: String,
    },
    /// An operation of `AppOpsManager` has another mode.
    Operation {
        package: String,
        op: i32,
    },
    Setting {
        table: String,
        name: String,
    },
    /// A process has died with these services.
    Ended {
        process: String,
        number: u64,
        has_crashed: bool,
        left: Arc<activity::Left>,
    },
    /// A process could not start.
    Lost {
        process: String,
        number: u64,
    },
}

impl News {
    fn run(&self, env: &Env) -> Result<(), Thrown> {
        match self {
            Self::Permission { package, name } => policy::permission_changed_elsewhere(env, package, name),
            Self::Operation { package, op } => app_ops(env).changed_elsewhere(env, *op, package),
            Self::Setting { table, name } => {
                settings::changed_elsewhere(env, table, name);
                Ok(())
            }
            Self::Ended { process, number, has_crashed, left } => {
                activity::stack(env).lost(env, *number, *has_crashed)?;
                broadcasts::ended(env, process, *number)?;
                providers::ended(env, process)?;
                if let Some(windows) = window::windows_of(env.vm()) {
                    // Without a tool a window can lose the focus that it had only for that.
                    windows.update_focus();
                }
                activity::ended(env, process, *number, left)
            }
            Self::Lost { process, number } => {
                activity::stack(env).lost(env, *number, false)?;
                broadcasts::ended(env, process, *number)?;
                providers::ended(env, process)?;
                activity::lost(env, process)
            }
        }
    }
}

impl Errand {
    /// What ends something has nothing to do in a process that does not run.
    fn starts_a_process(&self) -> bool {
        matches!(self, Self::Open { .. } | Self::Start(_) | Self::Bind(_) | Self::Again(_) | Self::Receive(_))
    }

    fn run(self, env: &Env) -> Result<(), Thrown> {
        env.shielded(|| self.run_for_system(env))
    }

    fn run_for_system(self, env: &Env) -> Result<(), Thrown> {
        let intent = |parcel| java::read_from(env, parcel, "android/content/Intent");
        match self {
            Self::Start(it) => {
                remote::unpack(env, it, |parcel| activity::start_service(env, intent(parcel)?))
            }
            Self::Stop(it) => remote::unpack(env, it, |parcel| activity::stop_service(env, intent(parcel)?)),
            Self::Bind(it) => {
                remote::unpack(env, it, |parcel| activity::take_bind(env, intent(parcel)?, parcel))
            }
            Self::Unbind(it) => remote::unpack(env, it, |parcel| activity::take_unbind(env, parcel)),
            Self::Again(it) => remote::unpack(env, it, |parcel| activity::take_again(env, parcel)),
            Self::Broadcast(it) => remote::unpack(env, it, |parcel| broadcasts::take(env, parcel)),
            Self::Receive(it) => remote::unpack(env, it, |parcel| broadcasts::receive(env, parcel)),
            Self::Hear(news) => news.run(env),
            Self::Open { package } => activity::open_package(env, &package),
            Self::Show(it) => remote::unpack(env, it, |parcel| activity::asked_to_open(env, parcel)),
            Self::Arrive { number, thread } => {
                remote::unpack(env, thread, |parcel| activity::stack(env).arrived(env, number, parcel))
            }
        }
    }
}

/// What the start of another process needs from the first one.
pub(crate) struct First {
    pub session: Weak<Session>,
    pub vm: Weak<Vm>,
    pub settings: Settings,
    /// None for a session that uses no image of the app.
    pub app_images: Option<PathBuf>,
}

/// All processes of the app.
#[derive(Default)]
pub(crate) struct Processes {
    first: OnceLock<First>,
    /// The first process has ended for the app, and its runtime only serves the others.
    only_serves: AtomicBool,
    /// Whether a fault has ended the first process, once it has ended for the app.
    first_end: OnceLock<bool>,
    /// Nothing of the app is open in the first process any more, after its end.
    is_clear: AtomicBool,
    others: Mutex<Vec<Arc<Process>>>,
    /// Those that end now. Their files and ports can still be open.
    leaving: Mutex<Vec<Arc<Process>>>,
    /// The number of the last process.
    last: AtomicU64,
    /// The app ends, so nothing starts again.
    is_over: AtomicBool,
    /// Something has asked for a process beside the first one. What the system gives away can go there from now on.
    are_expected: AtomicBool,
}

/// A process beside the first one.
pub(crate) struct Process {
    name: String,
    /// Its place in the order of all starts.
    number: u64,
    owner: Arc<InstalledApp>,
    kind: Kind,
    /// Its number, as soon as it has a kernel. Its own code can ask for it before the start is over.
    pid: OnceLock<i32>,
    /// What it has to do as soon as its main thread is ready. None after that, and then the thread gets each errand itself.
    waiting: Mutex<Option<Vec<Errand>>>,
    running: Mutex<Option<Running>>,
    changed: Condvar,
    end: Mutex<Option<ChildEnd>>,
    /// Whether a fault has ended it. None until it ends.
    has_crashed: OnceLock<bool>,
    /// A thread takes it away.
    ends: AtomicBool,
    /// It can have files and ports open, which the next process with its name needs.
    has_files: AtomicBool,
    way: Mutex<Way>,
}

/// The way of errands to a main thread that is ready.
#[derive(Default)]
struct Way {
    /// Those that wait for the thread.
    queue: VecDeque<Errand>,
    /// The process ends, so the next one with its name does what comes now.
    is_closed: bool,
    /// It ends because nobody needs it any more.
    leaves: bool,
}

/// What others can know of a process that runs.
pub(crate) struct Known {
    pub name: String,
    pub pid: i32,
    /// `RunningAppProcessInfo.importance`.
    pub importance: i32,
}

struct Running {
    session: Arc<Session>,
    vm: Arc<Vm>,
    /// Holds the threads while the session is paused.
    frozen: Option<Frozen>,
    /// Ends the compiler when it goes.
    _keeper: Option<Keeper>,
}

impl Processes {
    pub fn begin(&self, first: First) {
        // A session has one first process.
        let _ = self.first.set(first);
    }

    /// Gives an errand to a process, and starts that process when it does not run and the errand needs it. Gives the number of the
    /// process, and none when it was not needed.
    pub fn ask(&self, name: &str, mut errand: Errand) -> Result<Option<u64>, String> {
        const GONE: &str = "the app has ended";
        let first = self.first.get().filter(|_| !self.is_over.load(Ordering::Relaxed)).ok_or(GONE)?;
        let session = first.session.upgrade().ok_or(GONE)?;
        if name == session.process && !self.only_serves() {
            return post(&*first.vm.upgrade().ok_or(GONE)?, errand).map(|()| Some(FIRST));
        }
        let mut others = self.others.lock();
        while let Some(known) = others.iter().find(|p| p.name == name && p.program().is_none()).cloned() {
            drop(others);
            let Some(back) = known.take(errand)? else { return Ok(Some(known.number)) };
            // That one is about to end, so the next one with this name does it.
            self.forget(&known);
            errand = back;
            others = self.others.lock();
        }
        if !errand.starts_a_process() {
            return Ok(None);
        }
        let owner = owner_of(&session, name);
        if name != launch::HOME_PROCESS && activity::loading::is_stopped(&session, owner.package()) {
            return Err(format!("somebody has stopped {}", owner.package()));
        }
        self.begin_one(&mut others, session, name.to_owned(), owner, Kind::of(name), vec![errand]).map(Some)
    }

    /// Starts a process, and gives its number. The caller can be a thread of the app, which does not wait for it.
    fn begin_one(
        &self,
        others: &mut Vec<Arc<Process>>,
        session: Arc<Session>,
        name: String,
        owner: Arc<InstalledApp>,
        kind: Kind,
        errands: Vec<Errand>,
    ) -> Result<u64, String> {
        let new = Arc::new(self.new_process(name, owner, kind, Some(errands)));
        let number = new.number;
        others.push(new.clone());
        let work = move || {
            if let Err(why) = new.start(&session) {
                new.end.lock().take();
                session.processes.forget(&new);
                session
                    .log_error("ActivityManager", &format!("the process {} cannot start: {why}", new.name));
                session.processes.tell_all(&News::Lost { process: new.name.clone(), number });
                if let Some(tests) = new.tool() {
                    tests.over();
                }
            }
        };
        std::thread::Builder::new().name("process".into()).spawn(work).map_err(|e| e.to_string())?;
        Ok(number)
    }

    /// Starts a tool, in the process of its own package. `connection` is its way to the device.
    pub fn start_tool(&self, tests: Arc<Tests>, connection: Packed) -> Result<(), String> {
        let first = self.first.get().filter(|_| !self.is_over.load(Ordering::Relaxed));
        let session = first.and_then(|first| first.session.upgrade()).ok_or("the app has ended")?;
        let owner = session.package(&tests.target);
        let owner = owner.ok_or_else(|| format!("the package {} is not installed", tests.target))?;
        let name = owner.manifest.application.process.clone();
        let kind = Kind::Tool { tests, connection: Mutex::new(Some(connection)) };
        self.begin_one(&mut self.others.lock(), session, name, owner, kind, Vec::new()).map(drop)
    }

    /// The packages that have a process beside the first one.
    pub fn packages(&self) -> Vec<String> {
        let others = self.others.lock();
        others.iter().filter(|p| p.has_package()).map(|p| p.owner.package().to_owned()).collect()
    }

    /// If a tool has a process.
    pub fn have_tool(&self) -> bool {
        self.others.lock().iter().any(|process| process.tool().is_some())
    }

    /// If something runs that a phone keeps when this package ends: a tool, or another package while somebody controls the device.
    pub fn outlast(&self, session: &Session, package: &str) -> bool {
        let is_other = |process: &Arc<Process>| {
            process.program().is_some() || process.has_package() && process.owner.package() != package
        };
        self.have_tool() || session.is_controlled() && self.others.lock().iter().any(is_other)
    }

    /// Ends all processes of a package at once, without a word to its code, and waits until they are gone.
    pub fn end_package(&self, package: &str) {
        let is_its = |process: &&Arc<Process>| process.has_package() && process.owner.package() == package;
        let all: Vec<_> = self.others.lock().iter().filter(is_its).cloned().collect();
        for process in &all {
            process.close();
            process.end(&ExitReason::Stopped);
        }
        ends::wait_while(|| all.iter().any(|process| process.is_open() || process.is_known(self)));
    }

    /// Waits until the processes of a package that end have closed their files. A phone tells nobody of the end before that.
    pub fn wait_for_files(&self, package: &str) {
        let is_first = self.only_serves() && self.first_package().is_some_and(|first| first == package);
        let all: Vec<_> = {
            let mut leaving = self.leaving.lock();
            leaving.retain(|process| process.is_open());
            leaving.iter().filter(|process| process.owner.package() == package).cloned().collect()
        };
        ends::wait_while(|| {
            is_first && !self.is_clear.load(Ordering::SeqCst) || all.iter().any(|process| process.is_open())
        });
    }

    fn first_package(&self) -> Option<String> {
        let first = self.first.get()?.session.upgrade()?;
        Some(first.first_package().package().to_owned())
    }

    /// From now on the system gives away only what another process can use.
    pub fn expect_others(&self) {
        self.are_expected.store(true, Ordering::Relaxed);
    }

    /// Starts a program of Java as a child of the first process, and gives its number. The caller waits for its end.
    pub fn run(&self, program: JavaProgram) -> Result<i32, String> {
        const GONE: &str = "the device has ended";
        let first = self.first.get().filter(|_| !self.is_over.load(Ordering::Relaxed)).ok_or(GONE)?;
        let session = first.session.upgrade().ok_or(GONE)?;
        if let Some(abi) = session.app.abi.as_deref().filter(|abi| !abi.contains("64")) {
            let package = session.app.package();
            return Err(format!(
                "a program of Java cannot run beside {package}, because that app has 32-bit machine code ({abi}). \
                 Start the program beside an app with 64-bit machine code or with none"
            ));
        }
        if !can_split(&session) {
            return Err("a program of Java cannot run beside an app on a web page".to_owned());
        }
        let (name, owner) = (program.process.clone(), session.app.clone());
        let new = Arc::new(self.new_process(name, owner, Kind::Program(Box::new(program)), None));
        self.others.lock().push(new.clone());
        new.start(&session).inspect_err(|_| self.forget(&new))?;
        new.pid.get().copied().ok_or_else(|| NO_MAIN.to_owned())
    }

    fn new_process(
        &self,
        name: String,
        owner: Arc<InstalledApp>,
        kind: Kind,
        errands: Option<Vec<Errand>>,
    ) -> Process {
        Process {
            name,
            number: self.last.fetch_add(1, Ordering::Relaxed) + 1,
            owner,
            kind,
            pid: OnceLock::new(),
            waiting: Mutex::new(errands),
            running: Mutex::default(),
            changed: Condvar::new(),
            end: Mutex::default(),
            has_crashed: OnceLock::new(),
            ends: AtomicBool::new(false),
            has_files: AtomicBool::new(true),
            way: Mutex::default(),
        }
    }

    /// Tells all processes that run, but not the one that says it. They hear it on their main threads.
    pub fn tell(&self, from: &Session, news: &News) {
        let others = self.others.lock().clone();
        if others.is_empty() {
            return;
        }
        let errand = || Errand::Hear(news.clone());
        // A process that is about to end needs no news.
        if from.other().is_some()
            && let Some(first) = self.first.get().and_then(|first| first.vm.upgrade())
        {
            let _ = post(&first, errand());
        }
        let is_from = |process: &Arc<Process>| from.other().is_some_and(|own| Arc::ptr_eq(own, process));
        for process in others.iter().filter(|process| !is_from(process)) {
            let _ = process.take(errand());
        }
    }

    /// The first process ends: the app wants it, or has crashed. If a person works with an activity of another process, that one still
    /// needs the services here, so the runtime goes on without the app. False if it can end.
    pub fn outlives(&self, has_crashed: bool) -> bool {
        if self.only_serves() {
            return true;
        }
        let first = self.first.get().and_then(|first| Some((first.session.upgrade()?, first.vm.upgrade()?)));
        let Some((session, vm)) = first else { return false };
        let goes_on = || activity::has_others(&vm) || self.outlast(&session, session.app.package());
        if looper::main(&vm).is_none() || !goes_on() {
            return false;
        }
        // The first end counts.
        let _ = self.first_end.set(has_crashed);
        if self.only_serves.swap(true, Ordering::SeqCst) {
            return true;
        }
        // Nobody finds it any more.
        vm.os().end_signals();
        session.log_death();
        let left = Arc::new(activity::left(&session, &vm, Vec::new()));
        let process = session.process.clone();
        self.tell_all(&News::Ended { process, number: FIRST, has_crashed, left });
        let thread =
            std::thread::Builder::new().name("end".into()).spawn(move || ends::end_app(&session, &vm));
        // Without a thread for this, nothing can go on.
        self.only_serves.store(thread.is_ok(), Ordering::SeqCst);
        thread.is_ok()
    }

    /// Whether a fault has ended the process with a number. None while it runs or begins. The [news](News::Ended) of an end come later.
    pub fn end_of(&self, number: u64) -> Option<bool> {
        if number == FIRST {
            return self.first_end.get().copied().filter(|_| self.only_serves());
        }
        let others = self.others.lock();
        others.iter().find(|p| p.number == number).map_or(Some(false), |p| p.has_crashed.get().copied())
    }

    /// If the first process has this name.
    pub fn is_first(&self, name: &str) -> bool {
        self.first.get().and_then(|first| first.session.upgrade()).is_some_and(|first| first.process == name)
    }

    /// If the first process has ended for the app.
    pub fn only_serves(&self) -> bool {
        self.only_serves.load(Ordering::SeqCst)
    }

    /// Gives an errand to the first process.
    pub fn ask_first(&self, errand: Errand) -> Result<(), String> {
        let first = self.first.get().and_then(|first| first.vm.upgrade());
        post(&*first.ok_or("the app has ended")?, errand)
    }

    /// If a person works with an activity of this process now. The first process counts as such a one.
    pub fn is_in_front(&self, name: &str) -> bool {
        let Some(first) = self.first.get() else { return false };
        let is_first = || first.session.upgrade().is_some_and(|session| session.process == name);
        // A first one that only serves others is none of the app any more.
        (!self.only_serves() && is_first())
            || first.vm.upgrade().is_some_and(|vm| activity::is_in_front(&vm, name))
    }

    /// The runtime of a process beside the first one.
    pub fn runtime(&self, pid: i32) -> Option<Arc<Vm>> {
        let process = self.others.lock().iter().find(|p| p.pid.get() == Some(&pid)).cloned()?;
        process.running.lock().as_ref().map(|running| running.vm.clone())
    }

    /// The runtimes of all processes that run, the first one before the others.
    pub fn runtimes(&self) -> Vec<Arc<Vm>> {
        let first = self.first.get().and_then(|first| first.vm.upgrade());
        let others = self.others.lock().clone();
        let of = |process: &Arc<Process>| process.running.lock().as_ref().map(|running| running.vm.clone());
        first.into_iter().chain(others.iter().filter_map(of)).collect()
    }

    /// If something of the app runs in a process beside the first one, or will soon. One that only waits for its next activity does
    /// not count, unless it is in the place of the first one.
    pub fn have_work(&self) -> bool {
        let others = self.others.lock().clone();
        let has_work = |r: &Running| {
            self.is_first(&r.session.process)
                || r.session.tests().is_some()
                || activity::importance(&r.session, &r.vm) < activity::IMPORTANCE_CACHED
        };
        others
            .iter()
            .any(|process| process.running.lock().as_ref().map_or_else(|| process.is_beginning(), has_work))
    }

    /// If there are processes beside the first one.
    pub fn has_others(&self) -> bool {
        !self.others.lock().is_empty()
    }

    /// Those of a package that run, the first one before the others. An app sees no others. It can wait for one that is being paused.
    pub fn known(&self, package: &str) -> Vec<Known> {
        let first = self.first.get().and_then(|first| Some((first.session.upgrade()?, first.vm.upgrade()?)));
        let is_its = |first: &Session| !first.is_stopped && first.first_package().package() == package;
        let first =
            first.filter(|(first, _)| !self.only_serves() && is_its(first)).map(|(session, vm)| Known {
                name: session.process.clone(),
                pid: session.os.getpid(),
                importance: activity::importance(&session, &vm),
            });
        let others = self.others.lock().clone();
        let know = |process: &Arc<Process>| {
            let running = process.running.lock();
            let importance = running.as_ref().map(|r| activity::importance(&r.session, &r.vm));
            Some(Known {
                name: process.name.clone(),
                pid: *process.pid.get()?,
                importance: importance.unwrap_or(activity::IMPORTANCE_SERVICE),
            })
        };
        let is_its = |process: &&Arc<Process>| process.has_package() && process.owner.package() == package;
        first.into_iter().chain(others.iter().filter(is_its).filter_map(know)).collect()
    }

    fn tell_all(&self, news: &News) {
        if self.is_over.load(Ordering::Relaxed) {
            return;
        }
        if let Some(first) = self.first.get().and_then(|first| first.vm.upgrade()) {
            let _ = post(&first, Errand::Hear(news.clone()));
        }
        let others = self.others.lock().clone();
        for process in others {
            let _ = process.take(Errand::Hear(news.clone()));
        }
    }

    /// The end of the first process is the end of all.
    pub fn end_all(&self) {
        self.is_over.store(true, Ordering::Relaxed);
        let all = std::mem::take(&mut *self.others.lock());
        for process in all {
            process.end(&ExitReason::Stopped);
        }
    }

    /// Lets no code of the others run, or lets it go on. The first process has its own way for that.
    pub fn pause(&self, is_paused: bool) -> std::io::Result<()> {
        let others = self.others.lock().clone();
        for process in others {
            let mut running = process.running.lock();
            let Some(Running { session, vm, frozen, .. }) = &mut *running else { continue };
            if !is_paused {
                session.code.thaw();
                *frozen = None;
            } else if frozen.is_none() {
                *frozen = Some(vm.freeze()?);
                session.code.freeze();
            }
        }
        Ok(())
    }

    fn forget(&self, gone: &Arc<Process>) {
        {
            let mut leaving = self.leaving.lock();
            leaving.retain(|process| process.is_open());
            if gone.is_open() {
                leaving.push(gone.clone());
            }
        }
        self.others.lock().retain(|p| !Arc::ptr_eq(p, gone));
    }
}

/// Hears the signals that others send to a process.
pub(crate) fn hear(session: &Arc<Session>, vm: &Arc<Vm>) -> SignalSink {
    let (session, vm) = (Arc::downgrade(session), Arc::downgrade(vm));
    Box::new(move |signal| {
        let Some(session) = session.upgrade() else { return };
        match signal {
            SIGQUIT => {
                // The caller is a thread of another process. Without a thread for this there are no stacks.
                let vm = vm.clone();
                let work = move || {
                    if let Some(vm) = vm.upgrade() {
                        session.log_stacks(&vm);
                    }
                };
                let _ = std::thread::Builder::new().name("Signal Catcher".into()).spawn(work);
            }
            // Asks a runtime to collect its garbage, which it does by itself.
            SIGUSR1 => {}
            _ => session.code.signal(signal),
        }
    })
}

/// Lets the main thread of a runtime do an errand.
fn post(vm: &Vm, errand: Errand) -> Result<(), String> {
    let main = looper::main(vm).ok_or(NO_MAIN)?;
    main.post(move |env| errand.run(env));
    Ok(())
}

/// Lets other processes ask for the services of the first one.
fn open_services(vm: &Arc<Vm>) -> Result<(), String> {
    let env = vm.attach("process", true).map_err(|e| e.to_string())?;
    services::open_to_others(&env).map_err(|thrown| env.describe(env.catch(thrown)))
}

impl Process {
    fn start(self: &Arc<Self>, first: &Arc<Session>) -> Result<(), String> {
        if self.has_package() {
            first.processes.wait_for_files(self.owner.package());
        }
        let (os, end) = first.os.child(self.child(first)).map_err(|e| e.message().to_owned())?;
        // A process starts once.
        let _ = self.pid.set(os.getpid());
        *self.end.lock() = Some(end);
        if self.program().is_none() {
            let text = format!("Start proc {}:{} for {}", os.getpid(), self.name, self.owner.package());
            first.log.write(0, LogLevel::Info, "ActivityManager".into(), text);
        }
        let session = first.beside(self.clone(), os);
        let start = first.processes.first.get().ok_or("the first one is gone")?;
        open_services(&start.vm.upgrade().ok_or("the first one is gone")?)?;
        // The images have the classes of the app.
        let is_of_app = self.owner.package() == first.app.package() && self.has_package();
        let images = start.app_images.clone().filter(|_| is_of_app);
        let started = launch::start_beside(&session, start.settings.clone(), images);
        let (vm, keeper) = started.map_err(|e| {
            session.os.end();
            session.os.close_files();
            e.message
        })?;
        if let Some(end) = &*self.end.lock() {
            end.on_signal(hear(&session, &vm));
        }
        *self.running.lock() = Some(Running { session, vm, frozen: None, _keeper: keeper });
        self.changed.notify_all();
        Ok(())
    }

    /// What its kernel begins with.
    fn child(&self, first: &Session) -> Child {
        let Some(program) = self.program() else {
            return Child {
                command_line: vec![self.name.clone()],
                environment: first.os.environment().to_vec(),
                folder: "/".into(),
                files: vec![0, 1, 2],
                is_beside: true,
                joins: None,
                user: user_for(&self.owner, &self.name),
            };
        };
        let command = &program.command;
        let mut command_line = command.arguments.clone();
        if let Some(own) = command_line.first_mut() {
            own.clone_from(&self.name);
        }
        Child {
            command_line,
            environment: command.environment.clone(),
            folder: command.folder.clone(),
            files: command.files.to_vec(),
            is_beside: false,
            joins: command.joins,
            user: command.user,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    /// The package that it belongs to.
    pub fn owner(&self) -> &Arc<InstalledApp> {
        &self.owner
    }

    /// The tests that control the device from here.
    pub fn tool(&self) -> Option<&Arc<Tests>> {
        if let Kind::Tool { tests, .. } = &self.kind { Some(tests) } else { None }
    }

    /// The way of a tool to the device. It is there once.
    pub fn take_connection(&self) -> Option<Packed> {
        if let Kind::Tool { connection, .. } = &self.kind { connection.lock().take() } else { None }
    }

    /// The program of Java that it runs in place of an app.
    pub fn program(&self) -> Option<&JavaProgram> {
        if let Kind::Program(program) = &self.kind { Some(program) } else { None }
    }

    pub fn is_of_home(&self) -> bool {
        matches!(self.kind, Kind::Home)
    }

    /// If it runs parts of a package, and ends with that one.
    fn has_package(&self) -> bool {
        matches!(self.kind, Kind::Parts | Kind::Tool { .. })
    }

    /// If it can have files open.
    fn is_open(&self) -> bool {
        self.has_files.load(Ordering::SeqCst) && self.end.lock().is_some()
    }

    fn is_known(self: &Arc<Self>, all: &Processes) -> bool {
        all.others.lock().iter().any(|other| Arc::ptr_eq(other, self))
    }

    /// Its main thread is not ready yet.
    pub fn is_beginning(&self) -> bool {
        self.waiting.lock().is_some()
    }

    /// The main thread is ready, and does what has waited for it.
    pub fn attached(&self, env: &Env) -> Result<(), Thrown> {
        loop {
            let mut waiting = self.waiting.lock();
            let Some(all) = waiting.as_mut().filter(|all| !all.is_empty()).map(std::mem::take) else {
                *waiting = None;
                return Ok(());
            };
            drop(waiting);
            all.into_iter().try_for_each(|errand| errand.run(env))?;
        }
    }

    /// Gives the errand back when the process is about to end.
    fn take(self: &Arc<Self>, errand: Errand) -> Result<Option<Errand>, String> {
        if self.has_crashed.get().is_some() {
            return Ok(Some(errand));
        }
        if let Some(waiting) = self.waiting.lock().as_mut() {
            waiting.push(errand);
            return Ok(None);
        }
        let vm = self.running.lock().as_ref().map(|r| r.vm.clone());
        let Some(vm) = vm else { return Ok(Some(errand)) };
        let main = looper::main(&vm).ok_or(NO_MAIN)?;
        let mut way = self.way.lock();
        if way.is_closed {
            return Ok(Some(errand));
        }
        way.queue.push_back(errand);
        let own = self.clone();
        main.post(move |env| {
            // Nothing is there any more when the process has ended.
            let next = own.way.lock().queue.pop_front();
            next.map_or(Ok(()), |errand| errand.run(env))
        });
        Ok(None)
    }

    /// Ends the process, because nobody needs it any more. False while an errand is on its way to it.
    pub fn leave(self: &Arc<Self>) -> bool {
        let mut way = self.way.lock();
        if !way.queue.is_empty() {
            return false;
        }
        way.is_closed = true;
        if !std::mem::replace(&mut way.leaves, true) {
            self.end(&ExitReason::Stopped);
        }
        true
    }

    /// Takes no errand any more, and gives the starts of services that the thread did not come to.
    fn close(&self) -> Vec<Packed> {
        let queue = {
            let mut way = self.way.lock();
            way.is_closed = true;
            std::mem::take(&mut way.queue)
        };
        let start = |errand: Errand| if let Errand::Start(packed) = errand { Some(packed) } else { None };
        queue.into_iter().filter_map(start).collect()
    }

    /// It has left, and nobody waits for anything of it.
    fn has_left(&self) -> bool {
        self.way.lock().leaves
    }

    /// Ends this process and no other. The caller can be one of its own threads, so another one does the work.
    pub fn end(self: &Arc<Self>, reason: &ExitReason) {
        // As `wait4` gives it. A crash of Java code ends with a signal, too.
        let status = match reason {
            ExitReason::Finished { code } if *code < 128 => (code & 0xff) << 8,
            ExitReason::Finished { code } => code - 128,
            _ => SIGKILL,
        };
        // The first reason counts.
        let _ = self.has_crashed.set(session::is_crash(reason));
        if self.ends.swap(true, Ordering::SeqCst) {
            return;
        }
        let own = self.clone();
        let work = move || {
            let mut running = own.running.lock();
            if running.is_none() {
                own.changed.wait_for(&mut running, PATIENCE);
            }
            let Some(gone) = running.take() else { return };
            drop(running);
            let died_of = ends::end(gone);
            if let Some(end) = own.end.lock().take() {
                end.tell(died_of.unwrap_or(status));
            }
            if let Some(tests) = own.tool() {
                tests.over();
            }
        };
        // Without a thread the process stays where it is, and the host ends it with all others.
        let _ = std::thread::Builder::new().name("end".into()).spawn(work);
    }
}

/// If a second process can have a runtime of its own.
pub(crate) fn can_split(session: &Session) -> bool {
    // A page has one memory with a fixed place, and so has machine code with addresses of 32 bits.
    let is_small = session.app.abi.as_ref().is_some_and(|abi| !abi.contains("64"));
    cfg!(not(target_os = "wasi")) && !is_small
}

/// `ServiceInfo.FLAG_ISOLATED_PROCESS`.
const ISOLATED: i32 = 0x2;
/// `Process.FIRST_ISOLATED_UID`, and how many there are.
const FIRST_ISOLATED: u32 = 99_000;
const ISOLATED_USERS: u32 = 1000;

fn wants_isolation(service: &Component) -> bool {
    service.attributes.bool(attr::ISOLATED_PROCESS).unwrap_or(false)
}

/// An isolated service has a process for itself, and one more for each instance that somebody names.
fn isolated_name(process: &str, class: &str, instance: Option<&str>) -> String {
    let instance = instance.map(|name| format!(":{name}")).unwrap_or_default();
    format!("{process}:{class}{instance}")
}

/// The user of a new process, when that is not the user of the app: one that has no rights and no files.
fn user_for(app: &InstalledApp, process: &str) -> Option<Actor> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let is_its = |service: &Component| {
        let rest = process.strip_prefix(&isolated_name(&service.process, &service.name, None));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    };
    let mut isolated = app.manifest.services.iter().filter(|service| wants_isolation(service));
    isolated.any(is_its).then(|| {
        let uid = FIRST_ISOLATED + NEXT.fetch_add(1, Ordering::Relaxed) % ISOLATED_USERS;
        Actor { uid, gid: uid, groups: &[] }
    })
}

/// If a process beside the first one is there, or can come: a part of the app names one, or another package is installed.
pub(crate) fn can_have_others(session: &Session) -> bool {
    let (manifest, own) = (&session.app.manifest, &session.app.manifest.application.process);
    let parts = manifest.services.iter().chain(&manifest.activities);
    let mut parts = parts.chain(&manifest.receivers).chain(&manifest.providers);
    can_split(session)
        && (session.processes.are_expected.load(Ordering::Relaxed)
            || session.has_beside()
            || parts.any(|part| part.process != *own)
            || manifest.services.iter().any(wants_isolation))
}

/// The process that a part of the app has to run in, if that is another one than this and can have a runtime of its own.
pub(crate) fn elsewhere(env: &Env, session: &Session, info: Ref) -> Result<Option<String>, Thrown> {
    let wanted = java::text_field(env, info, "processName")?.unwrap_or_default();
    Ok(another(session, wanted))
}

/// The same for a service, or for an instance of it.
pub(crate) fn elsewhere_for_service(
    env: &Env,
    session: &Session,
    info: Ref,
    instance: Option<&str>,
) -> Result<Option<String>, Thrown> {
    let text = |name: &str| java::text_field(env, info, name).map(Option::unwrap_or_default);
    let (process, class) = (text("processName")?, text("name")?);
    if env.field::<i32>(info, "flags")? & ISOLATED != 0 {
        return Ok(another(session, isolated_name(&process, &class, instance)));
    }
    if let Some(instance) = instance {
        let text = format!(
            "Can't use instance name '{instance}' with non-isolated non-sdk sandbox service '{class}'"
        );
        return Err(env.throw_argument(&text));
    }
    Ok(another(session, process))
}

fn another(session: &Session, wanted: String) -> Option<String> {
    if !can_split(session) || wanted.is_empty() {
        return None;
    }
    if !session.runs(&wanted) {
        session.processes.expect_others();
        return Some(wanted);
    }
    let instead = instead_of_first(session)?;
    // The screens of the system need no process with code of the app.
    Some(if wanted == system::PACKAGE { launch::HOME_PROCESS.to_owned() } else { instead })
}

/// The process for the parts of the first one: none as long as that runs, and after its end the next one with its name.
pub(crate) fn instead_of_first(session: &Session) -> Option<String> {
    let has_ended = session.other().is_none() && session.processes.only_serves();
    has_ended.then(|| session.process.clone())
}
