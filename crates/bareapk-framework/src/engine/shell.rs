//! The device behind the shell: what its commands ask is answered by the session.

use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bareapk_control::phone::Battery;
use bareapk_control::{Engine, Failure, Intent, LogLevel, Payload, Reply, Request, ViewNode};
use bareapk_os::abi::MFD_CLOEXEC;
use bareapk_os::{Errno, Fd, Os};
use bareapk_shell::{
    ActivityState, Answer, App, CallValue, Content, Device, Executable, Film, FilmSize, JavaProgram, Logged,
    Row, ScreenState, ServiceState, Shell, Stopper, Streams, Tasks, User,
};
use bareapk_vm::{Env, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::programs::{self, SIGKILL};
use super::{Runtime, views};
use crate::app::InstalledApp;
use crate::java;
use crate::natives::media::{codec_list, outlets};
use crate::phone::{battery, features, network, packages};
use crate::services::activity::{self, services};
use crate::services::app_ops::app_ops;
use crate::services::provider::{Uri, as_shell, settings};
use crate::services::roles::roles;
use crate::services::{self as system, alarm, audio, display, disturb, idle, input_method, lock};

/// How long a command of a request may run. A caller with streams can wait for ever.
const PATIENCE: Duration = Duration::from_secs(30);
/// More output of a request is cut.
const MOST_OUTPUT: usize = 16 << 20;

/// Keeps output and errors together, in their order.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Kept {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut all = self.0.lock();
        if all.len() + data.len() > MOST_OUTPUT {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        all.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Runs a command line without input and gives its exit code and its output with the errors.
pub(super) fn run_command(shell: &Shell, command: &str) -> (i32, String) {
    let kept = Kept::default();
    let streams = Streams::new(std::io::empty(), kept.clone(), kept.clone());
    let stopper = streams.stopper();
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let watch = std::thread::spawn(move || {
        let is_late = told.recv_timeout(PATIENCE) == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        if is_late {
            stopper.stop();
        }
        is_late
    });
    let code = shell.run(command, streams);
    drop(tell);
    let is_late = watch.join().unwrap_or(false);
    let output = String::from_utf8_lossy(&kept.0.lock()).into_owned();
    // The exit code of `timeout` for a command that took too long.
    (if is_late { 124 } else { code }, output)
}

/// The engine for code that runs inside of the app. None before the session is ready.
pub(crate) fn engine(vm: &Arc<Vm>) -> Option<Runtime> {
    let session = crate::session::of(vm)?;
    let (fingers, frozen, next_start) = Default::default();
    Some(Runtime { session, vm: vm.clone(), keeper: None, fingers, frozen, next_start })
}

/// The shell for programs that the app starts itself. None before the session is ready.
pub(crate) fn of_app(vm: &Arc<Vm>) -> Option<Shell> {
    let user = User::app(vm.os().getuid());
    Some(Shell::new(Arc::new(engine(vm)?), user))
}

/// The shell for a program that has started one of its commands. The command runs as the user of that program, which the shell of
/// `adb` can have started.
#[cfg(feature = "code")]
pub(crate) fn of_program(vm: &Arc<Vm>, uid: u32) -> Option<Shell> {
    let own = Arc::new(engine(vm)?);
    let Some(user) = [User::ROOT, User::SHELL].into_iter().find(|user| user.uid == uid) else {
        return Some(Shell::new(own, User::app(uid)));
    };
    // Such a program can replace the app and goes on. The commands of tests belong to their process, and would end with it.
    let of_person = if own.session.tests().is_some() { None } else { own.session.device_of_person() };
    Some(Shell::new(of_person.unwrap_or(own), user))
}

/// The shell for the commands of tests, which have the rights of a person at a computer.
pub(crate) fn of_tests(vm: &Arc<Vm>) -> Option<Shell> {
    Some(Shell::new(Arc::new(engine(vm)?), User::SHELL))
}

fn text(env: &Env, value: &str) -> Result<Ref, Thrown> {
    env.new_string(value)
}

fn resolver(env: &Env) -> Result<Ref, Thrown> {
    let types = "()Landroid/app/Application;";
    let app: Ref = env.call_static("android/app/ActivityThread", "currentApplication", types, ())?;
    env.call(app, "getContentResolver", "()Landroid/content/ContentResolver;", ())
}

/// `ContentValues` from names, letters of types and texts.
fn values(env: &Env, all: &[(String, char, String)]) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/ContentValues", "()V", ())?;
    for (name, kind, value) in all {
        let (key, value) = (text(env, name)?, text(env, value)?);
        // The classes of numbers read the text as `content` does.
        let (class, method) = match kind {
            'i' => ("java/lang/Integer", "putInt"),
            'l' => ("java/lang/Long", "putLong"),
            'f' => ("java/lang/Float", "putFloat"),
            'd' => ("java/lang/Double", "putDouble"),
            'b' => ("java/lang/Boolean", "putBoolean"),
            'n' => {
                env.call::<()>(out, "putNull", "(Ljava/lang/String;)V", (key,))?;
                continue;
            }
            _ => ("java/lang/String", "put"),
        };
        let value = if *kind == 's' {
            value
        } else {
            env.call_static(class, "valueOf", &format!("(Ljava/lang/String;)L{class};"), (value,))?
        };
        // `ContentValues` has one method `put` for each type.
        let _ = method;
        env.call::<()>(out, "put", &format!("(Ljava/lang/String;L{class};)V"), (key, value))?;
    }
    Ok(out)
}

fn result(value: Option<String>) -> Vec<Row> {
    vec![vec![("result".to_owned(), value)]]
}

/// All rows of a cursor as texts, which it closes.
pub(crate) fn cursor_rows(env: &Env, cursor: Ref) -> Result<Vec<Row>, Thrown> {
    let mut rows = Vec::new();
    if cursor.is_null() {
        return Ok(rows);
    }
    let names: Ref = env.call(cursor, "getColumnNames", "()[Ljava/lang/String;", ())?;
    let names: Vec<String> =
        env.elements::<Ref>(names)?.iter().map(|n| env.string(n)).collect::<Result<_, _>>()?;
    while env.call::<bool>(cursor, "moveToNext", "()Z", ())? {
        let mut row = Vec::new();
        for (i, name) in names.iter().enumerate() {
            // `Cursor.FIELD_TYPE_BLOB`.
            let is_blob = env.call::<i32>(cursor, "getType", "(I)I", (i as i32,))? == 4;
            let value = if is_blob {
                Some("BLOB".to_owned())
            } else {
                java::string(env, env.call(cursor, "getString", "(I)Ljava/lang/String;", (i as i32,))?)?
            };
            row.push((name.clone(), value));
        }
        rows.push(row);
    }
    env.call::<()>(cursor, "close", "()V", ())?;
    Ok(rows)
}

pub(crate) fn ask_provider(env: &Env, question: Content) -> Result<Vec<Row>, Thrown> {
    let resolver = resolver(env)?;
    let null = Ref::NULL;
    let optional = |value: &Option<String>| java::text(env, value.as_deref());
    match question {
        Content::Query { uri, columns, selection, order } => {
            let columns = if columns.is_empty() { null } else { env.new_string_array(&columns)? };
            let types = "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;\
                         Ljava/lang/String;)Landroid/database/Cursor;";
            let (selection, order) = (optional(&selection)?, optional(&order)?);
            let args = (Uri::object(env, &uri)?, columns, selection, null, order);
            let cursor = env.call(resolver, "query", types, args)?;
            cursor_rows(env, cursor)
        }
        Content::Insert { uri, values: all } => {
            let types = "(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;";
            let new = env.call(resolver, "insert", types, (Uri::object(env, &uri)?, values(env, &all)?))?;
            Ok(result(java::string(env, new)?))
        }
        Content::Update { uri, values: all, selection } => {
            let types =
                "(Landroid/net/Uri;Landroid/content/ContentValues;Ljava/lang/String;[Ljava/lang/String;)I";
            let args = (Uri::object(env, &uri)?, values(env, &all)?, optional(&selection)?, null);
            let count: i32 = env.call(resolver, "update", types, args)?;
            Ok(result(Some(count.to_string())))
        }
        Content::Delete { uri, selection } => {
            let types = "(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I";
            let args = (Uri::object(env, &uri)?, optional(&selection)?, null);
            let count: i32 = env.call(resolver, "delete", types, args)?;
            Ok(result(Some(count.to_string())))
        }
        Content::Call { uri, method, argument } => {
            let types = "(Landroid/net/Uri;Ljava/lang/String;Ljava/lang/String;Landroid/os/Bundle;)Landroid/os/Bundle;";
            let args = (Uri::object(env, &uri)?, text(env, &method)?, optional(&argument)?, null);
            let bundle = env.call(resolver, "call", types, args)?;
            Ok(result(java::string(env, bundle)?))
        }
        Content::Type { uri } => {
            let types = "(Landroid/net/Uri;)Ljava/lang/String;";
            let kind = env.call(resolver, "getType", types, (Uri::object(env, &uri)?,))?;
            Ok(result(java::string(env, kind)?))
        }
        Content::Read { uri } => {
            let types = "(Landroid/net/Uri;)Ljava/io/InputStream;";
            let input: Ref = env.call(resolver, "openInputStream", types, (Uri::object(env, &uri)?,))?;
            let bytes: Ref = env.call(input, "readAllBytes", "()[B", ())?;
            env.call::<()>(input, "close", "()V", ())?;
            let bytes: Vec<u8> = env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect();
            Ok(result(Some(String::from_utf8_lossy(&bytes).into_owned())))
        }
    }
}

/// Lets the app write about its databases into a file, and reads it.
fn databases(env: &Env) -> Result<String, Thrown> {
    let os = env.vm().os();
    let fail = |e: Errno| env.throw_io(e.message());
    let file = os.memfd_create("dbinfo", MFD_CLOEXEC).map_err(fail)?;
    let result = (|| {
        let types = "(I)Landroid/os/ParcelFileDescriptor;";
        let copy: Ref = env.call_static("android/os/ParcelFileDescriptor", "fromFd", types, (file,))?;
        let thread = activity::stack(env).thread(env);
        let types = "(Landroid/os/ParcelFileDescriptor;[Ljava/lang/String;)V";
        env.call::<()>(thread, "dumpDbInfo", types, (copy, env.new_string_array::<&str>(&[])?))?;
        let size = os.fstat(file).map_err(fail)?.size.clamp(0, MOST_OUTPUT as i64) as usize;
        let mut text = vec![0; size];
        let count = os.pread(file, &mut text, 0).map_err(fail)?;
        text.truncate(count);
        Ok(String::from_utf8_lossy(&text).into_owned())
    })();
    // Nothing was written to it that anybody else needs.
    let _ = os.close(file);
    result
}

impl Runtime {
    /// Switches a permission of a package, and tells those who watch.
    pub(super) fn give_permission(&self, app: Arc<InstalledApp>, name: String, granted: bool) {
        app.set_permission(name.clone(), granted);
        // An app that has not started yet asks later.
        if let Ok(main) = self.main_thread(&self.vm) {
            main.post(move |env| crate::services::permission_changed(env, app.package(), &name));
        }
    }

    fn describe(&self, app: &InstalledApp) -> App {
        let m = &app.manifest;
        let names = |list: &[bareapk_apk::manifest::Component]| list.iter().map(|c| c.name.clone()).collect();
        let listed = app.listed.as_deref();
        let offset = if listed.is_some() { 0 } else { self.vm.os().clock_offset() };
        let installed_at = app.installed_at + offset;
        App {
            package: m.package.clone(),
            label: app.label.clone(),
            version_name: m.version_name.clone().unwrap_or_default(),
            version_code: m.version_code,
            apks: app.apks.iter().map(|a| a.path.clone()).collect(),
            data: app.data_dir(),
            uid: listed.map_or_else(|| self.vm.os().getuid(), |listed| listed.uid as u32),
            min_sdk: m.min_sdk,
            target_sdk: m.target_sdk,
            debuggable: m
                .application
                .attributes
                .bool(bareapk_apk::manifest::attr::DEBUGGABLE)
                .unwrap_or(false),
            abi: app.abi.clone(),
            installed_at,
            updated_at: listed.map_or(installed_at, |listed| listed.updated_at),
            installer: listed.and_then(|listed| listed.installer()).map(str::to_owned),
            is_system: listed.is_some_and(|listed| listed.is_system),
            main_activity: m.main_activity().map(|a| a.name.clone()),
            activities: names(&m.activities),
            services: names(&m.services),
            receivers: names(&m.receivers),
            providers: m.providers.iter().map(|p| (p.name.clone(), p.authorities.clone())).collect(),
            permissions: m
                .permissions
                .iter()
                .map(|p| (p.name.clone(), app.has_permission(&p.name)))
                .collect(),
            tests: m.instrumentation.iter().map(|i| (i.name.clone(), i.target_package.clone())).collect(),
        }
    }
}

/// The exit code of a program that somebody can stop.
fn wait_for(os: &Arc<Os>, pid: i32, stopper: &Stopper) -> i32 {
    let kernel = os.clone();
    let _hooked = stopper.then(move || {
        // It can have ended a moment ago.
        let _ = kernel.signal_child(pid, SIGKILL);
    });
    programs::wait(os, pid)
}

impl Device for Runtime {
    fn tasks(&self) -> Tasks {
        self.vm.extension::<Tasks>().as_ref().clone()
    }

    fn film(&self, size: FilmSize, file: Option<Fd>) -> Result<Box<dyn Film>, String> {
        crate::natives::media::film::begin(self.vm.os(), size, file)
    }

    fn os(&self) -> Arc<Os> {
        self.vm.os().clone()
    }

    fn ask(&self, request: Request) -> Result<(Reply, Payload), Failure> {
        self.handle(request)
    }

    fn views_in_use(&self) -> Result<Option<ViewNode>, Failure> {
        views::read_in_use(self)
    }

    fn app(&self) -> App {
        self.describe(&self.session.app)
    }

    fn packages(&self) -> Vec<App> {
        self.session.packages().iter().map(|app| self.describe(app)).collect()
    }

    fn others(&self) -> Vec<App> {
        let all = packages::all(&self.session);
        let describe = |app: &Arc<InstalledApp>| {
            let mut out = self.describe(app);
            if let Some((name, code)) = packages::version_of_browser(&self.session, app) {
                (out.version_name, out.version_code) = (name, code.into());
            }
            out
        };
        // The package of the shell is there without an entry, as in the lists that apps get.
        let shell = (!all.is_empty()).then(|| packages::shell(&self.session)).flatten();
        all.iter().chain(&shell).map(describe).collect()
    }

    fn activities(&self) -> Vec<ActivityState> {
        let all = activity::states(&self.vm);
        let shown = |(package, class, state): (String, String, &'static str)| {
            let short = class.strip_prefix(&package).filter(|c| c.starts_with('.')).unwrap_or(&class);
            ActivityState { intent: format!("cmp={package}/{short}"), state, package, class }
        };
        all.into_iter().map(shown).collect()
    }

    fn services(&self) -> Vec<ServiceState> {
        self.session.processes.runtimes().iter().flat_map(|vm| services::running(vm)).collect()
    }

    fn broadcast(&self, intent: Intent) -> Result<Answer, String> {
        Runtime::broadcast(self, intent)
    }

    fn running(&self) -> Vec<String> {
        activity::running(&self.vm, &self.session)
    }

    fn processes_of(&self, package: Option<&str>) -> Vec<(i32, String)> {
        let Some(package) = package else { return self.vm.os().runtimes() };
        self.session.processes.known(package).into_iter().map(|one| (one.pid, one.name)).collect()
    }

    fn running_in_first(&self) -> Vec<String> {
        activity::running_here(&self.vm, &self.session)
    }

    fn settings(&self, table: &str) -> Vec<(String, String)> {
        settings::of(&self.vm).map(|s| s.all(table)).unwrap_or_default()
    }

    fn set_setting(&self, table: &str, name: &str, value: Option<&str>) {
        if let Some(settings) = settings::of(&self.vm) {
            settings.set(table, name, value);
        }
        let (table, name) = (table.to_owned(), name.to_owned());
        // An app that has not started yet reads the setting later.
        let _ = self.on_main(move |env| settings::changed(env, &table, &name));
    }

    /// Only the commands of tests come here. The shell of a person has the device that outlives this process.
    fn install(&self, files: &[String], _downgrade: bool, grant: bool) -> Result<(), String> {
        super::device::install_for_tests(self, files, grant)
    }

    fn uninstall(&self, package: &str) -> Result<(), String> {
        super::device::uninstall(self, package)?;
        super::device::tell_removed(self, package)
    }

    fn app_op(&self, package: &str, op: &str, mode: Option<&str>) -> Result<String, String> {
        let (package, op, mode) = (package.to_owned(), op.to_owned(), mode.map(str::to_owned));
        let done = self.on_main(move |env| app_ops(env).command(env, &package, &op, mode.as_deref()));
        done.map_err(|e| e.message)
    }

    fn command(&self, service: &str, words: &[String]) -> Result<String, String> {
        let (service, words) = (service.to_owned(), words.to_vec());
        let run = move |env: &Env| match &*service {
            "role" => roles(env).command(env, &words),
            "alarm" => Ok(alarm::command(env, &words)),
            "audio" => audio::describe(env),
            "media.audio_flinger" => Ok(outlets::describe(&crate::session::session(env))),
            "media.player" => Ok(codec_list::describe(env.vm())),
            "deviceidle" => idle::command(env, &words),
            "lock_settings" => lock::command(env, &words),
            "notification" => disturb::command(env, &words),
            _ => Ok(String::new()),
        };
        self.on_main(run).map_err(|e| e.message)
    }

    fn system_services(&self) -> Vec<(String, String)> {
        system::listed(&self.session)
    }

    fn call_service(&self, name: &str, code: i32, values: Vec<CallValue>) -> Result<Option<Vec<u8>>, String> {
        let name = name.to_owned();
        let call = move |env: &Env| system::call_by_number(env, &name, code, values);
        self.on_main(call).map_err(|e| e.message)
    }

    fn gateway(&self) -> Option<IpAddr> {
        network::gateway(&self.session.device)
    }

    fn hardware_address(&self) -> Option<String> {
        network::wifi(&self.session.device).mac_address
    }

    fn reset_app_ops(&self, package: Option<&str>) {
        let package = package.map(str::to_owned);
        // An app that has not started yet has nothing to forget.
        let _ = self.on_main(move |env| {
            app_ops(env).reset(package.as_deref());
            Ok(())
        });
    }

    fn features(&self) -> Vec<String> {
        let text =
            |(name, version): (String, i32)| if version > 0 { format!("{name}={version}") } else { name };
        features::listed(&self.session).into_iter().map(text).collect()
    }

    fn acceleration(&self) -> [f32; 3] {
        let device = &self.session.device;
        device.motion.sample(self.vm.os().monotonic_nanos(), device.state().rotation()).acceleration
    }

    fn keyboards(&self) -> Vec<String> {
        let mut all = self.on_main(|env| Ok(input_method::keyboards(env).ids())).unwrap_or_default();
        // A tool that has chosen another one gives back what the setting said before.
        all.push(settings::no_keyboard(&self.session));
        all
    }

    fn reset_keyboard(&self) {
        // As above.
        let _ = self.on_main(|env| input_method::keyboards(env).choose(env, None));
    }

    fn logs(&self, after: u64, wait: Duration) -> Vec<Logged> {
        // The log has the time of the computer, for programs outside of the phone.
        let ahead = self.vm.os().clock_offset();
        let mut lines = self.session.log.since(after, wait);
        lines.iter_mut().for_each(|one| one.line.time_ms = one.line.time_ms.saturating_add_signed(ahead));
        lines
    }

    fn log(&self, level: LogLevel, tag: &str, text: &str) {
        self.session.log.write(self.vm.os().getpid() as u32, level, tag.to_owned(), text.to_owned());
    }

    fn processes_with_java(&self) -> Vec<i32> {
        // Nobody debugs the system and its screens.
        let known = |app: &Arc<InstalledApp>| self.session.processes.known(app.package());
        self.session.packages().iter().flat_map(known).map(|process| process.pid).collect()
    }

    fn debug(&self, pid: i32, from: Box<dyn Read + Send>, to: Box<dyn Write + Send>) -> io::Result<()> {
        let own = Some(&self.vm).filter(|vm| vm.os().getpid() == pid).cloned();
        let vm = own.or_else(|| self.session.processes.runtime(pid));
        vm.ok_or_else(|| io::Error::other(format!("the process {pid} has ended")))?.serve_debugger(from, to)
    }

    fn clear_logs(&self) {
        self.session.log.clear();
    }

    fn execute(&self, program: Executable, stopper: &Stopper) -> Result<i32, Errno> {
        Ok(wait_for(self.vm.os(), crate::code::programs::start(&self.vm, program)?, stopper))
    }

    fn run_java(&self, program: JavaProgram, stopper: &Stopper) -> Result<i32, String> {
        Ok(wait_for(self.vm.os(), self.session.processes.run(program, self.vm.os())?, stopper))
    }

    fn log_stacks(&self) {
        self.session.log_stacks(&self.vm);
    }

    fn ignores_orientation(&self) -> bool {
        self.session.device.state().ignores_requests
    }

    fn ignore_orientation(&self, on: bool) -> Result<(), Failure> {
        self.change_device(move |state| state.ignores_requests = on).map(drop)
    }

    fn card(&self) -> String {
        crate::phone::graphics::dump(&self.session.device)
    }

    fn screen(&self) -> ScreenState {
        display::screen_state(&self.vm, &self.session)
    }

    fn battery(&self) -> Battery {
        battery::seen(&self.session.device)
    }

    fn content(&self, question: Content) -> Result<Vec<Row>, String> {
        self.on_main(move |env| as_shell(|| ask_provider(env, question))).map_err(|e| e.message)
    }

    fn databases(&self) -> String {
        self.on_main(databases).unwrap_or_default()
    }

    fn stop(&self, package: &str) -> Result<(), String> {
        if super::stop::ends_process(self, package) {
            // An app that stops itself. The shell of a person has the device that outlives this process.
            return self.ask(Request::Stop).map(drop).map_err(|e| e.message);
        }
        super::stop::inside(self, package)
    }

    fn clear_data(&self, package: &str) -> Result<(), String> {
        if super::stop::ends_process(self, package) {
            self.session.app.forget_permissions();
            return self.session.erase(&self.vm);
        }
        let app = self.session.package(package).ok_or_else(|| format!("Unknown package: {package}"))?;
        super::stop::inside(self, package)?;
        if package == self.session.app.package() {
            self.session.erase_kept();
        }
        app.forget_permissions();
        crate::files::erase_package(self.vm.os(), package)
    }

    fn set_permission(&self, package: &str, name: &str, granted: bool) -> Result<(), String> {
        let app = self.session.package(package).ok_or_else(|| format!("Unknown package: {package}"))?;
        self.give_permission(app, name.to_owned(), granted);
        Ok(())
    }
}
