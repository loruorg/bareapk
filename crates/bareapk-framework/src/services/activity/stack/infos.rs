//! What an app can ask about tasks. A phone tells it about its own one and about that of the home screen, and there are no
//! others here.

use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::home::is_home;
use super::{RESULT_CANCELED, Record, Stack, StartOptions, State};
use crate::java;
use crate::services::activity::tasks::open;
use crate::services::package::info;
use crate::services::publish;

/// The number of the task of the app, and that of the home screen of the system.
pub(in crate::services::activity) const TASK: i32 = 1;
const HOME_TASK: i32 = 2;
/// `WindowConfiguration.ACTIVITY_TYPE_STANDARD` and `ACTIVITY_TYPE_HOME`.
const STANDARD: i32 = 1;
const HOME: i32 = 2;

const RUNNING: &str = "android/app/ActivityManager$RunningTaskInfo";
const RECENT: &str = "android/app/ActivityManager$RecentTaskInfo";
const APP_TASK: &str = "android/app/IAppTask";

/// The `TaskDescription` that an activity of the app has set last.
#[derive(Default)]
struct Look(Mutex<Option<Global>>);

pub(in crate::services::activity) fn describe_task(env: &Env, look: Ref) {
    *env.vm().extension::<Look>().0.lock() = look.non_null().map(|look| env.global(look));
}

/// `IAppTask` of the app.
#[derive(Default)]
struct AppTask(OnceLock<Global>);

struct Member {
    intent: Arc<Global>,
    /// `ActivityInfo`.
    info: Arc<Global>,
    is_seen: bool,
}

struct Task {
    number: i32,
    /// The lowest first, and at least one.
    members: Vec<Member>,
}

fn member(record: &Record) -> Member {
    let is_seen = !matches!(record.state, State::Stopped | State::Destroying);
    Member { intent: record.intent.clone(), info: record.info.clone(), is_seen }
}

impl Stack {
    /// The activities of the app, the lowest first.
    fn own_task(&self) -> Option<Task> {
        let records = self.records.lock();
        let own = records.list.iter().filter(|r| !r.finishing && r.class != crate::system::HOME);
        let members: Vec<Member> = own.map(member).collect();
        (!members.is_empty()).then_some(Task { number: TASK, members })
    }

    /// The home screen of the system, also when it has not been made yet. None if the app takes its place.
    fn home_task(&self, env: &Env) -> Result<Option<Task>, Thrown> {
        if self.session.app.manifest.activities.iter().any(is_home) {
            return Ok(None);
        }
        let there = {
            let records = self.records.lock();
            records.list.iter().rfind(|r| !r.finishing && r.class == crate::system::HOME).map(member)
        };
        let home = match there {
            Some(home) => home,
            None => {
                let action = env.new_string("android.intent.action.MAIN")?;
                let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
                let info = crate::system::home(env)?;
                let [intent, info] = [intent, info].map(|object| Arc::new(env.global(object)));
                Member { intent, info, is_seen: false }
            }
        };
        Ok(Some(Task { number: HOME_TASK, members: vec![home] }))
    }

    /// Makes a `TaskInfo` of a class.
    fn describe(&self, env: &Env, class: &str, task: &Task) -> Result<Ref, Thrown> {
        let out = env.new_object(class, "()V", ())?;
        let [base, top] = [&task.members[0], &task.members[task.members.len() - 1]];
        let name = |member: &Member| info::name_of(env, member.info.get(env));
        env.set_field(out, "baseActivity", name(base)?)?;
        env.set_field(out, "realActivity", name(base)?)?;
        env.set_field(out, "topActivity", name(top)?)?;
        env.set_field(out, "topActivityInfo", top.info.get(env))?;
        // Others see no extras.
        let intent: Ref = env.call(base.intent.get(env), "cloneFilter", "()Landroid/content/Intent;", ())?;
        env.set_field(out, "baseIntent", intent)?;
        let count = task.members.len() as i32;
        for (field, value) in [
            ("id", task.number),
            ("taskId", task.number),
            ("persistentId", task.number),
            ("numActivities", count),
            ("numRunning", count),
            ("topActivityType", if task.number == HOME_TASK { HOME } else { STANDARD }),
        ] {
            java::set_known(env, out, field, value)?;
        }
        for field in ["isVisible", "isVisibleRequested", "isFocused"] {
            java::set_known(env, out, field, top.is_seen)?;
        }
        env.set_field(out, "isRunning", true)?;
        java::set_known(env, out, "lastActiveTime", env.vm().os().monotonic_nanos() / 1_000_000)?;
        const LOOK: &str = "android/app/ActivityManager$TaskDescription";
        let look = env.vm().extension::<Look>();
        let own = look.0.lock().as_ref().filter(|_| task.number == TASK).map(|look| look.get(env));
        let look = match own {
            Some(own) => {
                let types = "(Landroid/app/ActivityManager$TaskDescription;)V";
                env.new_object(LOOK, types, (own,))?
            }
            None => env.new_object(LOOK, "()V", ())?,
        };
        env.set_field(out, "taskDescription", look)?;
        let config: Ref = env.field(out, "configuration")?;
        let types = "(Landroid/content/res/Configuration;)V";
        env.call::<()>(config, "setTo", types, (self.session.device.configuration(env)?,))?;
        java::set_known(env, out, "token", task_token(env)?)?;
        Ok(out)
    }

    /// `ActivityManager.getRunningTasks`: the highest first.
    pub fn running_tasks(&self, env: &Env, most: i32) -> Result<Ref, Thrown> {
        let (own, home) = (self.own_task(), self.home_task(env)?);
        let is_home_up = home.as_ref().is_some_and(|home| home.members[0].is_seen);
        let order = if is_home_up { [home, own] } else { [own, home] };
        let tasks = order.into_iter().flatten().take(usize::try_from(most).unwrap_or(0));
        java::list(env, tasks, |task| self.describe(env, RUNNING, &task))
    }

    /// `ActivityManager.getRecentTasks`, which leaves the home screen out.
    pub fn recent_tasks(&self, env: &Env, most: i32) -> Result<Ref, Thrown> {
        let own = self.own_task().filter(|_| most > 0);
        java::slice(env, java::list(env, own, |task| self.describe(env, RECENT, &task))?)
    }

    /// `ActivityManager.getAppTasks`.
    pub fn app_tasks(self: &Arc<Self>, env: &Env) -> Result<Ref, Thrown> {
        java::list(env, self.own_task(), |_| {
            let known = env.vm().extension::<AppTask>();
            if let Some(task) = known.0.get() {
                return Ok(task.get(env));
            }
            let made = app_task(env, self.clone())?;
            Ok(known.0.get_or_init(|| env.global(made)).get(env))
        })
    }

    /// Ends all activities of the app.
    fn finish_task(&self, env: &Env) -> Result<(), Thrown> {
        let own: Vec<u64> = {
            let records = self.records.lock();
            let own = records.list.iter().rev().filter(|r| !r.finishing && r.class != crate::system::HOME);
            own.map(|r| r.id).collect()
        };
        for id in own {
            self.finish_id(env, id, RESULT_CANCELED, None, false)?;
        }
        self.settle(env)
    }
}

/// The name of the task for the system. Nobody can do anything with it, but a description without it goes to no other process.
#[derive(Default)]
struct Token(OnceLock<Global>);

fn task_token(env: &Env) -> Result<Ref, Thrown> {
    const INTERFACE: &str = "android/window/IWindowContainerToken";
    let known = env.vm().extension::<Token>();
    if let Some(token) = known.0.get() {
        return Ok(token.get(env));
    }
    let binder = crate::services::object(env, "com/android/internal/service/task_token", INTERFACE, ());
    let binder = publish(env, binder.otherwise(java::empty).build(env)?, INTERFACE)?;
    let types = "(Landroid/window/IWindowContainerToken;)V";
    let token = env.global(env.new_object("android/window/WindowContainerToken", types, (binder,))?);
    Ok(known.0.get_or_init(|| token).get(env))
}

fn app_task(env: &Env, stack: Arc<Stack>) -> Result<Ref, Thrown> {
    type S = Arc<Stack>;
    let service = crate::services::object(env, "com/android/internal/service/app_task", APP_TASK, stack)
        .method("getTaskInfo", |stack: &S, env: &Env| match stack.own_task() {
            Some(task) => stack.describe(env, RECENT, &task),
            None => Err(env.throw_argument("Unable to find task ID 1")),
        })
        .method("finishAndRemoveTask", |stack: &S, env: &Env| stack.finish_task(env))
        .method("moveToFront", |stack: &S, env: &Env| stack.leave_home(env))
        // No list of recent apps shows it.
        .method("setExcludeFromRecents", |_: &S, _: &Env, _: bool| {})
        .method(
            "startActivity",
            |_: &S,
             env: &Env,
             _thread: Ref,
             _package: Ref,
             _feature: Ref,
             intent: Ref,
             mime: Option<String>| {
                open(env, intent, mime, StartOptions { request_code: -1, ..StartOptions::default() })
            },
        );
    publish(env, service.otherwise(java::empty).build(env)?, APP_TASK)
}
