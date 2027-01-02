//! `IActivityManager`: the process of the app, its providers, and what crosses between its parts.

pub(crate) mod apart;
pub(crate) mod boot;
pub(crate) mod broadcasts;
mod compat;
mod far;
pub(crate) mod loading;
pub(crate) mod pending;
pub(crate) mod providers;
mod restart;
pub(crate) mod services;
pub(crate) mod sleep;
pub(crate) mod stack;
pub(crate) mod stop;
pub(crate) mod tasks;

use std::sync::Arc;

use bareapk_control::{Event, ExitReason};
use bareapk_shell::User;
use bareapk_vm::{Env, Ref, Thrown, Vm};

use super::Context;
use super::accessibility;
use super::app_ops::app_ops;
use super::camera_extensions;
use super::package::{info, platform, providers_of};
use super::{at_first, notification, provider};
use crate::instrument;
use crate::java;
use crate::natives::os::{binder, debug, looper};
use crate::natives::text;
use crate::session::{Session, app_user, shell_may};
use crate::timeline::Part;
use broadcasts::{Outcome, broadcasts};
use pending::{Wanted, senders};
use services::{Ask, services};
use stack::Stack;

pub(crate) use compat::read_disabled;
pub(crate) use far::{lost, take_bind, take_unbind};
pub(crate) use loading::{running, running_here};
pub(crate) use restart::{Left, ended, left, take_again};
pub(crate) use services::{switched_off, switched_off_elsewhere};
pub(crate) use stack::{asked_to_open, is_any_fragile};

/// `ActivityThread.H.BIND_APPLICATION`.
const BIND_APPLICATION: i32 = 110;
/// `RunningAppProcessInfo.IMPORTANCE_FOREGROUND`.
const IMPORTANCE_FOREGROUND: i32 = 100;
const IMPORTANCE_FOREGROUND_SERVICE: i32 = 125;
pub(crate) const IMPORTANCE_SERVICE: i32 = 300;
pub(crate) const IMPORTANCE_CACHED: i32 = 400;
const GRANTED: i32 = 0;
const DENIED: i32 = -1;

/// The activities of a runtime.
#[derive(Default)]
struct Slot(std::sync::OnceLock<Arc<Stack>>);

pub(crate) fn stack(env: &Env) -> Arc<Stack> {
    let slot = env.vm().extension::<Slot>();
    slot.0.get_or_init(|| Arc::new(Stack::new(crate::session::session(env)))).clone()
}

/// A person touches the app or types, and so comes back from another program.
pub(crate) fn touched(vm: &Vm) {
    let is_away = vm.extension::<Slot>().0.get().is_some_and(|stack| stack.is_away());
    if is_away && let Some(main) = looper::main(vm) {
        main.post(|env| stack(env).come_back(env));
    }
}

/// Does in this process what another one has asked for.
pub(crate) fn start_service(env: &Env, intent: Ref) -> Result<(), Thrown> {
    services(env).start(env, intent, None).map(drop)
}

pub(crate) fn stop_service(env: &Env, intent: Ref) -> Result<(), Thrown> {
    services(env).stop(env, intent, None).map(drop)
}

/// If a person works with an activity of a process now. `first` is the runtime with the stack.
pub(crate) fn is_in_front(first: &Vm, process: &str) -> bool {
    first.extension::<Slot>().0.get().is_some_and(|stack| stack.is_in_front(process))
}

/// If an activity of the process with a number is in front, or comes there as soon as the process is ready.
pub(crate) fn opens_in(first: &Vm, number: u64) -> bool {
    first.extension::<Slot>().0.get().is_some_and(|stack| stack.opens_in(number))
}

/// If activities of other processes are open.
pub(crate) fn has_others(first: &Vm) -> bool {
    first.extension::<Slot>().0.get().is_some_and(|stack| stack.has_others())
}

/// Makes a package ready in this process, because one of its activities comes next.
pub(crate) fn open_package(env: &Env, package: &str) -> Result<(), Thrown> {
    loading::prepare(env, package)
}

/// How much a process matters.
pub(crate) fn importance(session: &Session, vm: &Vm) -> i32 {
    let Some(own) = session.other() else { return IMPORTANCE_FOREGROUND };
    let is_in_front = |process: &str| session.processes.is_in_front(process);
    match services::in_use(vm) {
        _ if is_in_front(&session.process) => IMPORTANCE_FOREGROUND,
        // It matters as much as the one that holds its service.
        Some(used) if used.holders.iter().any(|holder| is_in_front(holder)) => IMPORTANCE_FOREGROUND,
        Some(used) if used.is_in_foreground => IMPORTANCE_FOREGROUND_SERVICE,
        None if !own.is_beginning() => IMPORTANCE_CACHED,
        _ => IMPORTANCE_SERVICE,
    }
}

/// Whether nobody sees the app now.
pub(crate) fn is_unseen(vm: &Vm) -> bool {
    vm.extension::<Slot>().0.get().is_some_and(|s| s.is_unseen())
}

/// The class of the activity that the user sees.
pub(crate) fn visible(vm: &Vm) -> Option<String> {
    vm.extension::<Slot>().0.get().and_then(|s| s.visible_class())
}

/// Package, class and state of every activity, the highest first.
pub(crate) fn states(vm: &Vm) -> Vec<(String, String, &'static str)> {
    vm.extension::<Slot>().0.get().map(|s| s.states()).unwrap_or_default()
}

/// The process that a phone would start after the present one has ended: that of the highest activity of another process.
pub(crate) fn next_process(vm: &Vm) -> Option<crate::launch::Waiting> {
    vm.extension::<Slot>().0.get()?.next_process()
}

/// If [`next_process`] has no answer, because activities of the app wait for a new first process, with what they have saved.
pub(crate) fn has_kept(vm: &Vm) -> bool {
    vm.extension::<Slot>().0.get().is_some_and(|stack| stack.has_kept())
}

/// Takes these activities, the lowest first.
pub(crate) fn take_kept(vm: &Vm) -> Vec<crate::launch::Open> {
    vm.extension::<Slot>().0.get().map(|stack| stack.take_kept()).unwrap_or_default()
}

struct ActivityManager {
    session: Arc<Session>,
    stack: Arc<Stack>,
}

impl ActivityManager {
    /// The app process is ready. It is told what it is, and then its first activity opens.
    fn attach(&self, env: &Env, thread: Ref, _start: i64) -> Result<(), Thrown> {
        self.session.timeline.end(Part::Attach);
        // What this thread has opened until now belongs to the system.
        env.vm().os().task().set_of_app();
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
        crate::services::effects::start(env, &self.session);
        let process = &self.session.process;
        java::set_text(env, data, "processName", Some(process))?;
        if self.session.is_of_home() {
            if self.session.other().is_none() {
                loading::stop(&self.session, self.session.app.package());
            } else {
                crate::system::prepare_all(env)?;
            }
            env.set_field(data, "appInfo", platform::application(env, crate::system::PACKAGE)?)?;
        } else {
            let first = self.session.first_package();
            loading::begin(env.vm(), first.package());
            env.set_field(data, "appInfo", info::application(env, first, 0)?)?;
            // As the platform asks for them: with everything that the app may read about its providers.
            let flags = info::get::META_DATA | info::get::URI_PATTERNS;
            env.set_field(data, "providers", providers_of(env, first, Some(process), flags)?)?;
        }
        env.set_field(data, "config", self.session.device.configuration(env)?)?;
        let compat = "android/content/res/CompatibilityInfo";
        env.set_field(data, "compatInfo", env.static_field::<Ref>(compat, "DEFAULT_COMPATIBILITY_INFO")?)?;
        java::set_text(env, data, "buildSerial", Some("unknown"))?;
        // Without it the app reads the list of fonts itself, which takes longer than everything else in its start.
        java::set_known(env, data, "mSerializedSystemFontMap", text::system_map(env)?)?;
        let changes = env.new_array_from(self.session.disabled_changes())?;
        env.set_field(data, "disabledCompatChanges", changes)?;
        let os = env.vm().os();
        let millis = |clock| os.clock_gettime(clock).unwrap_or_default() / 1_000_000;
        // Names that some versions of the platform do not have.
        java::set_known(env, data, "startRequestedElapsedTime", millis(bareapk_os::abi::CLOCK_BOOTTIME))?;
        java::set_known(env, data, "startRequestedUptime", millis(bareapk_os::abi::CLOCK_MONOTONIC))?;
        instrument::fill_bind_data(env, &self.session, data)
    }

    /// Settings that the framework reads so often that each process has a copy.
    fn core_settings(&self, env: &Env) -> Result<Ref, Thrown> {
        env.new_object("android/os/Bundle", "()V", ())
    }

    fn finish_attach(&self, env: &Env, _start: i64) -> Result<(), Thrown> {
        self.session.timeline.end(Part::Application);
        if let Some(other) = self.session.other() {
            other.attached(env)?;
            // Also one without activities hears of changes of the device.
            let asked = self.session.processes.ask_first(stack::arrival(env)?);
            return asked.map_err(|why| env.throw_state(&why));
        }
        if self.session.is_stopped && !self.session.opens_beside {
            // Nothing of the app runs before somebody opens it, whatever was on.
            return self.stack.open_home(env);
        }
        let open = std::mem::take(&mut *self.session.open.lock());
        if !open.is_empty() {
            self.stack.open_again(env, open)?;
        } else if self.session.has_tool() {
            self.stack.open_home(env)?;
        } else if !self.session.has_tests() {
            // Tests open what they need themselves.
            self.stack.open_main(env)?;
        }
        // What was on when the device was last used is on again.
        crate::services::widgets::start(env)?;
        accessibility::start(env)?;
        crate::services::listeners::start(env)?;
        crate::services::provider::wait_for_reminders(env, &self.session)?;
        boot::start(env, &self.session);
        Ok(())
    }

    fn content_provider(
        &self,
        env: &Env,
        thread: Ref,
        _package: Option<String>,
        name: Option<String>,
    ) -> Result<Ref, Thrown> {
        let name = name.unwrap_or_default();
        match providers::elsewhere(env, &self.session, thread, &name)? {
            Some(holder) => Ok(holder),
            None => provider::holder(env, &self.session, &name),
        }
    }

    fn check_permission(&self, env: &Env, name: Option<String>, _pid: i32, uid: i32) -> i32 {
        let own = uid == app_user(env) as i32;
        let has = |may: &dyn Fn(&str) -> bool| name.as_deref().is_some_and(may);
        let may = match uid {
            // The system may do everything.
            0 | 1000 => true,
            _ if uid == User::SHELL.uid as i32 => has(&shell_may),
            _ => own && has(&|name| self.session.may(name)),
        };
        if may { GRANTED } else { DENIED }
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn send_broadcast(
        &self,
        env: &Env,
        thread: Ref,
        _feature: Ref,
        intent: Ref,
        mime: Option<String>,
        result_to: Ref,
        code: i32,
        data: Option<String>,
        extras: Ref,
        permissions: Ref,
        excluded: Ref,
        _excluded_packages: Ref,
        _operation: i32,
        options: Ref,
        ordered: bool,
        sticky: bool,
    ) -> Result<i32, Thrown> {
        broadcasts::check_sender(env, &self.session, intent, sticky)?;
        let extras = extras.non_null().map(|e| Arc::new(env.global(e)));
        let outcome = Outcome { code, data, extras };
        let mut permissions = java::strings(env, permissions)?;
        let mut excluded = java::strings(env, excluded)?;
        if !options.is_null() {
            let more = |name: &str| {
                let name = env.new_string(&format!("android:broadcast.{name}"))?;
                let types = "(Ljava/lang/String;)[Ljava/lang/String;";
                java::strings(env, env.call(options, "getStringArray", types, (name,))?)
            };
            permissions.extend(more("requireAllOfPermissions")?);
            excluded.extend(more("requireNoneOfPermissions")?);
        }
        let from = broadcasts::Sender::App;
        let options = broadcasts::Options {
            mime,
            result_to,
            thread,
            outcome,
            ordered,
            sticky,
            permissions,
            excluded,
            from,
        };
        broadcasts(env).send(env, intent, options)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn register_receiver(
        &self,
        env: &Env,
        thread: Ref,
        package: Option<String>,
        _feature: Ref,
        _id: Ref,
        receiver: Ref,
        filter: Ref,
        permission: Option<String>,
        user: i32,
        flags: i32,
    ) -> Result<Ref, Thrown> {
        crate::services::policy::check_user(env, &self.session, user)?;
        let wish = broadcasts::Wish { package, permission, flags };
        broadcasts(env).register(env, (receiver, thread), filter, wish)
    }

    /// If a user has the right to an address because somebody gave it. That an address is the app's own does not count.
    fn check_address(&self, env: &Env, address: Ref, _pid: i32, uid: i32) -> Result<i32, Thrown> {
        let text = java::string(env, address)?.unwrap_or_default();
        let own = app_user(env) as i32;
        Ok(if uid == 0 || uid == own && provider::is_granted(env, &text) { GRANTED } else { DENIED })
    }

    fn check_addresses(&self, env: &Env, all: Ref, pid: i32, uid: i32) -> Result<Ref, Thrown> {
        let mut out = Vec::new();
        java::for_each(env, all, |address| {
            out.push(self.check_address(env, address, pid, uid)?);
            Ok(())
        })?;
        env.new_array_from(&out)
    }

    fn finish_receiver(
        &self,
        env: &Env,
        _who: Ref,
        code: i32,
        data: Option<String>,
        extras: Ref,
        abort: bool,
    ) -> Result<(), Thrown> {
        let extras = extras.non_null().map(|e| Arc::new(env.global(e)));
        broadcasts(env).finished(env, Outcome { code, data, extras }, abort)
    }

    fn start_service(
        &self,
        env: &Env,
        _thread: Ref,
        intent: Ref,
        mime: Option<String>,
    ) -> Result<Ref, Thrown> {
        services(env).start(env, intent, mime.as_deref())
    }

    fn stop_service(
        &self,
        env: &Env,
        _thread: Ref,
        intent: Ref,
        mime: Option<String>,
    ) -> Result<i32, Thrown> {
        services(env).stop(env, intent, mime.as_deref())
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn bind_service(
        &self,
        env: &Env,
        _thread: Ref,
        _token: Ref,
        intent: Ref,
        mime: Option<String>,
        connection: Ref,
        flags: i64,
    ) -> Result<i32, Thrown> {
        if camera_extensions::is_meant(env, intent)? {
            return camera_extensions::connect(env, intent, connection).map(|()| 1);
        }
        services(env).bind(env, intent, connection, &Ask { mime: mime.as_deref(), ..Ask::plain(flags) })
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn bind_instance(
        &self,
        env: &Env,
        _thread: Ref,
        _token: Ref,
        intent: Ref,
        mime: Option<String>,
        connection: Ref,
        flags: i64,
        instance: Option<String>,
    ) -> Result<i32, Thrown> {
        if camera_extensions::is_meant(env, intent)? {
            return camera_extensions::connect(env, intent, connection).map(|()| 1);
        }
        let is_usual = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
        if instance.as_ref().is_some_and(|name| !name.chars().all(is_usual)) {
            return Err(env.throw_argument("Illegal instanceName"));
        }
        if let Some(name) = &instance
            && env.call::<Ref>(intent, "getComponent", "()Landroid/content/ComponentName;", ())?.is_null()
        {
            let text = format!("Can't use custom instance name '{name}' without expicit component in Intent");
            return Err(env.throw_argument(&text));
        }
        let ask = Ask { mime: mime.as_deref(), instance: instance.as_deref(), ..Ask::plain(flags) };
        services(env).bind(env, intent, connection, &ask)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn set_foreground(
        &self,
        env: &Env,
        _name: Ref,
        token: Ref,
        id: i32,
        notification: Ref,
        flags: i32,
        kind: i32,
    ) -> Result<(), Thrown> {
        if token.is_null() && binder::is_from_system(env) {
            return notification::of_other(env, id, notification, flags);
        }
        services(env).set_foreground(env, token, id, notification, flags, kind)
    }

    /// The app begins again as on the day of its installation. As on a phone, that ends its process.
    fn clear_data(&self, env: &Env, package: String) -> Result<bool, Thrown> {
        if package != self.session.app.package() {
            let text = format!("no permission to clear the data of {package}");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        self.session.app.forget_permissions();
        // All threads of the app stop for it, also the one that asks.
        let (session, vm) = (self.session.clone(), env.vm().clone());
        let work = move || {
            if let Err(error) = session.erase(&vm) {
                session.log_error("ActivityManager", &format!("cannot clear the data: {error}"));
            }
        };
        Ok(std::thread::Builder::new().name("clear data".into()).spawn(work).is_ok())
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn intent_sender(
        &self,
        env: &Env,
        kind: i32,
        _package: Ref,
        _feature: Ref,
        to: Ref,
        who: Option<String>,
        request: i32,
        intents: Ref,
        types: Ref,
        flags: i32,
    ) -> Result<Ref, Thrown> {
        senders(env).get(env, &Wanted { kind, to, who, request, intents, types, flags })
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn send_intent_sender(
        &self,
        env: &Env,
        _thread: Ref,
        sender: Ref,
        _token: Ref,
        code: i32,
        intent: Ref,
        mime: Option<String>,
        finished: Ref,
    ) -> Result<i32, Thrown> {
        senders(env).send(env, sender, code, intent, mime, finished)
    }

    fn crash(&self, env: &Env, app: Ref, crash: Ref) -> Result<(), Thrown> {
        if app.is_null() && binder::is_from_shell(env) {
            // A tool has no application. It has told the log, and ends itself.
            return Ok(());
        }
        if instrument::crash(env, &self.session, crash)? {
            return Ok(());
        }
        let trace = java::text_field(env, crash, "stackTrace")?.unwrap_or_default();
        self.session.end(ExitReason::Crashed { trace });
        Ok(())
    }

    fn memory_state(&self, env: &Env, out: Ref) -> Result<(), Thrown> {
        env.set_field(out, "pid", env.vm().os().getpid())?;
        env.set_field(out, "uid", app_user(env) as i32)?;
        env.set_field(out, "importance", importance(&self.session, env.vm()))?;
        java::set_text(env, out, "processName", Some(&self.session.process))
    }

    fn processes(&self, env: &Env) -> Result<Ref, Thrown> {
        let package = self.session.first_package().package();
        java::list(env, env.blocking(|| self.session.processes.known(package)), |process| {
            let out = env.new_object("android/app/ActivityManager$RunningAppProcessInfo", "()V", ())?;
            env.set_field(out, "pid", process.pid)?;
            env.set_field(out, "uid", app_user(env) as i32)?;
            env.set_field(out, "importance", process.importance)?;
            java::set_text(env, out, "processName", Some(&process.name))?;
            env.set_field(out, "pkgList", env.new_string_array(&[package])?)?;
            Ok(out)
        })
    }

    fn memory_info(&self, env: &Env, out: Ref) -> Result<(), Thrown> {
        let info = env.vm().os().sysinfo();
        env.set_field(out, "availMem", info.available_ram as i64)?;
        env.set_field(out, "totalMem", info.total_ram as i64)?;
        java::set_known(env, out, "advertisedMem", info.total_ram as i64)?;
        env.set_field(out, "threshold", (info.total_ram / 20) as i64)?;
        env.set_field(out, "lowMemory", false)
    }

    /// The memory of each process in a list. That of others stays 0, as for every app on a phone.
    fn process_memory(&self, env: &Env, pids: Ref) -> Result<Ref, Thrown> {
        const INFO: &str = "android/os/Debug$MemoryInfo";
        let pids = env.read_array::<i32>(pids)?;
        let out = env.new_object_array(env.find_class(INFO)?, pids.len())?;
        for (at, pid) in pids.into_iter().enumerate() {
            let info = env.new_object(INFO, "()V", ())?;
            debug::memory_info_of(env, pid, info)?;
            env.elements::<Ref>(out)?.set(at, info);
        }
        Ok(out)
    }

    fn user(&self, env: &Env) -> Result<Ref, Thrown> {
        super::user::info(env)
    }

    fn empty_slice(&self, env: &Env) -> Result<Ref, Thrown> {
        java::empty_slice(env)
    }

    fn configuration(&self, env: &Env) -> Result<Ref, Thrown> {
        self.session.device.configuration(env)
    }
}

/// `ActivityManager.PROCESS_STATE_TOP` for the only process of the device, and `PROCESS_STATE_NONEXISTENT`.
fn state_of(is_own: bool) -> i32 {
    if is_own { 2 } else { 20 }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type M = ActivityManager;
    let value = M { session: context.session.clone(), stack: stack(env) };
    context
        .service(value)
        .method("attachApplication", M::attach)
        .method("finishAttachApplication", M::finish_attach)
        .method("getContentProvider", M::content_provider)
        .method("getContentProviderExternal", |m: &M, env: &Env, name: Option<String>| {
            providers::for_tool(env, &m.session, &name.unwrap_or_default())
        })
        .method("publishContentProviders", |_: &M, env: &Env, _: Ref, holders: Ref| {
            providers::publish(env, holders)
        })
        // The next use asks for it again.
        .method("unstableProviderDied", |_: &M, _: &Env| {})
        // A provider stays as long as its process.
        .method("removeContentProvider", |_: &M, _: &Env| {})
        .method("removeContentProviderExternal", |_: &M, _: &Env| {})
        .method("refContentProvider", |_: &M, _: &Env| true)
        // The app asks this when no provider for an address runs yet, and waits many seconds for the answer.
        .method("getMimeTypeFilterAsync", |_: &M, env: &Env, uri: Ref, _: i32, callback: Ref| {
            let out = env.new_object("android/os/Bundle", "()V", ())?;
            let (key, kind) = (env.new_string("result")?, providers::type_of(env, uri)?);
            env.call::<()>(out, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", (key, kind))?;
            env.call::<()>(callback, "sendResult", "(Landroid/os/Bundle;)V", (out,))
        })
        .method("checkPermission", M::check_permission)
        // All addresses that an app can name are its own or were chosen by a person.
        .method("checkUriPermission", M::check_address)
        .method("checkUriPermissions", M::check_addresses)
        .method("grantUriPermission", |_: &M, _: &Env| {})
        .method("revokeUriPermission", |_: &M, _: &Env| {})
        .method("handleApplicationCrash", M::crash)
        .method("handleApplicationWtf", |_: &M, _: &Env| false)
        .method("addInstrumentationResults", |m: &M, env: &Env, _: Ref, results: Ref| {
            instrument::add_results(env, &m.session, results)
        })
        .method("finishInstrumentation", |m: &M, env: &Env, _: Ref, code: i32, results: Ref| {
            instrument::finish(env, &m.session, code, results)
        })
        .method("getMyMemoryState", M::memory_state)
        .method("getUidProcessState", |_: &M, env: &Env, uid: i32| state_of(uid == app_user(env) as i32))
        .method("getPackageProcessState", |m: &M, _: &Env, package: String| {
            state_of(m.session.package(&package).is_some())
        })
        .method("registerUidObserver", |_: &M, _: &Env| {})
        .method("unregisterUidObserver", |_: &M, _: &Env| {})
        .method("getRunningAppProcesses", M::processes)
        .method("getMemoryInfo", M::memory_info)
        .method("getProcessMemoryInfo", M::process_memory)
        // The app is in front, and no other one runs.
        .method("isBackgroundRestricted", |_: &M, env: &Env| app_ops(env).is_restricted(env))
        .method("killBackgroundProcesses", |_: &M, _: &Env| {})
        .method("getConfiguration", M::configuration)
        .method("getCurrentUser", M::user)
        .method("getCurrentUserId", |_: &M, _: &Env| 0)
        .method("isUserRunning", |_: &M, _: &Env| true)
        .method("isUserAMonkey", |_: &M, _: &Env| false)
        .method("getProcessesInErrorState", |_: &M, _: &Env| Ref::NULL)
        .method("getHistoricalProcessExitReasons", M::empty_slice)
        .method("getServices", |m: &M, env: &Env| services(env).infos(env, &m.session.process))
        .method("broadcastIntentWithFeature", M::send_broadcast)
        .method("registerReceiverWithFeature", M::register_receiver)
        .method("unregisterReceiver", |_: &M, env: &Env, receiver: Ref| {
            broadcasts(env).unregister(env, receiver)
        })
        .method("unbroadcastIntent", |m: &M, env: &Env, _thread: Ref, intent: Ref| {
            broadcasts::check_sticky(env, &m.session, "unbroadcastIntent() from")?;
            broadcasts(env).forget_sticky(env, intent)
        })
        .method("finishReceiver", M::finish_receiver)
        .method("startService", M::start_service)
        .method("stopService", M::stop_service)
        .method("stopServiceToken", |_: &M, env: &Env, _: Ref, token: Ref, number: i32| {
            services(env).stop_self(env, token, number)
        })
        .method("bindServiceInstance", M::bind_instance)
        .method("bindService", M::bind_service)
        .method("unbindService", |_: &M, env: &Env, connection: Ref| {
            services(env).unbind(env, connection, None)
        })
        .method("updateServiceGroup", |_: &M, _: &Env| {})
        .method("publishService", |_: &M, env: &Env, token: Ref, intent: Ref, binder: Ref| {
            services(env).publish(env, token, intent, binder)
        })
        .method("unbindFinished", |_: &M, env: &Env, token: Ref, intent: Ref, rebind: bool| {
            services(env).unbound(env, token, intent, rebind)
        })
        .method("peekService", |_: &M, env: &Env, intent: Ref, mime: Option<String>| {
            services(env).peek(env, intent, mime.as_deref())
        })
        .method(
            "serviceDoneExecuting",
            |_: &M, env: &Env, token: Ref, step: i32, number: i32, answer: i32| {
                services(env).done(env, token, step, number, answer);
            },
        )
        .method("setServiceForeground", M::set_foreground)
        .method("getIntentSenderWithFeature", M::intent_sender)
        .method("sendIntentSender", M::send_intent_sender)
        .method("cancelIntentSender", |_: &M, env: &Env, sender: Ref| senders(env).cancel(env, sender))
        .method("getInfoForIntentSender", |_: &M, env: &Env, sender: Ref| senders(env).info(env, sender))
        .method("isIntentSenderAnActivity", |_: &M, env: &Env, sender: Ref| {
            senders(env).is_activity(env, sender)
        })
        .method("isIntentSenderTargetedToPackage", |_: &M, env: &Env, sender: Ref| {
            senders(env).has_target(env, sender)
        })
        .method("registerIntentSenderCancelListenerEx", |_: &M, env: &Env, sender: Ref, end: Ref| {
            senders(env).watch(env, sender, end)
        })
        .method("unregisterIntentSenderCancelListener", |_: &M, env: &Env, sender: Ref, end: Ref| {
            senders(env).unwatch(env, sender, end)
        })
        .method("getMemoryTrimLevel", |_: &M, _: &Env| 0)
        .method("setRenderThread", |_: &M, _: &Env| {})
        .method("addPackageDependency", |_: &M, _: &Env| {})
        .method("closeSystemDialogs", |_: &M, _: &Env| {})
        // It hears of intents of other programs, which cannot send any here.
        .method("registerStrictModeCallback", |_: &M, _: &Env| {})
        .method("setProcessImportant", |_: &M, _: &Env| {})
        .method("clearApplicationUserData", M::clear_data)
        .method("getForegroundServiceType", |_: &M, env: &Env, _name: Ref, token: Ref| {
            services(env).foreground_kind(env, token)
        })
        .method("setProcessStateSummary", |_: &M, _: &Env| {})
        .method("setActivityLocusContext", |_: &M, _: &Env| {})
        .method("getLaunchedFromUid", |_: &M, env: &Env| app_user(env) as i32)
        .method("getLaunchedFromPackage", |m: &M, _: &Env| m.session.app.package().to_owned())
        .build(env)
}

/// Android 8 stops the services of an app that has no window, unless they show a notification.
const STOPS_SERVICES_FROM: i32 = 26;

/// If something of the app goes on after its last activity: notifications, or services that a phone lets run.
fn has_remains(env: &Env, session: &Session) -> bool {
    let shown = crate::services::notification::of(env.vm()).is_some_and(|all| !all.is_empty());
    let keeps_all = session.app.manifest.target_sdk < STOPS_SERVICES_FROM;
    shown || services(env).any_goes_on(keeps_all) || accessibility::of(env.vm()).is_some_and(|a| a.runs())
}

/// Lets another program of the host open an address.
pub(crate) fn open_url(env: &Env, url: String) -> Result<(), Thrown> {
    crate::session::session(env).host.event(Event::OpenUrl { url });
    at_first(env, |env| stack(env).visit_other(env))
}
