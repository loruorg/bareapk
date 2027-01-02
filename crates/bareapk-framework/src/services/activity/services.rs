//! Services of the app: started ones, bound ones, and those that are both.

use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::attr;
use bareapk_shell::ServiceState;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::apart::{self, Part};
use super::far;
use super::restart::{self, Start, Wish};
use super::stack::Stack;
use crate::java;
use crate::natives::os::looper;
use crate::processes::{self, Cell, Errand, News};
use crate::services::needs::as_system;
use crate::services::notification;
use crate::services::package::info;
use crate::session::{app_user, session};

/// `Context.BIND_AUTO_CREATE`.
pub(crate) const BIND_AUTO_CREATE: i64 = 1;
/// `Context.BIND_SHARED_ISOLATED_PROCESS`.
const BIND_SHARED_ISOLATED_PROCESS: i64 = 0x2000;
const STATE_TOP: i32 = 2;
/// `Service.STOP_FOREGROUND_REMOVE`.
const STOP_FOREGROUND_REMOVE: i32 = 1;
/// `Service.STOP_FOREGROUND_DETACH`: the notification is no matter of the service any more.
const STOP_FOREGROUND_DETACH: i32 = 2;
/// `ServiceInfo.FOREGROUND_SERVICE_TYPE_MANIFEST`.
const FROM_MANIFEST: i32 = -1;

/// What somebody asks for with `bindService`, beside the intent.
pub(crate) struct Ask<'a> {
    pub mime: Option<&'a str>,
    /// `Context.BIND_*`.
    pub flags: i64,
    /// The process that asks, when it is another one.
    pub from: Option<&'a str>,
    /// The name of the instance, for an isolated service.
    pub instance: Option<&'a str>,
}

impl Ask<'_> {
    pub const fn plain(flags: i64) -> Self {
        Self { mime: None, flags, from: None, instance: None }
    }

    fn cell(&self) -> Cell<'_> {
        Cell { instance: self.instance, is_shared: self.flags & BIND_SHARED_ISOLATED_PROCESS != 0 }
    }
}

struct Connection {
    /// `IServiceConnection`.
    object: Arc<Global>,
    flags: i64,
    /// The process that it comes from, when that is another one.
    from: Option<String>,
}

/// All connections with equal intents. They share what `onBind` gave.
struct Binding {
    intent: Arc<Global>,
    connections: Vec<Connection>,
    asked: bool,
    /// `onBind` or `onRebind` was called, and `onUnbind` was not called after it.
    bound: bool,
    /// The answer of `onBind`, which can be a null reference.
    binder: Option<Arc<Global>>,
    /// `onUnbind` wants to hear of the next connection through `onRebind`.
    rebind: bool,
}

/// A connection to a service that does not run. It keeps nobody waiting, and works when somebody else starts the service.
struct Waiting {
    class: String,
    intent: Arc<Global>,
    connection: Connection,
}

struct Running {
    package: String,
    class: String,
    token: Arc<Global>,
    /// `ComponentName`.
    name: Arc<Global>,
    started: bool,
    last_start: i32,
    wish: Wish,
    /// ID of its notification.
    foreground: Option<i32>,
    /// `ServiceInfo.FOREGROUND_SERVICE_TYPE_*` of its work in the foreground.
    foreground_kind: i32,
    /// ID of the notification that it left when it went to the background. It goes together with the service.
    left: Option<i32>,
    bindings: Vec<Binding>,
}

impl Running {
    /// If a connection keeps the service alive.
    fn is_held(&self) -> bool {
        self.bindings.iter().flat_map(|b| &b.connections).any(|c| c.flags & BIND_AUTO_CREATE != 0)
    }
}

pub(crate) struct Services {
    stack: Arc<Stack>,
    list: Mutex<Vec<Running>>,
    waiting: Mutex<Vec<Waiting>>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Services>>);

pub(crate) fn services(env: &Env) -> Arc<Services> {
    let make =
        || Arc::new(Services { stack: super::stack(env), list: Mutex::default(), waiting: Mutex::default() });
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// The services that run.
pub(crate) fn running(vm: &Vm) -> Vec<ServiceState> {
    let state = |r: &Running| ServiceState {
        package: r.package.clone(),
        class: r.class.clone(),
        started: r.started,
        foreground: r.foreground,
    };
    let services = vm.extension::<Slot>().0.get().cloned();
    services.map(|s| s.list.lock().iter().map(state).collect()).unwrap_or_default()
}

/// A service is switched off. It ends in the process that has it, and no connection waits until it comes back.
pub(crate) fn switched_off(env: &Env, package: &str, class: &str) -> Result<(), Thrown> {
    let session = session(env);
    let news = News::SwitchedOff { package: package.to_owned(), class: class.to_owned() };
    session.processes.tell(&session, &news);
    switched_off_elsewhere(env, package, class)
}

/// The same after another process has told it to this one.
pub(crate) fn switched_off_elsewhere(env: &Env, package: &str, class: &str) -> Result<(), Thrown> {
    far::switched_off(env, package, class)?;
    let services = env.vm().extension::<Slot>().0.get().cloned();
    services.map_or(Ok(()), |s| s.end_all(env, |s| s.package == package && s.class == class))
}

/// How much the services of a process count for others.
pub(super) struct Use {
    /// The processes that hold one of them.
    pub holders: Vec<String>,
    /// One of them shows a notification.
    pub is_in_foreground: bool,
}

/// None for a process without services.
pub(super) fn in_use(vm: &Vm) -> Option<Use> {
    let services = vm.extension::<Slot>().0.get().cloned()?;
    let list = services.list.lock();
    let holds = |c: &Connection| c.from.clone().filter(|_| c.flags & BIND_AUTO_CREATE != 0);
    let holders = list.iter().flat_map(|s| &s.bindings).flat_map(|b| &b.connections).filter_map(holds);
    let found =
        Use { holders: holders.collect(), is_in_foreground: list.iter().any(|s| s.foreground.is_some()) };
    (!list.is_empty()).then_some(found)
}

/// What a service leaves when its process dies.
pub(super) struct Remains {
    pub package: String,
    pub class: String,
    /// The starts that it gets again. None for one that nobody has started.
    pub starts: Vec<Option<Start>>,
    /// ID of its notification.
    pub notification: Option<i32>,
}

pub(super) fn remains(vm: &Vm) -> Vec<Remains> {
    let of = |r: &Running| Remains {
        package: r.package.clone(),
        class: r.class.clone(),
        starts: if r.started { r.wish.after_death() } else { Vec::new() },
        notification: r.foreground.or(r.left),
    };
    let services = vm.extension::<Slot>().0.get().cloned();
    services.map(|s| s.list.lock().iter().map(of).collect()).unwrap_or_default()
}

impl Services {
    /// The process has ended for the app, and the runtime goes on without these services and their connections. Only the system
    /// hears of it, because its own connections are in this runtime too.
    pub fn forget_all(&self, env: &Env) -> Result<(), Thrown> {
        let (services, waiting) =
            (std::mem::take(&mut *self.list.lock()), std::mem::take(&mut *self.waiting.lock()));
        drop(waiting);
        far::forget_all(env);
        let session = session(env);
        for service in services {
            let is_stopped = super::loading::is_stopped(&session, &service.package);
            for connection in service.bindings.iter().flat_map(|b| &b.connections) {
                let object = connection.object.get(env);
                if env.class_of(object).name().starts_with("com.android.internal.") {
                    self.tell(env, &connection.object, &service.name, None, is_stopped)?;
                }
            }
        }
        Ok(())
    }

    /// `ServiceInfo` for an intent, or null.
    pub(super) fn resolve(&self, env: &Env, intent: Ref, mime: Option<&str>) -> Result<Ref, Thrown> {
        let packages = crate::services::find(env, "package")?;
        let text = "(Landroid/content/Intent;Ljava/lang/String;JI)Landroid/content/pm/ResolveInfo;";
        let mime = java::text(env, mime)?;
        // Only what is here can run.
        let question = (intent, mime, info::get::META_DATA, 0);
        let found: Ref = as_system(|| env.call(packages, "resolveService", text, question))?;
        if found.is_null() {
            return Ok(Ref::NULL);
        }
        let info: Ref = env.field(found, "serviceInfo")?;
        let package = java::text_field(env, info, "packageName")?.unwrap_or_default();
        let session = session(env);
        if super::loading::is_stopped(&session, &package) {
            let own = session.other().map_or(&session.app, |process| process.owner());
            if own.package() == package {
                // What is still there of an app that somebody has stopped cannot bring it back.
                return Ok(Ref::NULL);
            }
            super::loading::allow(&session, &package);
        }
        Ok(info)
    }

    fn with<R>(&self, class: &str, run: impl FnOnce(&mut Running) -> R) -> Option<R> {
        self.list.lock().iter_mut().find(|s| s.class == class).map(run)
    }

    fn class_of_token(&self, env: &Env, token: Ref) -> Option<String> {
        self.list.lock().iter().find(|s| s.token.get(env) == token).map(|s| s.class.clone())
    }

    /// Makes the service unless it is there. Gives its class and its `ComponentName`.
    fn create(&self, env: &Env, info: Ref) -> Result<(String, Ref), Thrown> {
        let class = java::text_field(env, info, "name")?.unwrap_or_default();
        if let Some(name) = self.with(&class, |s| s.name.clone()) {
            return Ok((class, name.get(env)));
        }
        let package = java::text_field(env, info, "packageName")?.unwrap_or_default();
        super::loading::prepare(env, &package)?;
        apart::note(env, Part::Service, info)?;
        let token = env.new_object("android/os/Binder", "()V", ())?;
        let name = info::name_of(env, info)?;
        self.list.lock().push(Running {
            package,
            class: class.clone(),
            token: Arc::new(env.global(token)),
            name: Arc::new(env.global(name)),
            started: false,
            last_start: 0,
            wish: Wish::default(),
            foreground: None,
            foreground_kind: 0,
            left: None,
            bindings: Vec::new(),
        });
        let compat = "android/content/res/CompatibilityInfo";
        let compat = env.static_field::<Ref>(compat, "DEFAULT_COMPATIBILITY_INFO")?;
        let text =
            "(Landroid/os/IBinder;Landroid/content/pm/ServiceInfo;Landroid/content/res/CompatibilityInfo;I)V";
        let thread = self.stack.thread(env);
        env.call::<()>(thread, "scheduleCreateService", text, (token, info, compat, STATE_TOP))?;
        let waiting: Vec<Waiting> = self.waiting.lock().extract_if(.., |w| w.class == class).collect();
        for Waiting { intent, connection, .. } in waiting {
            self.connect(env, &class, intent.get(env), connection)?;
        }
        self.bind_waiting(env, &class)?;
        Ok((class, name))
    }

    /// Gives an errand to another process of the app. False when that one does not get it, or does not run and has nothing to do.
    pub fn send(&self, env: &Env, process: &str, errand: Errand) -> bool {
        let session = session(env);
        let asked = session.processes.ask(process, errand);
        let asked = asked.inspect_err(|why| {
            session.log_error("ActivityManager", &format!("nothing goes to the process {process}: {why}"));
        });
        matches!(asked, Ok(Some(_)))
    }

    /// `startService`: gives the name of the service, or null if the app has none for the intent.
    pub fn start(&self, env: &Env, intent: Ref, mime: Option<&str>) -> Result<Ref, Thrown> {
        let info = self.resolve(env, intent, mime)?;
        if info.is_null() {
            return Ok(Ref::NULL);
        }
        if let Some(process) = processes::elsewhere_for_service(env, &session(env), info, Cell::default())? {
            self.send(env, &process, far::intent(env, intent, Errand::Start)?);
            return info::name_of(env, info);
        }
        self.begin(env, info, intent, (0, 0, 0))
    }

    /// Starts a service after the death of its process. Without an intent it only runs.
    pub fn start_again(
        &self,
        env: &Env,
        service: Ref,
        intent: Ref,
        counts: (i32, i32, i32),
    ) -> Result<(), Thrown> {
        let info = self.resolve(env, service, None)?;
        if info.is_null() { Ok(()) } else { self.begin(env, info, intent, counts).map(drop) }
    }

    /// Lets the service have its next start. The counts are its flags, and how often the intent has come and was done before.
    fn begin(
        &self,
        env: &Env,
        info: Ref,
        intent: Ref,
        (flags, tries, done): (i32, i32, i32),
    ) -> Result<Ref, Thrown> {
        let (class, name) = self.create(env, info)?;
        let number = self.with(&class, |s| {
            s.started = true;
            s.last_start += 1;
            s.last_start
        });
        let Some(number) = number else { return Ok(Ref::NULL) };
        let start: Option<Start> = restart::note(env, intent, number, tries, done)?;
        let token = self.with(&class, |s| {
            s.wish.begin(start);
            s.token.clone()
        });
        let Some(token) = token else { return Ok(Ref::NULL) };
        let copy = if intent.is_null() {
            Ref::NULL
        } else {
            env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?
        };
        let start = "(ZIILandroid/content/Intent;)V";
        let start = env.new_object("android/app/ServiceStartArgs", start, (false, number, flags, copy))?;
        let starts = java::list(env, [start], Ok)?;
        let starts = java::slice(env, starts)?;
        let text = "(Landroid/os/IBinder;Landroid/content/pm/ParceledListSlice;)V";
        let thread = self.stack.thread(env);
        env.call::<()>(thread, "scheduleServiceArgs", text, (token.get(env), starts))?;
        self.bind_waiting(env, &class)?;
        Ok(name)
    }

    /// `stopService`: 1 if the service ran.
    pub fn stop(&self, env: &Env, intent: Ref, mime: Option<&str>) -> Result<i32, Thrown> {
        let info = self.resolve(env, intent, mime)?;
        if info.is_null() {
            return Ok(0);
        }
        if let Some(process) = processes::elsewhere_for_service(env, &session(env), info, Cell::default())? {
            return Ok(self.send(env, &process, far::intent(env, intent, Errand::Stop)?).into());
        }
        let class = java::text_field(env, info, "name")?.unwrap_or_default();
        let known = self.with(&class, |s| s.started = false).is_some();
        self.end_if_unused(env, &class)?;
        Ok(known.into())
    }

    /// `stopSelf`. With a number, only if no later start came.
    pub fn stop_self(&self, env: &Env, token: Ref, number: i32) -> Result<bool, Thrown> {
        let Some(class) = self.class_of_token(env, token) else { return Ok(false) };
        let stops = self.with(&class, |s| {
            let last = number < 0 || number == s.last_start;
            s.started &= !last;
            s.wish.stop(number);
            last
        });
        self.end_if_unused(env, &class)?;
        Ok(stops == Some(true))
    }

    /// A step of a service is over. After a start, `answer` is what `onStartCommand` gave.
    pub fn done(&self, env: &Env, token: Ref, step: i32, number: i32, answer: i32) {
        // `ActivityThread.SERVICE_DONE_EXECUTING_START`.
        const START: i32 = 1;
        // `SERVICE_DONE_EXECUTING_STOP`, after `onDestroy`.
        const STOP: i32 = 2;
        if step == STOP {
            self.leave(env);
        }
        if step != START {
            return;
        }
        if let Some(class) = self.class_of_token(env, token) {
            self.with(&class, |s| s.wish.done(number, number == s.last_start, answer));
        }
    }

    /// Ends an isolated process after its last service. The next one gets a new process.
    fn leave(&self, env: &Env) {
        let session = session(env);
        let is_used = || !self.list.lock().is_empty() || !self.waiting.lock().is_empty();
        let Some(own) = session.other().filter(|_| session.is_isolated() && !is_used()) else {
            return;
        };
        // An errand that is on its way may need the process.
        if !own.leave()
            && let Some(main) = looper::main(env.vm())
        {
            main.post(|env| {
                services(env).leave(env);
                Ok(())
            });
        }
    }

    fn end_if_unused(&self, env: &Env, class: &str) -> Result<(), Thrown> {
        let gone = {
            let mut list = self.list.lock();
            let at = list.iter().position(|s| s.class == class && !s.started && !s.is_held());
            at.map(|at| list.remove(at))
        };
        gone.map_or(Ok(()), |gone| self.end(env, &gone))
    }

    /// Ends the services of a package, whoever uses them.
    pub fn stop_package(&self, env: &Env, package: &str) -> Result<(), Thrown> {
        self.end_all(env, |s| s.package == package)
    }

    fn end_all(&self, env: &Env, is_it: impl Fn(&Running) -> bool) -> Result<(), Thrown> {
        let gone: Vec<Running> = self.list.lock().extract_if(.., |s| is_it(s)).collect();
        gone.iter().try_for_each(|gone| self.end(env, gone))
    }

    fn end(&self, env: &Env, gone: &Running) -> Result<(), Thrown> {
        if let Some(id) = gone.foreground.or(gone.left) {
            notification::let_go(env, id, true)?;
        }
        for connection in gone.bindings.iter().flat_map(|b| &b.connections) {
            self.tell(env, &connection.object, &gone.name, None, true)?;
        }
        let thread = self.stack.thread(env);
        for binding in gone.bindings.iter().filter(|b| b.bound) {
            let text = "(Landroid/os/IBinder;Landroid/content/Intent;)V";
            let arguments = (gone.token.get(env), binding.intent.get(env));
            env.call::<()>(thread, "scheduleUnbindService", text, arguments)?;
        }
        env.call(thread, "scheduleStopService", "(Landroid/os/IBinder;)V", (gone.token.get(env),))
    }

    fn tell(
        &self,
        env: &Env,
        connection: &Global,
        name: &Global,
        binder: Option<&Global>,
        dead: bool,
    ) -> Result<(), Thrown> {
        let binder = binder.map_or(Ref::NULL, |b| b.get(env));
        let text = "(Landroid/content/ComponentName;Landroid/os/IBinder;Z)V";
        env.call(connection.get(env), "connected", text, (name.get(env), binder, dead))
    }

    /// The position of the binding with an equal intent.
    fn binding(&self, env: &Env, class: &str, intent: Ref) -> Result<Option<usize>, Thrown> {
        let known: Vec<_> =
            self.with(class, |s| s.bindings.iter().map(|b| b.intent.clone()).collect()).unwrap_or_default();
        for (at, other) in known.iter().enumerate() {
            let text = "(Landroid/content/Intent;)Z";
            if env.call(other.get(env), "filterEquals", text, (intent,))? {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// `bindService`: 0 if the app has no such service.
    pub fn bind(&self, env: &Env, intent: Ref, connection: Ref, ask: &Ask<'_>) -> Result<i32, Thrown> {
        let flags = ask.flags;
        let info = self.resolve(env, intent, ask.mime)?;
        if info.is_null() {
            return Ok(0);
        }
        if let Some(process) = processes::elsewhere_for_service(env, &session(env), info, ask.cell())? {
            let class = java::text_field(env, info, "name")?.unwrap_or_default();
            let (name, instance) = (info::name_of(env, info)?, ask.instance);
            let to = far::Target { process: &process, class: &class, name, instance };
            if let Some(errand) = far::bind(env, &to, intent, connection, flags)? {
                self.send(env, &process, errand);
                return Ok(1);
            }
            let text =
                format!("the connection to {class} has no binder, so it runs here and not in {process}");
            session(env).log_error("ActivityManager", &text);
        }
        let class = java::text_field(env, info, "name")?.unwrap_or_default();
        let from = ask.from.map(str::to_owned);
        let connection = Connection { object: Arc::new(env.global(connection)), flags, from };
        if flags & BIND_AUTO_CREATE != 0 {
            self.create(env, info)?;
        } else if self.with(&class, |_| ()).is_none() {
            // The service is not made for this connection, and the caller is told that all is well.
            let copy = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
            let intent = Arc::new(env.global(copy));
            self.waiting.lock().push(Waiting { class, intent, connection });
            return Ok(1);
        }
        self.connect(env, &class, intent, connection)?;
        self.bind_waiting(env, &class)?;
        Ok(1)
    }

    /// Adds a connection to a service that is there. It hears of the binder at once if `onBind` has given one.
    fn connect(&self, env: &Env, class: &str, intent: Ref, connection: Connection) -> Result<(), Thrown> {
        let at = self.binding(env, class, intent)?;
        let copy = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let (copy, object) = (Arc::new(env.global(copy)), connection.object.clone());
        let ready = self.with(class, |s| {
            let at = at.unwrap_or_else(|| {
                s.bindings.push(Binding {
                    intent: copy,
                    connections: Vec::new(),
                    asked: false,
                    bound: false,
                    binder: None,
                    rebind: false,
                });
                s.bindings.len() - 1
            });
            let binding = &mut s.bindings[at];
            binding.connections.push(connection);
            let again = binding.rebind && binding.connections.len() == 1;
            binding.bound |= again;
            binding.rebind = false;
            (binding.binder.clone(), s.name.clone(), again.then(|| (s.token.clone(), binding.intent.clone())))
        });
        if let Some((binder, name, again)) = ready {
            if let Some(binder) = binder {
                self.tell(env, &object, &name, Some(&binder), false)?;
            }
            if let Some((token, intent)) = again {
                self.ask(env, &token, &intent, true)?;
            }
        }
        Ok(())
    }

    fn ask(&self, env: &Env, token: &Global, intent: &Global, rebind: bool) -> Result<(), Thrown> {
        let text = "(Landroid/os/IBinder;Landroid/content/Intent;ZIJ)V";
        let arguments = (token.get(env), intent.get(env), rebind, STATE_TOP, 0i64);
        env.call(self.stack.thread(env), "scheduleBindService", text, arguments)
    }

    /// Calls `onBind` for bindings that did not have it yet.
    fn bind_waiting(&self, env: &Env, class: &str) -> Result<(), Thrown> {
        let waiting = self.with(class, |s| {
            let token = s.token.clone();
            let new = s.bindings.iter_mut().filter(|b| !b.asked && !b.connections.is_empty());
            new.map(|b| {
                (b.asked, b.bound) = (true, true);
                (token.clone(), b.intent.clone())
            })
            .collect::<Vec<_>>()
        });
        waiting.unwrap_or_default().iter().try_for_each(|(token, intent)| self.ask(env, token, intent, false))
    }

    /// `onBind` has answered.
    pub fn publish(&self, env: &Env, token: Ref, intent: Ref, binder: Ref) -> Result<(), Thrown> {
        let Some(class) = self.class_of_token(env, token) else { return Ok(()) };
        let Some(at) = self.binding(env, &class, intent)? else { return Ok(()) };
        let binder = Arc::new(env.global(binder));
        let told = self.with(&class, |s| {
            let binding = s.bindings.get_mut(at)?;
            if binding.binder.is_some() {
                return None;
            }
            binding.binder = Some(binder.clone());
            let all: Vec<_> = binding.connections.iter().map(|c| c.object.clone()).collect();
            Some((s.name.clone(), all))
        });
        let Some((name, all)) = told.flatten() else { return Ok(()) };
        all.iter().try_for_each(|connection| self.tell(env, connection, &name, Some(&binder), false))
    }

    /// Ends the bindings of a connection, or only those to one service.
    pub fn unbind(&self, env: &Env, connection: Ref, only: Option<&str>) -> Result<bool, Thrown> {
        let (mut classes, mut left) = (Vec::new(), Vec::new());
        let is_it = |w: &mut Waiting| {
            only.is_none_or(|class| w.class == class) && w.connection.object.get(env) == connection
        };
        let waited = self.waiting.lock().extract_if(.., is_it).count() > 0;
        for s in self.list.lock().iter_mut().filter(|s| only.is_none_or(|class| s.class == class)) {
            for b in &mut s.bindings {
                let before = b.connections.len();
                b.connections.retain(|c| c.object.get(env) != connection);
                if b.connections.len() == before {
                    continue;
                }
                classes.push(s.class.clone());
                if b.connections.is_empty() && std::mem::take(&mut b.bound) {
                    left.push((s.token.clone(), b.intent.clone()));
                }
            }
        }
        for (token, intent) in left {
            let text = "(Landroid/os/IBinder;Landroid/content/Intent;)V";
            let thread = self.stack.thread(env);
            env.call::<()>(thread, "scheduleUnbindService", text, (token.get(env), intent.get(env)))?;
        }
        for class in &classes {
            self.end_if_unused(env, class)?;
        }
        let others = far::unbind(env, connection, only)?;
        let has_others = !others.is_empty();
        for (process, errand) in others {
            self.send(env, &process, errand);
        }
        Ok(waited || has_others || !classes.is_empty())
    }

    /// If a connection has a service here, or waits for one.
    pub fn is_bound_by(&self, env: &Env, connection: Ref) -> bool {
        let is_it = |c: &Connection| c.object.get(env) == connection;
        self.waiting.lock().iter().any(|w| is_it(&w.connection))
            || self.list.lock().iter().flat_map(|s| &s.bindings).flat_map(|b| &b.connections).any(is_it)
    }

    /// `onUnbind` has answered, and says if it wants `onRebind`.
    pub fn unbound(&self, env: &Env, token: Ref, intent: Ref, rebind: bool) -> Result<(), Thrown> {
        let Some(class) = self.class_of_token(env, token) else { return Ok(()) };
        if let Some(at) = self.binding(env, &class, intent)? {
            self.with(&class, |s| {
                if let Some(b) = s.bindings.get_mut(at) {
                    b.rebind = rebind;
                }
            });
        }
        Ok(())
    }

    /// `peekService`: the binder of a service that is bound already, or null.
    pub fn peek(&self, env: &Env, intent: Ref, mime: Option<&str>) -> Result<Ref, Thrown> {
        let info = self.resolve(env, intent, mime)?;
        if info.is_null() {
            return Ok(Ref::NULL);
        }
        let class = java::text_field(env, info, "name")?.unwrap_or_default();
        let Some(at) = self.binding(env, &class, intent)? else { return Ok(Ref::NULL) };
        let binder = self.with(&class, |s| s.bindings.get(at).and_then(|b| b.binder.clone())).flatten();
        Ok(binder.map_or(Ref::NULL, |b| b.get(env)))
    }

    /// If a started service runs that shows a notification, or with `all` any started one.
    pub fn any_goes_on(&self, all: bool) -> bool {
        self.list.lock().iter().any(|s| s.started && (all || s.foreground.is_some()))
    }

    /// `startForeground`, or `stopForeground` without an ID.
    pub fn set_foreground(
        &self,
        env: &Env,
        token: Ref,
        id: i32,
        object: Ref,
        flags: i32,
        kind: i32,
    ) -> Result<(), Thrown> {
        let Some(class) = self.class_of_token(env, token) else { return Ok(()) };
        if id != 0 && object.is_null() {
            return Err(env.throw("java/lang/IllegalArgumentException", "null notification"));
        }
        let new = (id != 0).then_some(id);
        let (old, left) = self
            .with(&class, |s| {
                let old = std::mem::replace(&mut s.foreground, new);
                s.foreground_kind = if new.is_some() { kind } else { 0 };
                let stays = new.is_none() && flags & (STOP_FOREGROUND_REMOVE | STOP_FOREGROUND_DETACH) == 0;
                let left = if stays { old.or(s.left) } else { None };
                (old, std::mem::replace(&mut s.left, left).filter(|_| old.is_none()))
            })
            .unwrap_or_default();
        if new.is_some() {
            notification::hold(env, id, object)?;
        }
        // The next notification of the service takes the place of the one that it left.
        if let Some(left) = left.filter(|left| new.is_some_and(|new| new != *left)) {
            notification::let_go(env, left, true)?;
        }
        match old {
            Some(old) => notification::let_go(env, old, new.is_some() || flags & STOP_FOREGROUND_REMOVE != 0),
            None => Ok(()),
        }
    }

    /// What a service in the foreground does. Without a word of the service it is what the manifest says.
    pub fn foreground_kind(&self, env: &Env, token: Ref) -> i32 {
        let Some(class) = self.class_of_token(env, token) else { return 0 };
        let kind = self.with(&class, |s| s.foreground_kind).unwrap_or(0);
        if kind != FROM_MANIFEST {
            return kind;
        }
        let app = crate::session::session(env).app.clone();
        let service = app.manifest.components().find(|c| c.name == class);
        service.and_then(|c| c.attributes.int(attr::FOREGROUND_SERVICE_TYPE)).unwrap_or(0)
    }

    /// `ActivityManager.RunningServiceInfo` for each service.
    pub fn infos(&self, env: &Env, process: &str) -> Result<Ref, Thrown> {
        let all: Vec<_> =
            self.list.lock().iter().map(|s| (s.name.clone(), s.started, s.foreground)).collect();
        java::list(env, all, |(name, started, foreground)| {
            let out = env.new_object("android/app/ActivityManager$RunningServiceInfo", "()V", ())?;
            env.set_field(out, "service", name.get(env))?;
            env.set_field(out, "pid", env.vm().os().getpid())?;
            env.set_field(out, "uid", app_user(env) as i32)?;
            java::set_text(env, out, "process", Some(process))?;
            env.set_field(out, "started", started)?;
            env.set_field(out, "foreground", foreground.is_some())?;
            Ok(out)
        })
    }
}
