//! The task of the app: how it opens, and how it comes to the front again.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};

use super::{
    FLAG_CLEAR_TASK, FLAG_CLEAR_TOP, FLAG_NEW_TASK, FLAG_SINGLE_TOP, LAUNCH_SINGLE_TOP, RESULT_CANCELED,
    Record, Records, START_DELIVERED_TO_TOP, Stack, StartOptions,
};
use crate::java;
use crate::services::activity::broadcasts;
use crate::services::package::info;
use crate::services::shortcut;
use crate::system;

/// `Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED`: a person opens the app, from its icon or from a notification.
const FLAG_RESET_TASK: i32 = 0x0020_0000;
/// `Intent.FLAG_ACTIVITY_MULTIPLE_TASK` and `FLAG_ACTIVITY_NEW_DOCUMENT`.
const FLAGS_ONE_MORE_TASK: i32 = 0x0800_0000 | 0x0008_0000;
/// A result of `startActivity`.
const START_TASK_TO_FRONT: i32 = 2;
/// `ActivityInfo.LAUNCH_SINGLE_INSTANCE`: an activity that has a task of its own.
const LAUNCH_SINGLE_INSTANCE: i32 = 3;
/// `ActivityInfo.FLAG_FINISH_ON_TASK_LAUNCH` and `FLAG_CLEAR_TASK_ON_LAUNCH`.
const FINISH_ON_LAUNCH: i32 = 0x2;
const CLEAR_ON_LAUNCH: i32 = 0x4;

/// The start that made the task. The task keeps it when that activity has ended, as those of splash screens do.
#[derive(Clone)]
pub(super) struct Origin {
    class: String,
    intent: Arc<Global>,
    /// `ActivityInfo`.
    info: Arc<Global>,
}

impl Record {
    /// If this is an activity of the app, not a screen of the system.
    fn is_own(&self) -> bool {
        self.package != system::PACKAGE
    }
}

impl Records {
    /// Remembers what the task began with. `new` is not in the list yet.
    pub(super) fn note_origin(&mut self, new: &Record, flags: i32) {
        // An activity that ends still leads to the next one of its task, but nobody can come back to it.
        let joins = |r: &Record| r.is_own() && (!r.finishing || flags & FLAG_NEW_TASK == 0);
        if new.is_own() && !self.list.iter().any(joins) {
            let (class, intent, info) = (new.class.clone(), new.intent.clone(), new.info.clone());
            self.origin = Some(Origin { class, intent, info });
        }
    }
}

impl Stack {
    /// Opens the first activity of the session.
    pub fn open_main(&self, env: &Env) -> Result<(), Thrown> {
        use bareapk_apk::manifest::ComponentKind::Activity;
        let app = &self.session.app;
        if self.session.is_update {
            let broadcasts = broadcasts::broadcasts(env);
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
        env.call::<Ref>(
            intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            (FLAG_NEW_TASK | FLAG_RESET_TASK,),
        )?;
        let info = info::component(env, &self.session.app, component, 0)?;
        self.start(env, intent, info, StartOptions { request_code: -1, ..StartOptions::default() })?;
        Ok(())
    }

    /// A start with `FLAG_ACTIVITY_NEW_TASK` while the app has activities. When it asks for the app as a whole, the task only
    /// comes to the front, whatever it shows now. Gives None when the start makes an activity.
    pub(super) fn reopen(
        &self,
        env: &Env,
        intent: Ref,
        info: Ref,
        class: &str,
        flags: i32,
    ) -> Result<Option<i32>, Thrown> {
        let others = FLAGS_ONE_MORE_TASK | FLAG_CLEAR_TASK | FLAG_CLEAR_TOP;
        if flags & FLAG_NEW_TASK == 0
            || flags & others != 0
            || env.field::<i32>(info, "documentLaunchMode")? != 0
        {
            return Ok(None);
        }
        let alone = self.alone(env)?;
        let (origin, top, is_top) = {
            let records = self.records.lock();
            let top =
                records.list.iter().rev().find(|r| r.is_own() && !r.finishing && !alone.contains(&r.id));
            let (Some(origin), Some(top)) = (records.origin.clone(), top) else { return Ok(None) };
            (origin, top.id, top.class == class)
        };
        let affinity = |info: Ref| java::text_field(env, info, "taskAffinity");
        if affinity(info)? != affinity(origin.info.get(env))? {
            return Ok(None);
        }
        let is_reset = flags & FLAG_RESET_TASK != 0;
        let single_top =
            flags & FLAG_SINGLE_TOP != 0 || env.field::<i32>(info, "launchMode")? == LAUNCH_SINGLE_TOP;
        let mut result = START_TASK_TO_FRONT;
        if origin.class == class && is_top && single_top {
            self.new_intent(env, top, intent)?;
            result = START_DELIVERED_TO_TOP;
        } else if origin.class != class && !is_reset
            || origin.class == class && !origin.is_like(env, intent)?
        {
            return Ok(None);
        }
        if is_reset {
            self.reset_task(env, env.field::<i32>(info, "flags")? & CLEAR_ON_LAUNCH != 0, &alone)?;
        }
        self.lower(&alone);
        self.leave_home(env)?;
        self.settle(env)?;
        Ok(Some(result))
    }

    /// Activities of the app with a task of their own, such as a clock that shows while the phone rests. The icon of the app does
    /// not lead to them.
    fn alone(&self, env: &Env) -> Result<Vec<u64>, Thrown> {
        let others: Vec<(u64, Arc<Global>)> = {
            let records = self.records.lock();
            let Some(origin) = &records.origin else { return Ok(Vec::new()) };
            let others = records.list.iter().filter(|r| r.is_own() && r.class != origin.class);
            others.map(|r| (r.id, r.info.clone())).collect()
        };
        let mut alone = Vec::new();
        for (id, info) in others {
            if env.field::<i32>(info.get(env), "launchMode")? == LAUNCH_SINGLE_INSTANCE {
                alone.push(id);
            }
        }
        Ok(alone)
    }

    /// Puts these activities below all others of the app.
    fn lower(&self, alone: &[u64]) {
        let mut records = self.records.lock();
        let Some(first) = records.list.iter().position(Record::is_own) else { return };
        // A stable order: those that are alone come first, and nothing else moves.
        records.list[first..].sort_by_key(|r| !alone.contains(&r.id));
    }

    /// Ends the activities that do not stay when a person opens the app again: all but the first one, or those that say so.
    fn reset_task(&self, env: &Env, all: bool, alone: &[u64]) -> Result<(), Thrown> {
        let above: Vec<(u64, Arc<Global>)> = {
            let records = self.records.lock();
            let own =
                records.list.iter().filter(|r| r.is_own() && !r.finishing && !alone.contains(&r.id));
            own.skip(1).map(|r| (r.id, r.info.clone())).collect()
        };
        for (id, info) in above.into_iter().rev() {
            if all || env.field::<i32>(info.get(env), "flags")? & FINISH_ON_LAUNCH != 0 {
                self.finish_id(env, id, RESULT_CANCELED, None, false)?;
            }
        }
        Ok(())
    }

    /// Shows the activities of the app again when the home screen of the system is over them. The screens that a person opened
    /// from there go with it.
    pub fn leave_home(&self, env: &Env) -> Result<(), Thrown> {
        let over: Vec<u64> = {
            let records = self.records.lock();
            let open: Vec<&Record> = records.list.iter().filter(|r| !r.finishing).collect();
            let below = open.iter().rposition(|r| r.is_own()).map_or(1, |at| at + 1);
            let home = open.iter().skip(below).position(|r| r.class == system::HOME);
            home.map(|at| open[below + at..].iter().rev().map(|r| r.id).collect()).unwrap_or_default()
        };
        if over.is_empty() {
            return Ok(());
        }
        over.into_iter().try_for_each(|id| self.finish_id(env, id, RESULT_CANCELED, None, false))?;
        self.settle(env)
    }
}

impl Origin {
    /// If an intent asks for the same as the first one, whatever else it carries.
    fn is_like(&self, env: &Env, intent: Ref) -> Result<bool, Thrown> {
        let first = self.intent.get(env);
        let copy = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        // The class is the same, but one of the two may not name it.
        for (field, set, types) in [
            ("mComponent", "setComponent", "(Landroid/content/ComponentName;)Landroid/content/Intent;"),
            ("mPackage", "setPackage", "(Ljava/lang/String;)Landroid/content/Intent;"),
        ] {
            env.call::<Ref>(copy, set, types, (env.field::<Ref>(first, field)?,))?;
        }
        env.call(copy, "filterEquals", "(Landroid/content/Intent;)Z", (first,))
    }
}
