//! `IJobScheduler`: work that the app wants to be done when the device is ready for it.
//!
//! A session has room and time, so a job waits only for its delay, for the network, for the battery and for a change of content.

mod conditions;
mod watch;

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::activity::services::{Ask, BIND_AUTO_CREATE, services};
use super::given::unless_gone;
use super::{Context, alarm};
use crate::java;
use crate::session::Session;
use watch::Watch;

/// `JobScheduler.RESULT_SUCCESS` and `JobInfo.NETWORK_TYPE_NONE`.
const SUCCESS: i32 = 1;
const NO_NETWORK: i32 = 0;
/// `JobInfo.BACKOFF_POLICY_LINEAR`, and the longest time before another try.
const LINEAR: i32 = 0;
const MOST_BACKOFF: i64 = 5 * 60 * 60 * 1000;
/// Milliseconds. On a phone, messages go between the app, the system and the app again before a job begins. Apps go on with their work in
/// that time, and some of it is for the job.
const SOONEST: i64 = 30;
/// `JobParameters.INTERNAL_STOP_REASON_CONSTRAINTS_NOT_SATISFIED`.
const NOT_SATISFIED: i32 = 1;

#[derive(Clone)]
struct Job {
    /// Different for each call of `schedule`, so that a timer of an old one does nothing.
    number: u64,
    namespace: Option<String>,
    id: i32,
    /// `JobInfo` and the class of its service.
    info: Arc<Global>,
    class: String,
    failures: u32,
    state: State,
    /// When it runs even if something is missing that it waits for.
    deadline: Option<Instant>,
    /// Set for a job that runs when some content changes.
    watch: Option<Arc<Watch>>,
}

impl Job {
    fn is_late(&self) -> bool {
        self.deadline.is_some_and(|deadline| Instant::now() >= deadline)
    }

    fn end_watch(&self, env: &Env) -> Result<(), Thrown> {
        self.watch.as_ref().map_or(Ok(()), |watch| watch.end(env))
    }
}

#[derive(Clone)]
enum State {
    Waiting,
    /// Its time has come, and the phone is not ready for it.
    Held,
    /// The service is being bound.
    Binding,
    /// `IJobService` and the `JobParameters` that it got.
    Running(Arc<Global>, Arc<Global>),
    /// It has been told to stop, and has not answered yet.
    Stopped,
}

impl State {
    fn has_service(&self) -> bool {
        !matches!(self, State::Waiting | State::Held)
    }
}

/// Work items of `JobScheduler.enqueue`, for the job with this number.
struct Item {
    job: i32,
    /// `JobWorkItem`, and the number that it has once the job took it.
    object: Arc<Global>,
    taken: i32,
}

#[derive(Default)]
struct List {
    jobs: Vec<Job>,
    items: VecDeque<Item>,
    next: u64,
    next_item: i32,
}

struct Jobs {
    session: Arc<Session>,
    list: Mutex<List>,
    /// `IServiceConnection` and `IJobCallback` for all jobs.
    connection: OnceLock<Global>,
    callback: OnceLock<Global>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Jobs>>);

/// Ends and forgets all jobs.
pub(crate) fn clear(env: &Env) -> Result<(), Thrown> {
    let jobs = env.vm().extension::<Slot>().0.get().cloned();
    jobs.map_or(Ok(()), |jobs| jobs.cancel_all(env, None))
}

/// The network or the battery is another one. Jobs that waited for it start, and those that need what has gone stop.
pub(crate) fn look_again(env: &Env) -> Result<(), Thrown> {
    let Some(jobs) = env.vm().extension::<Slot>().0.get().cloned() else { return Ok(()) };
    let all = jobs.list.lock().jobs.clone();
    for job in all {
        match &job.state {
            State::Held => jobs.start(env, job.number)?,
            State::Running(service, parameters) if !job.is_late() => {
                let Some(reason) = conditions::missing(env, &jobs.session, job.info.get(env))? else {
                    continue;
                };
                jobs.set(job.number, State::Stopped);
                let parameters = parameters.get(env);
                let why = (reason, NOT_SATISFIED, env.new_string("constraints")?);
                env.call::<()>(parameters, "setStopReason", "(IILjava/lang/String;)V", why)?;
                stop(env, service.get(env), parameters)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn stop(env: &Env, service: Ref, parameters: Ref) -> Result<(), Thrown> {
    env.call(service, "stopJob", "(Landroid/app/job/JobParameters;)V", (parameters,))
}

fn jobs(env: &Env) -> Arc<Jobs> {
    let make = || {
        Arc::new(Jobs {
            session: crate::session::session(env),
            list: Mutex::default(),
            connection: OnceLock::new(),
            callback: OnceLock::new(),
        })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

fn int(env: &Env, info: Ref, name: &str) -> Result<i32, Thrown> {
    env.call(info, name, "()I", ())
}

fn long(env: &Env, info: Ref, name: &str) -> Result<i64, Thrown> {
    env.call(info, name, "()J", ())
}

impl Jobs {
    fn find(&self, number: u64) -> Option<Job> {
        self.list.lock().jobs.iter().find(|j| j.number == number).cloned()
    }

    fn set(&self, number: u64, state: State) {
        if let Some(job) = self.list.lock().jobs.iter_mut().find(|j| j.number == number) {
            job.state = state;
        }
    }

    /// Refuses what a phone refuses: a service that everybody could bind, and a job that has to live longer than the app may.
    fn check(&self, env: &Env, info: Ref, component: Ref) -> Result<(), Thrown> {
        const BIND: &str = "android.permission.BIND_JOB_SERVICE";
        const BOOT: &str = "android.permission.RECEIVE_BOOT_COMPLETED";
        let packages = super::find(env, "package")?;
        let types = "(Landroid/content/ComponentName;JI)Landroid/content/pm/ServiceInfo;";
        let service: Ref =
            super::needs::as_system(|| env.call(packages, "getServiceInfo", types, (component, 0i64, 0)))?;
        let name = java::string(env, env.call(component, "toString", "()Ljava/lang/String;", ())?)?;
        let name = name.unwrap_or_default();
        if service.is_null() {
            return Err(env.throw_argument(&format!("No such service {name}")));
        }
        if java::text_field(env, service, "permission")?.as_deref() != Some(BIND) {
            let text = format!("Scheduled service {name} does not require {BIND} permission");
            return Err(env.throw_argument(&text));
        }
        if env.call(info, "isPersisted", "()Z", ())? && !self.session.may(BOOT) {
            let text = format!("Requested job cannot be persisted without holding {BOOT} permission");
            return Err(env.throw_argument(&text));
        }
        Ok(())
    }

    fn schedule(&self, env: &Env, namespace: Option<String>, info: Ref) -> Result<i32, Thrown> {
        let id = int(env, info, "getId")?;
        let component: Ref = env.call(info, "getService", "()Landroid/content/ComponentName;", ())?;
        let Some((_, class)) = super::package::component_name(env, component)? else {
            return Err(env.throw_argument("a job needs a service"));
        };
        self.check(env, info, component)?;
        // A job with the same number takes the place of the old one, which stops if it runs.
        self.cancel(env, &namespace, id, false)?;
        let number = {
            let mut list = self.list.lock();
            list.next += 1;
            list.next
        };
        let watch = Watch::new(env, number, info)?;
        let kept = Arc::new(env.global(info));
        let state = State::Waiting;
        let has_deadline =
            env.call(info, "hasLateConstraint", "()Z", ())? && !env.call(info, "isPeriodic", "()Z", ())?;
        let deadline = if has_deadline {
            let millis = u64::try_from(long(env, info, "getMaxExecutionDelayMillis")?).unwrap_or_default();
            Instant::now().checked_add(Duration::from_millis(millis))
        } else {
            None
        };
        let job = Job { number, namespace, id, info: kept, class, failures: 0, state, deadline, watch };
        self.list.lock().jobs.push(job);
        self.start_after(env, number, long(env, info, "getMinLatencyMillis")?.max(SOONEST));
        Ok(SUCCESS)
    }

    fn start_after(&self, env: &Env, number: u64, millis: i64) {
        alarm::after(env, millis, move |env| jobs(env).start(env, number));
    }

    /// Binds the service of a job, if nothing speaks against it now.
    fn start(&self, env: &Env, number: u64) -> Result<(), Thrown> {
        let Some(job) = self.find(number).filter(|j| !j.state.has_service()) else { return Ok(()) };
        if job.watch.as_ref().is_some_and(|watch| !watch.is_ready()) {
            return Ok(());
        }
        if !job.is_late() && conditions::missing(env, &self.session, job.info.get(env))?.is_some() {
            let is_first = matches!(job.state, State::Waiting);
            self.set(number, State::Held);
            if let Some(deadline) = job.deadline.filter(|_| is_first) {
                // One more, because the clock of the timer counts whole milliseconds.
                let left = deadline.saturating_duration_since(Instant::now()).as_millis() + 1;
                self.start_after(env, number, i64::try_from(left).unwrap_or(i64::MAX));
            }
            return Ok(());
        }
        self.set(number, State::Binding);
        let intent = env.new_object("android/content/Intent", "()V", ())?;
        let (package, class) = (env.new_string(self.session.app.package())?, env.new_string(&job.class)?);
        let text = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setClassName", text, (package, class))?;
        let connection = self.connection(env)?;
        if services(env).bind(env, intent, connection, &Ask::plain(BIND_AUTO_CREATE))? == 0 {
            self.list.lock().jobs.retain(|j| j.number != number);
            job.end_watch(env)?;
            return Err(env.throw_argument(&format!("No such service {}", job.class)));
        }
        Ok(())
    }

    fn connection(&self, env: &Env) -> Result<Ref, Thrown> {
        if let Some(known) = self.connection.get() {
            return Ok(known.get(env));
        }
        // Only the main thread starts jobs, so nobody else makes the class at the same time.
        const INTERFACE: &str = "android/app/IServiceConnection";
        let made = crate::services::object(env, "com/android/internal/service/job_connection", INTERFACE, ())
            .method("connected", |_: &(), env: &Env, name: Ref, binder: Ref, _dead: bool| {
                jobs(env).connected(env, name, binder)
            })
            .build(env)?;
        Ok(self.connection.get_or_init(|| env.global(made)).get(env))
    }

    fn callback(&self, env: &Env) -> Result<Ref, Thrown> {
        if let Some(known) = self.callback.get() {
            return Ok(known.get(env));
        }
        const INTERFACE: &str = "android/app/job/IJobCallback";
        let made = crate::services::object(env, "com/android/internal/service/job_callback", INTERFACE, ())
            .method("acknowledgeStartMessage", |_: &(), env: &Env, id: i32, goes_on: bool| {
                if goes_on { Ok(()) } else { jobs(env).finished(env, id, false) }
            })
            .method("acknowledgeStopMessage", |_: &(), env: &Env, id: i32, again: bool| {
                jobs(env).ended(env, id, again, |state| matches!(state, State::Stopped))
            })
            .method("jobFinished", |_: &(), env: &Env, id: i32, again: bool| {
                jobs(env).finished(env, id, again)
            })
            .method("dequeueWork", |_: &(), env: &Env, id: i32| jobs(env).take_item(env, id))
            .method("completeWork", |_: &(), env: &Env, id: i32, item: i32| {
                jobs(env).complete_item(env, id, item)
            })
            .method("setNotification", |_: &(), _: &Env| {})
            .method("updateEstimatedNetworkBytes", |_: &(), _: &Env| {})
            .method("updateTransferredNetworkBytes", |_: &(), _: &Env| {})
            .build(env)?;
        // The parameters of a job carry the binder, and the platform finds the interface by its name.
        let made = super::publish(env, made, INTERFACE)?;
        Ok(self.callback.get_or_init(|| env.global(made)).get(env))
    }

    /// The service of some jobs is there. They run in it, each with its own parameters.
    fn connected(&self, env: &Env, name: Ref, binder: Ref) -> Result<(), Thrown> {
        let Some((_, class)) = super::package::component_name(env, name)? else { return Ok(()) };
        if binder.is_null() {
            return Ok(());
        }
        let text = "(Landroid/os/IBinder;)Landroid/app/job/IJobService;";
        let service: Ref =
            env.call_static("android/app/job/IJobService$Stub", "asInterface", text, (binder,))?;
        let kept = Arc::new(env.global(service));
        let ready: Vec<Job> = {
            let list = self.list.lock();
            let binding = |j: &&Job| j.class == class && matches!(j.state, State::Binding);
            list.jobs.iter().filter(binding).cloned().collect()
        };
        for job in ready {
            let parameters = self.parameters(env, &job)?;
            self.set(job.number, State::Running(kept.clone(), Arc::new(env.global(parameters))));
            env.call::<()>(service, "startJob", "(Landroid/app/job/JobParameters;)V", (parameters,))?;
        }
        Ok(())
    }

    fn parameters(&self, env: &Env, job: &Job) -> Result<Ref, Thrown> {
        let info = job.info.get(env);
        let get = |name: &str, kind: &str| env.call::<Ref>(info, name, &format!("(){kind}"), ());
        let extras = get("getExtras", "Landroid/os/PersistableBundle;")?;
        let transient = get("getTransientExtras", "Landroid/os/Bundle;")?;
        let clip = get("getClipData", "Landroid/content/ClipData;")?;
        let is = |name: &str| env.call::<bool>(info, name, "()Z", ());
        let network = if int(env, info, "getNetworkType")? == NO_NETWORK {
            Ref::NULL
        } else {
            let text = "()Landroid/net/Network;";
            let connectivity = super::find(env, "connectivity")?;
            super::needs::as_system(|| env.call(connectivity, "getActiveNetwork", text, ()))?
        };
        let (uris, authorities) = match &job.watch {
            Some(watch) => watch.changes(env)?,
            None => (Ref::NULL, Ref::NULL),
        };
        let text = "(Landroid/os/IBinder;Ljava/lang/String;ILandroid/os/PersistableBundle;Landroid/os/Bundle;\
                    Landroid/content/ClipData;IZZZ[Landroid/net/Uri;[Ljava/lang/String;Landroid/net/Network;)V";
        let arguments = (
            self.callback(env)?,
            java::text(env, job.namespace.as_deref())?,
            job.id,
            extras,
            transient,
            clip,
            int(env, info, "getClipGrantFlags")?,
            job.is_late(),
            is("isExpedited")?,
            is("isUserInitiated")?,
            uris,
            authorities,
            network,
        );
        env.new_object("android/app/job/JobParameters", text, arguments)
    }

    /// A job is done, or wants another try.
    fn finished(&self, env: &Env, id: i32, again: bool) -> Result<(), Thrown> {
        self.ended(env, id, again, |state| matches!(state, State::Running(..)))
    }

    fn ended(&self, env: &Env, id: i32, again: bool, was: fn(&State) -> bool) -> Result<(), Thrown> {
        let Some(job) = self.list.lock().jobs.iter_mut().find(|j| j.id == id && was(&j.state)).map(|j| {
            j.state = State::Waiting;
            j.failures = if again { j.failures + 1 } else { 0 };
            j.clone()
        }) else {
            return Ok(());
        };
        let info = job.info.get(env);
        if again {
            let first = long(env, info, "getInitialBackoffMillis")?.max(1);
            let factor = if int(env, info, "getBackoffPolicy")? == LINEAR {
                i64::from(job.failures)
            } else {
                1i64 << (job.failures - 1).min(20)
            };
            self.start_after(env, job.number, first.saturating_mul(factor).min(MOST_BACKOFF));
        } else if env.call(info, "isPeriodic", "()Z", ())? {
            self.start_after(env, job.number, long(env, info, "getIntervalMillis")?);
        } else {
            self.list.lock().jobs.retain(|j| j.number != job.number);
            job.end_watch(env)?;
        }
        self.release(env, &job.class)
    }

    /// Lets the service go when no job needs it.
    fn release(&self, env: &Env, class: &str) -> Result<(), Thrown> {
        let used = |j: &Job| j.class == class && j.state.has_service();
        if self.list.lock().jobs.iter().any(used) {
            return Ok(());
        }
        let connection = self.connection(env)?;
        services(env).unbind(env, connection, Some(class)).map(|_| ())
    }

    fn cancel(
        &self,
        env: &Env,
        namespace: &Option<String>,
        id: i32,
        forget_items: bool,
    ) -> Result<(), Thrown> {
        let gone = {
            let mut list = self.list.lock();
            if forget_items {
                list.items.retain(|i| i.job != id);
            }
            let at = list.jobs.iter().position(|j| j.id == id && j.namespace == *namespace);
            at.map(|at| list.jobs.remove(at))
        };
        let Some(job) = gone else { return Ok(()) };
        job.end_watch(env)?;
        if let State::Running(service, parameters) = &job.state {
            // The process of the service can have ended, and then the job has too.
            unless_gone(env, stop(env, service.get(env), parameters.get(env)))?;
        }
        if job.state.has_service() { self.release(env, &job.class) } else { Ok(()) }
    }

    fn cancel_all(&self, env: &Env, namespace: Option<&Option<String>>) -> Result<(), Thrown> {
        let all: Vec<_> = {
            let list = self.list.lock();
            let named = |j: &&Job| namespace.is_none_or(|n| j.namespace == *n);
            list.jobs.iter().filter(named).map(|j| (j.namespace.clone(), j.id)).collect()
        };
        all.iter().try_for_each(|(namespace, id)| self.cancel(env, namespace, *id, true))
    }

    /// `JobScheduler.enqueue`: adds work for a job, and starts the job unless it is there.
    fn enqueue(&self, env: &Env, namespace: Option<String>, info: Ref, item: Ref) -> Result<i32, Thrown> {
        let id = int(env, info, "getId")?;
        let object = Arc::new(env.global(item));
        self.list.lock().items.push_back(Item { job: id, object, taken: 0 });
        let known = self.list.lock().jobs.iter().any(|j| j.id == id && j.namespace == namespace);
        if known { Ok(SUCCESS) } else { self.schedule(env, namespace, info) }
    }

    fn take_item(&self, env: &Env, id: i32) -> Result<Ref, Thrown> {
        let taken = {
            let mut list = self.list.lock();
            list.next_item += 1;
            let number = list.next_item;
            list.items.iter_mut().find(|i| i.job == id && i.taken == 0).map(|i| {
                i.taken = number;
                (i.object.clone(), number)
            })
        };
        let Some((object, number)) = taken else {
            // No more work ends the job, once all that was taken is complete.
            let open = self.list.lock().items.iter().any(|i| i.job == id);
            if !open {
                self.finished(env, id, false)?;
            }
            return Ok(Ref::NULL);
        };
        let object = object.get(env);
        env.set_field(object, "mWorkId", number)?;
        let count: i32 = env.field(object, "mDeliveryCount")?;
        env.set_field(object, "mDeliveryCount", count + 1)?;
        Ok(object)
    }

    fn complete_item(&self, _env: &Env, id: i32, number: i32) -> bool {
        let mut list = self.list.lock();
        let before = list.items.len();
        list.items.retain(|i| i.job != id || i.taken != number);
        before != list.items.len()
    }

    fn pending(&self, env: &Env, namespace: &Option<String>) -> Result<Ref, Thrown> {
        let infos: Vec<_> = {
            let list = self.list.lock();
            list.jobs.iter().filter(|j| j.namespace == *namespace).map(|j| j.info.clone()).collect()
        };
        java::list(env, infos, |info| Ok(info.get(env)))
    }
}

type J = Arc<Jobs>;

/// `Map<String, ParceledListSlice<JobInfo>>`.
fn all_pending(jobs: &J, env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/util/ArrayMap", "()V", ())?;
    let mut names: Vec<Option<String>> = Vec::new();
    for job in &jobs.list.lock().jobs {
        if !names.contains(&job.namespace) {
            names.push(job.namespace.clone());
        }
    }
    for name in names {
        let list = jobs.pending(env, &name)?;
        let (name, slice) = (java::text(env, name.as_deref())?, java::slice(env, list)?);
        let text = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
        env.call::<Ref>(out, "put", text, (name, slice))?;
    }
    Ok(out)
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(jobs(env))
        .method("schedule", |j: &J, env: &Env, namespace: Option<String>, info: Ref| {
            j.schedule(env, namespace, info)
        })
        .method("enqueue", |j: &J, env: &Env, namespace: Option<String>, info: Ref, item: Ref| {
            j.enqueue(env, namespace, info, item)
        })
        .method("cancel", |j: &J, env: &Env, namespace: Option<String>, id: i32| {
            j.cancel(env, &namespace, id, true)
        })
        .method("cancelAll", |j: &J, env: &Env| j.cancel_all(env, None))
        .method("cancelAllInNamespace", |j: &J, env: &Env, namespace: Option<String>| {
            j.cancel_all(env, Some(&namespace))
        })
        .method("getAllPendingJobs", all_pending)
        .method("getAllPendingJobsInNamespace", |j: &J, env: &Env, namespace: Option<String>| {
            let list = j.pending(env, &namespace)?;
            java::slice(env, list)
        })
        .method("getPendingJob", |j: &J, env: &Env, namespace: Option<String>, id: i32| {
            let list = j.list.lock();
            let job = list.jobs.iter().find(|j| j.id == id && j.namespace == namespace);
            job.map_or(Ref::NULL, |j| j.info.get(env))
        })
        .method("canRunUserInitiatedJobs", |_: &J, _: &Env| true)
        .method("hasRunUserInitiatedJobsPermission", |_: &J, _: &Env| true)
        .build(env)
}
