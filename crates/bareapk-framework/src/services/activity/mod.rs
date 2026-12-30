//! `IActivityManager`: the process of the app, its providers, and what crosses between its parts.

mod compat;
pub(crate) mod stack;
pub(crate) mod tasks;

use std::sync::Arc;

use bareapk_control::{Event, ExitReason};
use bareapk_vm::{Env, Ref, Service, Thrown, Vm};

use super::Context;
use super::package::{info, providers_of};
use super::provider;
use crate::java;
use crate::session::Session;
use stack::Stack;

pub(crate) use compat::disabled as disabled_changes;

/// `ActivityThread.H.BIND_APPLICATION`.
const BIND_APPLICATION: i32 = 110;
/// `RunningAppProcessInfo.IMPORTANCE_FOREGROUND`.
const IMPORTANCE_FOREGROUND: i32 = 100;
const GRANTED: i32 = 0;
const DENIED: i32 = -1;

/// The activities of a runtime.
#[derive(Default)]
struct Slot(std::sync::OnceLock<Arc<Stack>>);

pub(crate) fn stack(env: &Env) -> Arc<Stack> {
    let slot = env.vm().extension::<Slot>();
    slot.0.get_or_init(|| Arc::new(Stack::new(crate::session::session(env)))).clone()
}

/// The class of the activity that the user sees.
pub(crate) fn visible(vm: &Vm) -> Option<String> {
    vm.extension::<Slot>().0.get().and_then(|s| s.visible_class())
}

struct ActivityManager {
    session: Arc<Session>,
    stack: Arc<Stack>,
}

impl ActivityManager {
    /// The app process is ready. It is told what it is, and then its first activity opens.
    fn attach(&self, env: &Env, thread: Ref, _start: i64) -> Result<(), Thrown> {
        self.stack.set_thread(env, thread);
        let data = env.new_object("android/app/ActivityThread$AppBindData", "()V", ())?;
        self.fill_bind_data(env, data)?;
        let text = "()Landroid/app/ActivityThread;";
        let activity_thread: Ref =
            env.call_static("android/app/ActivityThread", "currentActivityThread", text, ())?;
        let settings = self.core_settings(env)?;
        env.set_field(activity_thread, "mCoreSettings", settings)?;
        env.call(activity_thread, "sendMessage", "(ILjava/lang/Object;)V", (BIND_APPLICATION, data))
    }

    fn fill_bind_data(&self, env: &Env, data: Ref) -> Result<(), Thrown> {
        let app = &self.session.app;
        let process = &app.manifest.application.process;
        java::set_text(env, data, "processName", Some(process))?;
        env.set_field(data, "appInfo", info::application(env, &self.session, 0)?)?;
        // As the platform asks for them: with everything that the app may read about its providers.
        let flags = info::get::META_DATA | info::get::URI_PATTERNS;
        env.set_field(data, "providers", providers_of(env, &self.session, Some(process), flags)?)?;
        env.set_field(data, "config", self.session.device.configuration(env)?)?;
        let compat = "android/content/res/CompatibilityInfo";
        env.set_field(data, "compatInfo", env.static_field::<Ref>(compat, "DEFAULT_COMPATIBILITY_INFO")?)?;
        java::set_text(env, data, "buildSerial", Some("unknown"))?;
        let changes = compat::disabled(&self.session);
        env.set_field(data, "disabledCompatChanges", env.new_array_from(&changes)?)?;
        let os = env.vm().os();
        let millis = |clock| os.clock_gettime(clock).unwrap_or_default() / 1_000_000;
        // Names that some versions of the platform do not have.
        env.ignore(env.set_field(data, "startRequestedElapsedTime", millis(bareapk_os::abi::CLOCK_BOOTTIME)));
        env.ignore(env.set_field(data, "startRequestedUptime", millis(bareapk_os::abi::CLOCK_MONOTONIC)));
        Ok(())
    }

    /// Settings that the framework reads so often that each process has a copy.
    fn core_settings(&self, env: &Env) -> Result<Ref, Thrown> {
        env.new_object("android/os/Bundle", "()V", ())
    }

    fn finish_attach(&self, env: &Env, _start: i64) -> Result<(), Thrown> {
        self.stack.open_main(env)
    }

    fn content_provider(
        &self,
        env: &Env,
        _thread: Ref,
        _package: Option<String>,
        name: Option<String>,
    ) -> Result<Ref, Thrown> {
        provider::holder(env, &self.session, &name.unwrap_or_default())
    }

    fn check_permission(&self, env: &Env, name: Option<String>, _pid: i32, uid: i32) -> i32 {
        let own = uid == env.vm().os().getuid() as i32;
        let has = name.is_some_and(|name| self.session.app.has_permission(&name));
        // The system may do everything.
        if uid == 0 || uid == 1000 || own && has { GRANTED } else { DENIED }
    }

    fn crash(&self, env: &Env, _app: Ref, crash: Ref) -> Result<(), Thrown> {
        let trace = java::text_field(env, crash, "stackTrace")?.unwrap_or_default();
        self.session.end(ExitReason::Crashed { trace });
        Ok(())
    }

    fn memory_state(&self, env: &Env, out: Ref) -> Result<(), Thrown> {
        env.set_field(out, "pid", env.vm().os().getpid())?;
        env.set_field(out, "uid", env.vm().os().getuid() as i32)?;
        env.set_field(out, "importance", IMPORTANCE_FOREGROUND)?;
        java::set_text(env, out, "processName", Some(&self.session.app.manifest.application.process))
    }

    fn processes(&self, env: &Env) -> Result<Ref, Thrown> {
        java::list(env, [()], |()| {
            let out = env.new_object("android/app/ActivityManager$RunningAppProcessInfo", "()V", ())?;
            self.memory_state(env, out)?;
            env.set_field(out, "pkgList", env.new_string_array(&[self.session.app.package()])?)?;
            Ok(out)
        })
    }

    fn memory_info(&self, env: &Env, out: Ref) -> Result<(), Thrown> {
        let info = env.vm().os().sysinfo();
        env.set_field(out, "availMem", info.available_ram as i64)?;
        env.set_field(out, "totalMem", info.total_ram as i64)?;
        env.ignore(env.set_field(out, "advertisedMem", info.total_ram as i64));
        env.set_field(out, "threshold", (info.total_ram / 20) as i64)?;
        env.set_field(out, "lowMemory", false)
    }

    fn user(&self, env: &Env) -> Result<Ref, Thrown> {
        super::user::info(env)
    }

    fn empty_slice(&self, env: &Env) -> Result<Ref, Thrown> {
        java::empty_slice(env)
    }

    fn empty_list(&self, env: &Env) -> Result<Ref, Thrown> {
        env.new_object("java/util/ArrayList", "()V", ())
    }

    fn configuration(&self, env: &Env) -> Result<Ref, Thrown> {
        self.session.device.configuration(env)
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type M = ActivityManager;
    let value = M { session: context.session.clone(), stack: stack(env) };
    Service::new(context.class, "android/os/Binder", &[context.interface], value)
        .method("attachApplication", M::attach)
        .method("finishAttachApplication", M::finish_attach)
        .method("getContentProvider", M::content_provider)
        .method("publishContentProviders", |_: &M, _: &Env| {})
        .method("removeContentProvider", |_: &M, _: &Env| {})
        .method("refContentProvider", |_: &M, _: &Env| true)
        .method("checkPermission", M::check_permission)
        .method("handleApplicationCrash", M::crash)
        .method("handleApplicationWtf", |_: &M, _: &Env| false)
        .method("getMyMemoryState", M::memory_state)
        .method("getRunningAppProcesses", M::processes)
        .method("getMemoryInfo", M::memory_info)
        .method("getConfiguration", M::configuration)
        .method("getCurrentUser", M::user)
        .method("getCurrentUserId", |_: &M, _: &Env| 0)
        .method("isUserRunning", |_: &M, _: &Env| true)
        .method("isUserAMonkey", |_: &M, _: &Env| false)
        .method("getProcessesInErrorState", |_: &M, _: &Env| Ref::NULL)
        .method("getHistoricalProcessExitReasons", M::empty_slice)
        .method("getServices", M::empty_list)
        .method("getMemoryTrimLevel", |_: &M, _: &Env| 0)
        .method("isBackgroundRestricted", |_: &M, _: &Env| false)
        .method("setRenderThread", |_: &M, _: &Env| {})
        .method("setProcessImportant", |_: &M, _: &Env| {})
        .method("getLaunchedFromUid", |_: &M, env: &Env| env.vm().os().getuid() as i32)
        .method("getLaunchedFromPackage", |m: &M, _: &Env| m.session.app.package().to_owned())
        .build(env)
}

/// Tells the host about an address that another program must open.
pub(crate) fn open_url(session: &Session, url: String) {
    session.host.event(Event::OpenUrl { url });
}
