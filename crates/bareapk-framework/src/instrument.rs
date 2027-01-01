//! Tests that run in the process of the app, as `am instrument` starts them.

use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bareapk_control::ExitReason;
use bareapk_shell::{Kind, Report, Said};
use bareapk_vm::{Env, Global, Ref, Thrown, Value};
use parking_lot::Mutex;

use crate::callback::callback;
use crate::java;
use crate::natives::os::looper::{self, Looper};
use crate::natives::os::remote;
use crate::services::activity::{loading, stack};
use crate::services::automation;
use crate::services::package::info;
use crate::services::window;
use crate::session::Session;

/// How long the apps beside a tool that has crashed get to save what they have open.
const FAREWELL: Duration = Duration::from_secs(3);
/// The field of `ActivityThread` with the `Instrumentation` of the next activity.
const INSTRUMENTATION: &str = "mInstrumentation";
/// `Activity.RESULT_CANCELED`, the code of tests that did not come to their end.
const CANCELED: i32 = 0;

/// The tests of a process.
pub(crate) struct Tests {
    /// The package with the tests.
    pub package: String,
    /// The class of the `Instrumentation`.
    pub class: String,
    /// The package that they are for. It is the one that the process starts with.
    pub target: String,
    pub arguments: Vec<(String, String)>,
    /// Gets what the tests say. Nobody is there any more after the last word.
    report: Mutex<Option<Sender<Report>>>,
    /// What the tests added to their result before the end.
    results: Mutex<Vec<Said>>,
    /// The last word of a tool with a process of its own. It is for whoever waits, when that process is gone.
    last: Mutex<Option<(i32, Vec<Said>)>>,
    /// `Instrumentation` of a tool that came into a process, and the one of the apps in it.
    objects: OnceLock<[Global; 2]>,
}

impl Tests {
    pub fn new(asked: bareapk_shell::Tests, target: String, report: Sender<Report>) -> Self {
        let bareapk_shell::Tests { package, class, arguments } = asked;
        let report = Mutex::new(Some(report));
        Self {
            package,
            class,
            target,
            arguments,
            report,
            results: Mutex::default(),
            last: Mutex::default(),
            objects: OnceLock::new(),
        }
    }

    fn status(&self, code: i32, values: Vec<Said>) {
        if let Some(report) = &*self.report.lock() {
            // A shell that is gone does not end the tests.
            let _ = report.send(Report::Status { code, values });
        }
    }

    /// The last word of the tests. Nobody hears them after this call, and the shell gets the result from the closure.
    fn end(&self, code: i32, values: Vec<Said>) -> impl FnOnce() + use<> {
        let mut all = std::mem::take(&mut *self.results.lock());
        for said in values {
            all.retain(|old| old.name != said.name);
            all.push(said);
        }
        all.sort_unstable();
        let report = self.report.lock().take();
        move || {
            if let Some(report) = report {
                // As above.
                let _ = report.send(Report::Finished { code, values: all });
            }
        }
    }

    /// The process of the tests is over. Without a last word it ended before they did.
    pub fn over(&self) {
        let crash = || (CANCELED, vec![Said::from(("shortMsg".to_owned(), "Process crashed.".to_owned()))]);
        let (code, values) = self.last.lock().take().unwrap_or_else(crash);
        self.end(code, values)();
    }
}

fn kind_of(env: &Env, value: Ref) -> Result<Kind, Thrown> {
    const KINDS: [(&str, Kind); 6] = [
        ("java/lang/Integer", Kind::Int),
        ("java/lang/Short", Kind::Int),
        ("java/lang/Byte", Kind::Int),
        ("java/lang/Long", Kind::Long),
        ("java/lang/Float", Kind::Float),
        ("java/lang/Double", Kind::Double),
    ];
    if value.is_null() {
        return Ok(Kind::Text);
    }
    for (class, kind) in KINDS {
        if env.is_instance(value, env.find_class(class)?) {
            return Ok(kind);
        }
    }
    Ok(Kind::Text)
}

/// The content of a `Bundle`, in the order of the names.
fn read(env: &Env, bundle: Ref) -> Result<Vec<Said>, Thrown> {
    if bundle.is_null() {
        return Ok(Vec::new());
    }
    let keys: Ref = env.call(bundle, "keySet", "()Ljava/util/Set;", ())?;
    let keys: Ref = env.call(keys, "toArray", "()[Ljava/lang/Object;", ())?;
    let mut out = Vec::new();
    for key in env.elements::<Ref>(keys)?.iter() {
        let value: Ref = env.call(bundle, "get", "(Ljava/lang/String;)Ljava/lang/Object;", (key,))?;
        let kind = kind_of(env, value)?;
        let value: Ref = env.call_static(
            "java/lang/String",
            "valueOf",
            "(Ljava/lang/Object;)Ljava/lang/String;",
            (value,),
        )?;
        out.push(Said { name: env.string(key)?, kind, text: env.string(value)? });
    }
    out.sort_unstable();
    Ok(out)
}

fn bundle(env: &Env, values: &[(String, String)]) -> Result<Ref, Thrown> {
    let out = env.new_object("android/os/Bundle", "()V", ())?;
    for (key, value) in values {
        let pair = (env.new_string(key)?, env.new_string(value)?);
        env.call::<()>(out, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", pair)?;
    }
    Ok(out)
}

/// `IInstrumentationWatcher`, which hears what each test says.
fn watcher(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    let session = Arc::downgrade(session);
    callback(env, "android/app/IInstrumentationWatcher", move |env, call| {
        if let Some(session) = session.upgrade()
            && let Some(tests) = session.tests()
            && call.method().name() == "instrumentationStatus"
        {
            tests.status(call.get(env, 1)?, read(env, call.get(env, 2)?)?);
        }
        // `asBinder`: both sides are in one process, so nobody needs one.
        Ok(if call.method().name() == "asBinder" { Value::Ref(Ref::NULL) } else { Value::Void })
    })
}

/// Tells a new process what it has to test. Without tests it changes nothing.
pub(crate) fn fill_bind_data(env: &Env, session: &Arc<Session>, data: Ref) -> Result<(), Thrown> {
    let Some(tests) = session.tests() else { return Ok(()) };
    let names = (env.new_string(&tests.package)?, env.new_string(&tests.class)?);
    let types = "(Ljava/lang/String;Ljava/lang/String;)V";
    let name = env.new_object("android/content/ComponentName", types, names)?;
    env.set_field(data, "instrumentationName", name)?;
    env.set_field(data, "instrumentationArgs", bundle(env, &tests.arguments)?)?;
    env.set_field(data, "instrumentationWatcher", watcher(env, session)?)?;
    env.set_field(data, "instrumentationUiAutomationConnection", way_to_device(env, session)?)
}

/// `IUiAutomationConnection`. That of a tool with a process of its own is in the first one, which has the screen.
fn way_to_device(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    let Some(packed) = session.other().and_then(|own| own.take_connection()) else {
        return automation::connection(env, session);
    };
    remote::unpack(env, packed, |parcel| {
        let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
        let types = "(Landroid/os/IBinder;)Landroid/app/IUiAutomationConnection;";
        env.call_static("android/app/IUiAutomationConnection$Stub", "asInterface", types, (binder,))
    })
}

/// Gives a tool a process of its own, as a phone does. The apps go on, and only hear that somebody looks at them.
pub(crate) fn start(env: &Env, session: &Arc<Session>, tests: Tests) -> Result<(), Thrown> {
    session.processes.expect_others();
    let connection = automation::connection(env, session)?;
    let packed = remote::pack(env, |parcel| {
        let binder: Ref = env.call(connection, "asBinder", "()Landroid/os/IBinder;", ())?;
        env.call(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (binder,))
    })?;
    session.processes.start_tool(Arc::new(tests), packed).map_err(|why| env.throw_state(&why))?;
    if let Some(main) = looper::main(env.vm()) {
        main.post(|env| {
            window::windows(env).update_focus();
            stack(env).set_seen(env, true)
        });
    }
    Ok(())
}

/// Starts a tool in the process that runs, as `am instrument --no-restart` does. The main thread calls this.
pub(crate) fn attach(env: &Env, session: &Arc<Session>, tests: Tests) -> Result<(), Thrown> {
    let tests = Arc::new(tests);
    session.set_tool(Some(tests.clone()));
    let begun = begin(env, session, &tests);
    if begun.is_err() {
        session.set_tool(None);
    }
    window::windows(env).update_focus();
    begun.and_then(|()| stack(env).set_seen(env, true))
}

fn begin(env: &Env, session: &Arc<Session>, tests: &Tests) -> Result<(), Thrown> {
    let Some(target) = session.package(&tests.target) else {
        return Err(env.throw_state(&format!("the package {} is not installed", tests.target)));
    };
    let types = "()Landroid/app/ActivityThread;";
    let thread: Ref = env.call_static("android/app/ActivityThread", "currentActivityThread", types, ())?;
    let of_apps: Ref = env.field(thread, INSTRUMENTATION)?;
    let data = env.new_object("android/app/ActivityThread$AppBindData", "()V", ())?;
    env.set_field(data, "appInfo", info::application(env, &target, 0)?)?;
    fill_bind_data(env, session, data)?;
    let types = "(Landroid/app/ActivityThread$AppBindData;)V";
    env.call::<()>(thread, "handleInstrumentWithoutRestart", types, (data,))?;
    let of_tool: Ref = env.field(thread, INSTRUMENTATION)?;
    if of_tool == of_apps {
        return Err(env.throw_state("the tests do not begin. The log says why"));
    }
    // Nobody else has set it: the tests are new.
    let _ = tests.objects.set([env.global(of_tool), env.global(of_apps)]);
    loading::prepare(env, target.package())?;
    env.set_field(thread, INSTRUMENTATION, of_apps)
}

/// Gives the activities of a package their `Instrumentation`: a tool sees those of its own package only, because the others have
/// a process of their own on a phone. It would end them with itself.
pub(crate) fn choose(env: &Env, session: &Session, package: &str) -> Result<(), Thrown> {
    let Some(tests) = session.tests() else { return Ok(()) };
    let Some([of_tool, of_apps]) = tests.objects.get() else { return Ok(()) };
    let types = "()Landroid/app/ActivityThread;";
    let thread: Ref = env.call_static("android/app/ActivityThread", "currentActivityThread", types, ())?;
    let object = if tests.target == package { of_tool } else { of_apps };
    env.set_field(thread, INSTRUMENTATION, object.get(env))
}

/// `IActivityManager.addInstrumentationResults`.
pub(crate) fn add_results(env: &Env, session: &Session, results: Ref) -> Result<(), Thrown> {
    if let Some(tests) = session.tests() {
        let new = read(env, results)?;
        tests.results.lock().extend(new);
    }
    Ok(())
}

/// `IActivityManager.finishInstrumentation`: the app starts again as a person would open it, and the shell gets the result.
pub(crate) fn finish(env: &Env, session: &Session, code: i32, results: Ref) -> Result<(), Thrown> {
    let Some(tests) = session.tests() else { return Ok(()) };
    if session.other().is_some() {
        *tests.last.lock() = Some((code, read(env, results)?));
        session.end_for_good(ExitReason::Finished { code: 0 });
        return Ok(());
    }
    let tell = tests.end(code, read(env, results)?);
    // The shell asks for the new process at once, so that comes first.
    let restarted = session.restart();
    tell();
    restarted.map_err(|e| env.throw_state(&e))
}

/// The process of the tests has crashed. Gives false if it has none.
pub(crate) fn crash(env: &Env, session: &Session, crash: Ref) -> Result<bool, Thrown> {
    let Some(tests) = session.tests() else { return Ok(false) };
    let class = java::text_field(env, crash, "exceptionClassName")?.unwrap_or_default();
    let message = java::text_field(env, crash, "exceptionMessage")?;
    let long = message.map_or_else(|| class.clone(), |m| format!("{class}: {m}"));
    let said = [("shortMsg".to_owned(), class), ("longMsg".to_owned(), long)];
    let said = said.into_iter().map(Said::from).collect();
    if session.other().is_some() {
        // The platform ends the process after this, as it does with each crash.
        *tests.last.lock() = Some((CANCELED, said));
        return Ok(true);
    }
    let tell = tests.end(CANCELED, said);
    let restarted = session.restart();
    let main = looper::main(env.vm());
    let is_main =
        Looper::of_this_thread(env.vm()).zip(main).is_some_and(|(own, main)| Arc::ptr_eq(&own, &main));
    if session.has_tool() && !is_main {
        // The process ends when this returns, and the apps in it have to say first what they have open.
        env.blocking(|| session.wait_for_retirement(FAREWELL));
    }
    tell();
    Ok(restarted.is_ok())
}
