//! `IActivityTaskManager` starts activities, and `IActivityClientController` hears what they did.

use std::sync::Arc;

use bareapk_apk::manifest::ComponentKind;
use bareapk_control::Event;
use bareapk_vm::{Env, Ref, Thrown};

use super::broadcasts::needs_exported;
use super::pending::{Sending, senders};
use super::stack::{Stack, StartOptions, TASK, ask_to_open};
use super::{open_url, sleep, stack};
use crate::java;
use crate::services::Context;
use crate::services::needs::as_system;
use crate::services::package::info;
use crate::services::package::others::{self, Opens};
use crate::services::window;
use crate::session::{Session, app_user, session};
use crate::system::{browser, permissions};

/// Results of `startActivity`.
const NOT_RESOLVED: i32 = -91;
const SUCCESS: i32 = 0;
/// `ActivityTaskManager.INVALID_TASK_ID`.
const INVALID_TASK: i32 = -1;
/// `thumbnail_width` and `thumbnail_height` of the platform, in dp.
const THUMBNAIL: i32 = 192;

struct Tasks {
    controller: bareapk_vm::Global,
}

impl Tasks {
    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn start(
        &self,
        env: &Env,
        _thread: Ref,
        _package: Option<String>,
        _feature: Option<String>,
        intent: Ref,
        mime: Option<String>,
        result_to: Ref,
        result_who: Option<String>,
        request_code: i32,
    ) -> Result<i32, Thrown> {
        open(env, intent, mime, StartOptions { result_to, result_who, request_code })
    }

    /// `Activity.startIntentSenderForResult`.
    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn start_sender(
        &self,
        env: &Env,
        _thread: Ref,
        sender: Ref,
        _allowed: Ref,
        extra: Ref,
        mime: Option<String>,
        result_to: Ref,
        result_who: Option<String>,
        request_code: i32,
        mask: i32,
        values: i32,
    ) -> Result<i32, Thrown> {
        let options = StartOptions { result_to, result_who, request_code };
        let sending = Sending { code: 0, extra, mime, finished: Ref::NULL, flags: (mask, values), options };
        senders(env).send_for(env, sender, sending)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn start_all(
        &self,
        env: &Env,
        _thread: Ref,
        _package: Option<String>,
        _feature: Option<String>,
        intents: Ref,
        _types: Ref,
        result_to: Ref,
    ) -> Result<i32, Thrown> {
        open_all(env, intents, result_to)
    }

    fn device_info(&self, env: &Env) -> Result<Ref, Thrown> {
        let out = env.new_object("android/content/pm/ConfigurationInfo", "()V", ())?;
        env.set_field(out, "reqTouchScreen", 3)?;
        env.set_field(out, "reqKeyboardType", 1)?;
        env.set_field(out, "reqNavigation", 1)?;
        let version = crate::phone::graphics::version(&crate::session::session(env).device);
        env.set_field(out, "reqGlEsVersion", version as i32)?;
        Ok(out)
    }

    /// `ActivityManager.moveTaskToFront`. The app has one task.
    fn to_front(
        &self,
        env: &Env,
        _thread: Ref,
        _package: Option<String>,
        _task: i32,
        _flags: i32,
        _options: Ref,
    ) -> Result<(), Thrown> {
        stack(env).leave_home(env)
    }
}

/// `Activity.RESULT_OK` and `RESULT_CANCELED`.
const RESULT_OK: i32 = -1;
const RESULT_CANCELED: i32 = 0;

/// Answers a request for permissions at once if there is nothing left to ask a person. Gives false if there is.
fn answer_request(env: &Env, intent: Ref, options: &StartOptions) -> Result<bool, Thrown> {
    let (all, open) = permissions::open_questions(env, intent)?;
    if !open.is_empty() {
        return Ok(false);
    }
    let data = permissions::result(env, &all)?;
    let (to, who) = (options.result_to, options.result_who.clone());
    stack(env).add_result(env, to, who, options.request_code, RESULT_OK, data)?;
    Ok(true)
}

/// Refuses a screen of the system to an app without the permission for it.
fn check_permission(env: &Env, intent: Ref, activity: Ref) -> Result<(), Thrown> {
    if java::text_field(env, activity, "packageName")?.as_deref() != Some(crate::system::PACKAGE) {
        return Ok(());
    }
    let session = crate::session::session(env);
    let Some(wanted) = java::text_field(env, activity, "permission")?.filter(|p| !session.may(p)) else {
        return Ok(());
    };
    // The device opens its screens itself, too, and names them.
    if !env.field::<Ref>(intent, "mComponent")?.is_null() {
        return Ok(());
    }
    let (os, intent) = (env.vm().os(), java::string(env, intent)?.unwrap_or_default());
    let (pid, uid) = (os.getpid(), app_user(env));
    let text = format!("Permission Denial: starting {intent} from pid={pid}, uid={uid} requires {wanted}");
    Err(env.throw("java/lang/SecurityException", &text))
}

/// Starts an activity of the app, or lets the host open an address. Gives a result of `startActivity`.
pub(crate) fn open(
    env: &Env,
    intent: Ref,
    mime: Option<String>,
    options: StartOptions,
) -> Result<i32, Thrown> {
    if crate::session::session(env).other().is_some() {
        return ask_to_open(env, intent, mime.as_deref(), &options);
    }
    let is_request = java::text_field(env, intent, "mAction")?.as_deref() == Some(crate::system::ASK);
    if is_request && answer_request(env, intent, &options)? {
        return Ok(SUCCESS);
    }
    let packages = crate::services::find(env, "package")?;
    let text = "(Landroid/content/Intent;Ljava/lang/String;JI)Landroid/content/pm/ResolveInfo;";
    let own = (intent, java::text(env, mime.as_deref())?, info::get::META_DATA, 0);
    let found: Ref = as_system(|| env.call(packages, "resolveIntent", text, own))?;
    let activity: Ref = if found.is_null() {
        match others::open(env, intent, mime.as_deref())? {
            Opens::Nothing => return Ok(NOT_RESOLVED),
            Opens::Screen(screen) => screen,
            Opens::Nobody => {
                if options.request_code >= 0 {
                    let (to, who) = (options.result_to, options.result_who);
                    stack(env).add_result(env, to, who, options.request_code, RESULT_CANCELED, Ref::NULL)?;
                }
                return Ok(SUCCESS);
            }
        }
    } else {
        env.field(found, "activityInfo")?
    };
    let is_open = java::text_field(env, intent, "mPackage")?.is_none()
        && env.field::<Ref>(intent, "mComponent")?.is_null();
    if is_open && !env.field::<bool>(activity, "exported")? && needs_exported(&crate::session::session(env)) {
        return Ok(NOT_RESOLVED);
    }
    check_permission(env, intent, activity)?;
    // The host has the browser, so no screen of the app is above the one that opens it.
    if java::text_field(env, activity, "name")?.as_deref() == Some(browser::CLASS)
        && let Some(url) = browser::address(env, intent)?
    {
        return open_url(env, url).map(|()| SUCCESS);
    }
    stack(env).start(env, intent, activity, options)
}

/// Starts the activities of an array of intents. The last one is in front, the others are what the back key leads to.
pub(crate) fn open_all(env: &Env, intents: Ref, result_to: Ref) -> Result<i32, Thrown> {
    stack(env).together(env, || {
        let mut result = SUCCESS;
        for intent in env.elements::<Ref>(intents)?.iter() {
            result = open(env, intent, None, StartOptions { result_to, result_who: None, request_code: -1 })?;
        }
        Ok(result)
    })
}

pub(crate) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let controller = make_controller(env, context.session)?;
    stack(env).set_controller(env, controller);
    let value = Tasks { controller: env.global(controller) };
    context
        .service(value)
        .method("startActivity", Tasks::start)
        .method("startActivityAsUser", Tasks::start)
        .method("startActivities", Tasks::start_all)
        .method("startActivityIntentSender", Tasks::start_sender)
        .method("getActivityClientController", |t: &Tasks, env: &Env| t.controller.get(env))
        .method("getDeviceConfigurationInfo", Tasks::device_info)
        .method("getLockTaskModeState", |_: &Tasks, _: &Env| 0)
        .method("isInLockTaskMode", |_: &Tasks, _: &Env| false)
        .method("moveTaskToFront", Tasks::to_front)
        .method("getTasks", |_: &Tasks, env: &Env, most: i32| stack(env).running_tasks(env, most))
        .method("getRecentTasks", |_: &Tasks, env: &Env, most: i32| stack(env).recent_tasks(env, most))
        // The device has one display, and each activity may be on it.
        .method("isActivityStartAllowedOnDisplay", |_: &Tasks, _: &Env, display: i32| display == 0)
        .method("getAppTaskThumbnailSize", |_: &Tasks, env: &Env| {
            let side = (THUMBNAIL * session(env).device.state().display.density as i32 + 80) / 160;
            env.new_object("android/graphics/Point", "(II)V", (side, side))
        })
        // There is no list of tasks without an activity, so none is added.
        .method("addAppTask", |_: &Tasks, _: &Env| INVALID_TASK)
        .method("getAppTasks", |_: &Tasks, env: &Env| stack(env).app_tasks(env))
        .build(env)
}

struct Controller {
    session: Arc<Session>,
    stack: Arc<Stack>,
}

impl Controller {
    fn caller(&self, env: &Env, token: Ref) -> Result<Ref, Thrown> {
        let Some(class) = self.stack.caller_of(env, token) else { return Ok(Ref::NULL) };
        let (package, class) = (env.new_string(self.session.app.package())?, env.new_string(&class)?);
        env.new_object(
            "android/content/ComponentName",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            (package, class),
        )
    }

    fn caller_package(&self, env: &Env, token: Ref) -> Option<String> {
        self.stack.caller_of(env, token).map(|_| self.session.app.package().to_owned())
    }

    fn finish(&self, env: &Env, token: Ref, code: i32, data: Ref, _task: i32) -> Result<bool, Thrown> {
        self.stack.finish(env, token, code, data)
    }

    /// Back on the first screen puts the app behind the others. Without a window there is nothing behind it to come back
    /// from, and who controls the device from outside needs the home screen, so the stack decides.
    fn back(&self, env: &Env, token: Ref, callback: Ref) -> Result<(), Thrown> {
        if self.to_background(env, token, false) {
            return Ok(());
        }
        self.stack.back(env, token, callback)
    }

    /// False when the app has to stay where it is.
    fn to_background(&self, env: &Env, token: Ref, also_not_first: bool) -> bool {
        let hides = self.session.options.window && !self.session.has_tests() && !self.session.is_controlled();
        let goes = hides && (also_not_first || self.stack.is_root(env, token));
        if goes {
            self.session.host.event(Event::Background);
        }
        goes
    }

    fn up(
        &self,
        env: &Env,
        token: Ref,
        intent: Ref,
        _mime: Ref,
        code: i32,
        data: Ref,
    ) -> Result<bool, Thrown> {
        self.stack.finish(env, token, code, data)?;
        let component: Ref = env.field(intent, "mComponent")?;
        let Some((_, class)) = crate::services::package::component_name(env, component)? else {
            return Ok(false);
        };
        let Some(parent) = self.session.app.component(ComponentKind::Activity, &class) else {
            return Ok(false);
        };
        let info = info::component(env, &self.session.app, parent, info::get::META_DATA)?;
        // The parent comes to the front, and everything above it goes.
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (0x0400_0000,))?;
        self.stack.start(env, intent, info, StartOptions { request_code: -1, ..StartOptions::default() })?;
        Ok(true)
    }
}

fn make_controller(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    type C = Controller;
    const INTERFACE: &str = "android/app/IActivityClientController";
    let value = C { session: session.clone(), stack: stack(env) };
    let service =
        crate::services::object(env, "com/android/internal/service/activity_client", INTERFACE, value)
            .method("activityIdle", |c: &C, env: &Env, token: Ref| c.stack.idle(env, token))
            .method("activityResumed", |c: &C, env: &Env, token: Ref| c.stack.resumed(env, token))
            .method("activityTopResumedStateLost", |_: &C, _: &Env| {})
            .method("activityPaused", |c: &C, env: &Env, token: Ref| c.stack.paused(env, token))
            .method("activityStopped", |c: &C, env: &Env, token: Ref, saved: Ref| {
                c.stack.stopped(env, token, saved)
            })
            .method("activityDestroyed", |c: &C, env: &Env, token: Ref| c.stack.destroyed(env, token))
            // No window of an app goes into a corner here. An app hears the same on a phone whose owner does not let it do that.
            .method("enterPictureInPictureMode", |_: &C, _: &Env| false)
            .method("setPictureInPictureParams", |_: &C, _: &Env| {})
            // The app makes one of its activities again by itself.
            .method("activityLocalRelaunch", |_: &C, env: &Env, token: Ref| {
                if let Some(windows) = window::windows_of(env.vm()) {
                    windows.hold(env, token);
                }
            })
            .method("activityRelaunched", |_: &C, env: &Env, token: Ref| match window::windows_of(env.vm()) {
                Some(windows) => windows.release(env, token),
                None => Ok(()),
            })
            .method("finishActivity", C::finish)
            .method("finishActivityAffinity", |c: &C, env: &Env, token: Ref| {
                c.stack.finish_affinity(env, token)
            })
            .method("onBackPressed", C::back)
            .method("navigateUpTo", C::up)
            .method("shouldUpRecreateTask", |_: &C, _: &Env, _: Ref| false)
            .method("isTopOfTask", |c: &C, env: &Env, token: Ref| c.stack.is_top(env, token))
            .method("willActivityBeVisible", |c: &C, env: &Env, token: Ref| {
                c.stack.class_of(env, token).is_some()
            })
            .method(
                "getTaskForActivity",
                |c: &C, env: &Env, token: Ref, only_root: bool| {
                    if !only_root || c.stack.is_root(env, token) { TASK } else { -1 }
                },
            )
            .method("getTaskConfiguration", |c: &C, env: &Env| c.session.device.configuration(env))
            .method("getDisplayId", |_: &C, _: &Env, _: Ref| 0)
            .method("getCallingActivity", C::caller)
            .method("getCallingPackage", C::caller_package)
            .method("getLaunchedFromUid", |_: &C, env: &Env, _: Ref| app_user(env) as i32)
            .method("getLaunchedFromPackage", |c: &C, _: &Env, _: Ref| c.session.app.package().to_owned())
            .method("setRequestedOrientation", |c: &C, env: &Env, token: Ref, orientation: i32| {
                c.stack.set_orientation(env, token, orientation)
            })
            .method("reportSizeConfigurations", |c: &C, env: &Env, token: Ref, sizes: Ref| {
                c.stack.set_sizes(env, token, sizes)
            })
            .method("getRequestedOrientation", |c: &C, env: &Env, token: Ref| c.stack.orientation(env, token))
            .method("convertToTranslucent", |c: &C, env: &Env, token: Ref| {
                c.stack.set_translucent(env, token, true) == Some(false)
            })
            .method("convertFromTranslucent", |c: &C, env: &Env, token: Ref| {
                c.stack.set_translucent(env, token, false) == Some(true)
            })
            .method("isImmersive", |_: &C, _: &Env, _: Ref| false)
            // Without a lock screen a device answers that there is nothing to leave.
            .method("dismissKeyguard", |_: &C, env: &Env, _: Ref, callback: Ref| {
                if callback.is_null() { Ok(()) } else { env.call(callback, "onDismissError", "()V", ()) }
            })
            .method("moveActivityTaskToBack", |c: &C, env: &Env, token: Ref, also_not_first: bool| {
                if !also_not_first && !c.stack.is_root(env, token) {
                    return Ok::<_, Thrown>(false);
                }
                if !c.to_background(env, token, also_not_first) {
                    c.stack.open_home(env)?;
                }
                Ok(true)
            })
            .method(
                "setTurnScreenOn",
                |_: &C, env: &Env, _: Ref, on: bool| {
                    if on { sleep::wake(env, false) } else { Ok(()) }
                },
            )
            // These change nothing on a device with one app and without a list of recent tasks.
            .method("setTaskDescription", |_: &C, env: &Env, _token: Ref, look: Ref| {
                super::stack::describe_task(env, look);
            })
            .method("reportActivityFullyDrawn", |_: &C, _: &Env, _: Ref| {})
            .method("overridePendingTransition", |_: &C, _: &Env, _: Ref| {})
            .method("setRecentsScreenshotEnabled", |_: &C, _: &Env, _: Ref| {})
            .method("overrideActivityTransition", |_: &C, _: &Env, _: Ref| {})
            .method("setShowWhenLocked", |_: &C, _: &Env, _: Ref| {})
            .build(env)?;
    crate::services::publish(env, service, INTERFACE)
}
