//! Answers the requests of a controller.

pub(crate) mod again;
mod captured;
mod carry;
pub(crate) mod copies;
pub(crate) mod device;
mod editor;
mod fronts;
mod host;
mod idle;
pub(crate) mod input;
mod intents;
mod picture;
pub(crate) mod programs;
pub(crate) mod samples;
pub(crate) mod shell;
mod stop;
mod views;

pub(crate) use editor::area as editor_area;
pub(crate) use shell::{ask_provider, cursor_rows};

use std::any::Any;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{
    Engine, EngineHost, Event, ExitReason, Failure, FailureKind, LogLevel, MemoryPart, MemoryReport,
    MemorySite, NextStart, Payload, Reply, Request, SessionInfo, SessionOptions, Stats,
};
use bareapk_shell::{Shell, User};
use bareapk_vm::{Env, Frozen, Thrown, Vm};
use parking_lot::Mutex;

use crate::compiler::Keeper;
use crate::device::State;
use crate::launch::{self, Started};
use crate::motion::Tilt;
use crate::natives::media;
use crate::natives::os::{looper, remote};
use crate::services::activity::{self, broadcasts};
use crate::services::package::installer;
use crate::services::{clipboard, location, network, notification, shortcut, traffic};
use crate::session::{self, Session};
use crate::{Addresses, compiler, screen, sensors};

/// How long the main thread of an app may take for an answer. After this time a device says that it does not respond.
const PATIENCE: Duration = Duration::from_secs(10);

/// Longest time that an app has to save its state when the session stops.
const FAREWELL: Duration = Duration::from_secs(2);
const PAUSED: &str = "the app is paused. Send `resume` first";

/// A running app. Copies are the same one.
#[derive(Clone)]
pub struct Runtime {
    session: Arc<Session>,
    vm: Arc<Vm>,
    /// None on processors that the compiler does not know, and in copies that only run commands.
    keeper: Option<Keeper>,
    fingers: Arc<input::Fingers>,
    /// Holds the threads of the app while it is paused.
    frozen: Arc<Mutex<Option<Frozen>>>,
    next_start: Arc<Mutex<NextStart>>,
}

/// How the runtime of a session works. The results are the same with all settings.
#[derive(Clone)]
pub struct Settings {
    /// The compiler for Java code.
    pub compiler: compiler::Options,
    /// Use the start image of the platform if there is one.
    pub start_image: bool,
    /// Write the names of Java methods with machine code to `/tmp/perf-PID.map`, where the profiler of Linux looks for them.
    pub lists_code: bool,
    /// Lets the first process only serve, as after the end of the app in it, and starts the app in one beside it. Then each answer of a
    /// service goes from one process to another.
    pub only_serves: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            compiler: compiler::Options::default(),
            start_image: crate::USES_START_IMAGE,
            lists_code: false,
            only_serves: false,
        }
    }
}

impl Runtime {
    /// Starts an app, or the next process of one that runs already.
    fn begin(
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        settings: Settings,
        begin: Option<launch::Begin>,
    ) -> Result<Self, Failure> {
        let Started { session, vm, keeper } = launch::start(options, host, settings, begin)?;
        let (fingers, frozen, next_start) = Default::default();
        Ok(Self { session, vm, keeper, fingers, frozen, next_start })
    }

    /// The methods that ran often: those of the platform, then those of the app, in the form that the compiler reads.
    pub fn noted_methods(&self) -> [String; 2] {
        compiler::noted(&self.vm)
    }

    /// The main thread of the app. A request can come right after the start, when there is none yet, so this waits for it.
    fn main_thread(&self, vm: &Vm) -> Result<Arc<looper::Looper>, Failure> {
        const PAUSE: Duration = Duration::from_millis(2);
        let end = Instant::now() + PATIENCE;
        loop {
            if let Some(main) = looper::main(vm) {
                return Ok(main);
            }
            if self.session.has_ended() {
                return Err(Failure::new(FailureKind::Ended, "the session has ended"));
            }
            if Instant::now() >= end {
                return Err(Failure::new(FailureKind::Timeout, "the main thread of the app has not started"));
            }
            std::thread::sleep(PAUSE);
        }
    }

    /// Runs code on the main thread of the app and waits for its result.
    pub(crate) fn on_main<R: Send + 'static>(
        &self,
        work: impl FnOnce(&Env) -> Result<R, Thrown> + Send + 'static,
    ) -> Result<R, Failure> {
        self.on_main_of(&self.vm, work)
    }

    /// The same for the runtime of a process of the app.
    fn on_main_of<R: Send + 'static>(
        &self,
        vm: &Arc<Vm>,
        work: impl FnOnce(&Env) -> Result<R, Thrown> + Send + 'static,
    ) -> Result<R, Failure> {
        if self.frozen.lock().is_some() {
            return Err(Failure::new(FailureKind::InvalidRequest, PAUSED));
        }
        let main = self.main_thread(vm)?;
        let (tell, told) = sync_channel(1);
        main.post(move |env| {
            let result = work(env).map_err(|thrown| env.describe(env.catch(thrown)));
            // The caller may have given up.
            let _ = tell.send(result);
            Ok(())
        });
        match told.recv_timeout(PATIENCE) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(trace)) => Err(Failure::new(FailureKind::Internal, trace)),
            Err(_) => {
                self.report_silence(vm);
                let text = "the main thread of the app does not answer. The log says what it does";
                Err(Failure::new(FailureKind::Timeout, text))
            }
        }
    }

    /// Tells what the app does while it does not answer, as a phone does.
    fn report_silence(&self, vm: &Vm) {
        let threads = vm.describe_threads();
        self.log_error(format!("ANR in {}\n{threads}", self.session.app.package()));
        // The first thread is the main one, and each begins with its name in quotes.
        let main = threads.split_inclusive('\n').enumerate();
        let main = main.take_while(|(n, line)| *n == 0 || !line.starts_with('"')).map(|(_, line)| line);
        self.session.host.event(Event::NotResponding { trace: main.collect() });
    }

    fn log_error(&self, text: String) {
        self.session.log.write(0, LogLevel::Error, "ActivityManager".to_owned(), text);
    }

    /// Lets no code of the app run. The last picture stays.
    fn pause(&self) -> Result<(), Failure> {
        let mut frozen = self.frozen.lock();
        if frozen.is_none() {
            let held = self.vm.freeze();
            let failed = |e| Failure::new(FailureKind::Internal, format!("the app cannot be paused: {e}"));
            *frozen = Some(held.map_err(failed)?);
            self.session.code.freeze();
            self.session.processes.pause(true).map_err(failed)?;
            crate::web::pause(&self.vm);
        }
        Ok(())
    }

    /// The end of a process. No Java code of it calls anything after this. Its threads end, and with the last one its memory is
    /// free.
    fn retire(&self) {
        self.session.retire();
        media::silence(&self.vm);
        // Threads that stand still cannot end.
        self.resume();
        shortcut::save(&self.vm);
        if let Err(e) = self.vm.end_threads() {
            // Without memory for the end they stand still for ever, so nothing of the old process happens any more.
            self.session.log_error("ActivityManager", &format!("the threads of the old process stay: {e}"));
            if let Ok(frozen) = self.vm.freeze() {
                std::mem::forget(frozen);
            }
        }
        looper::end(&self.vm);
        self.session.code.end(&self.vm);
        crate::gl::end(&self.vm, FAREWELL);
        self.vm.os().end();
        remote::end(&self.vm);
    }

    /// The same when nothing of the process of the computer stays either.
    fn leave(&self) {
        shortcut::save(&self.vm);
        crate::gl::end(&self.vm, FAREWELL);
    }

    fn resume(&self) {
        let mut frozen = self.frozen.lock();
        crate::web::resume(&self.vm);
        self.session.code.thaw();
        *frozen = None;
        // Going on needs no memory, so it does not fail.
        let _ = self.session.processes.pause(false);
    }

    /// Tells the activities that nobody sees them any more, so that they save what they have. An app that takes too long
    /// loses it, as on a phone, and the answer is false.
    fn say_goodbye(&self) -> bool {
        let Some(main) = looper::main(&self.vm).filter(|_| !self.session.has_ended()) else { return false };
        let (tell, told) = sync_channel(1);
        main.post(move |env| activity::stack(env).close(env, tell));
        told.recv_timeout(FAREWELL).is_ok()
    }

    pub(super) fn tilt(&self, to: Tilt) {
        self.session.device.motion.tilt(to, self.vm.os().monotonic_nanos());
        self.session.processes.runtimes().iter().for_each(|vm| sensors::moved(vm));
    }

    pub(super) fn change_device(
        &self,
        change: impl FnOnce(&mut State) + Send + 'static,
    ) -> Result<Reply, Failure> {
        self.on_main(move |env| activity::stack(env).change_device(env, change))?;
        Ok(Reply::Done)
    }

    /// Native methods, services and service methods that the app used and that nobody has written, with the number of
    /// calls.
    pub fn missing(&self) -> Vec<(String, u64)> {
        [self.vm.missing(), self.session.code.missing()].concat()
    }

    /// True if the session started from a start image, see [`make_start_image`](crate::make_start_image).
    pub fn has_start_image(&self) -> bool {
        self.vm.has_start_image()
    }

    /// The types of the native objects that belong to Java objects now, and how many each one has, the largest number first.
    pub fn native_kinds(&self) -> Vec<(&'static str, usize)> {
        self.vm.native_kinds()
    }

    /// What the images for this session are made for.
    pub fn addresses(&self) -> Addresses {
        if self.vm.os().is_small() { Addresses::Bits32 } else { Addresses::Bits64 }
    }

    /// Waits until the app has drawn. False if it has not when the time is over.
    pub fn wait_for_picture(&self, limit: Duration) -> bool {
        screen::of(&self.vm).wait_for_first(limit)
    }

    /// The classes of the platform that the session has used so far, for [`make_start_image`](crate::make_start_image).
    pub fn used_classes(&self) -> String {
        self.vm.used_classes()
    }

    /// The methods of the platform that the session has called so far, for a platform without the code of the others. Each line
    /// has the name of a DEX file and the offset of the code in it.
    pub fn used_methods(&self) -> String {
        self.vm.used_methods()
    }

    /// True if the app had little new to do since the last question, so that its start is over.
    pub fn is_quiet(&self) -> bool {
        self.keeper.as_ref().is_none_or(|k| k.is_quiet())
    }

    /// What [`make_app_image`](crate::make_app_image) needs to prepare the next sessions of this app, and the file for its
    /// result. None if they would not start faster. This is for the time right after the start: an app that has an image does more
    /// later, see [`Runtime::plan_more_code`].
    pub fn plan_app_image(&self) -> Option<(String, std::path::PathBuf)> {
        self.plan(|keeper, env| !self.vm.has_app_image() && keeper.has_news(env))
    }

    /// The same, if the compiler has worked so much in this session that a file with the code pays. This costs nothing most of the
    /// time, so it can be asked now and then.
    pub fn plan_more_code(&self) -> Option<(String, std::path::PathBuf)> {
        let has_worked = self.keeper.as_ref().is_some_and(|k| k.has_worked());
        has_worked.then(|| self.plan(|keeper, env| keeper.has_news(env)))?
    }

    fn plan(&self, has_news: impl Fn(&Keeper, &Env) -> bool) -> Option<(String, std::path::PathBuf)> {
        /// To link fewer classes takes less than the maker needs to start.
        const LEAST: usize = 40;
        // The runtime can sleep, and its classes with it.
        let env = self.vm.attach("prepare", true).ok()?;
        let has_news = self.keeper.as_ref().is_some_and(|k| has_news(k, &env));
        self.vm.plan_app_image(&env, LEAST, has_news, || {
            self.keeper.as_ref().map(|k| k.notes_of_start(&env)).unwrap_or_default()
        })
    }

    /// True if the app got its classes from its image.
    pub fn has_app_image(&self) -> bool {
        self.vm.has_app_image()
    }

    /// Notes what whoever makes the files for the next start has done, for the answer about the session.
    pub fn set_next_start(&self, next: NextStart) {
        *self.next_start.lock() = next;
    }

    /// Removes what sessions made out of apps that nobody has opened for a long time.
    pub fn remove_unused_files(&self) {
        if let Some(all) = &self.session.options.made_files {
            crate::made::remove_unused(all);
        }
    }

    /// Writes down which pages of files the session has, for the next start of the app, see
    /// [`Vm::keep_pages`](bareapk_vm::Vm::keep_pages).
    pub fn keep_pages(&self) -> std::io::Result<()> {
        // A session that has rested has given most pages back, so it does not know what a start needs.
        if self.session.quiet.get().is_some_and(|quiet| quiet.has_given_back()) {
            return Ok(());
        }
        let awake = self.vm.attach("prepare", true)?;
        // It reads and writes files, and a collection must not wait for the disk.
        awake.blocking(|| self.vm.keep_pages())
    }

    /// The machine and the kernel of this process. A test sees with them if both are gone after its end.
    pub fn life(&self) -> [Weak<dyn Any + Send + Sync>; 2] {
        let machine: Arc<dyn Any + Send + Sync> = self.vm.clone();
        let kernel: Arc<dyn Any + Send + Sync> = self.vm.os().clone();
        [Arc::downgrade(&machine), Arc::downgrade(&kernel)]
    }

    /// All threads of the app with what they do and where, for whoever looks for slow or stuck code.
    pub fn threads(&self) -> String {
        self.vm.describe_threads()
    }

    /// How many classes of the session came from the image of the app.
    pub fn app_classes_used(&self) -> usize {
        self.vm.app_classes_used()
    }

    fn tap_notification(&self, id: i32, tag: Option<String>, action: Option<String>) -> Result<(), Failure> {
        let found = self.on_main(move |env| {
            let tag = tag.as_deref();
            let button = match action {
                Some(label) => match notification::find_action(env, id, tag, &label)? {
                    Some(at) => Some(at),
                    None => return Ok(false),
                },
                None => None,
            };
            notification::act(env, id, tag, button)
        })?;
        let text = "there is no notification with this number, or it has no such button";
        found.then_some(()).ok_or_else(|| Failure::new(FailureKind::InvalidRequest, text))
    }

    /// Something that the bars of the system show is another one now.
    fn show_bars(&self) {
        if self.session.options.system_bars {
            screen::of(&self.vm).show(&self.session);
        }
    }

    fn info(&self) -> SessionInfo {
        let (app, state) = (&self.session.app, self.session.device.state());
        let (width, height) = state.size();
        SessionInfo {
            package: app.package().to_owned(),
            label: app.label.clone(),
            version_name: app.manifest.version_name.clone().unwrap_or_default(),
            version_code: app.manifest.version_code,
            activity: activity::visible(&self.vm),
            width: width as u32,
            height: height as u32,
            density: state.display.density,
            orientation: state.shown_orientation(),
            paused: self.frozen.lock().is_some(),
            abi: app.abi.clone(),
            api_level: self.session.device.api,
            adb: None,
            is_secure: crate::screen::of(&self.vm).is_secure(&self.session),
            open_ports: crate::services::network::shown_ports(self.vm.os().open_ports()),
            start_image: self.vm.has_start_image(),
            app_image: self.vm.has_app_image(),
            next_start: *self.next_start.lock(),
        }
    }

    fn stats(&self) -> Stats {
        let os = self.vm.os();
        let nanos = |clock| os.clock_gettime(clock).unwrap_or_default();
        Stats {
            memory_bytes: os.private_memory(),
            resident_bytes: os.memory_use().resident,
            java_heap_bytes: self.vm.java_heap_bytes() as u64,
            cpu_ms: nanos(bareapk_os::abi::CLOCK_PROCESS_CPUTIME_ID) as u64 / 1_000_000,
            uptime_ms: os.monotonic_nanos() as u64 / 1_000_000,
            frames: screen::of(&self.vm).frames(),
            threads: crate::files::list(os, "/proc/self/task").len() as u32,
            sound_gaps: crate::natives::media::gaps(&self.vm),
            start: self.session.timeline.parts(),
            ..Stats::default()
        }
    }
}

/// What the memory of this process is used for.
fn memory(vm: &Vm) -> MemoryReport {
    // The parts take a while on a busy computer. Those of a runtime that falls asleep meanwhile are from before its sleep.
    let asleep = vm.is_packed();
    let session = session::of(vm);
    let quiet = session.as_ref().and_then(|session| session.quiet.get());
    let count = |f: fn(&crate::quiet::Quiet) -> &AtomicU32| quiet.map_or(0, |q| f(q).load(Relaxed));
    let heap = bareapk_mem::heap_use();
    let part = |p: bareapk_mem::Part| MemoryPart {
        name: p.name,
        size: p.size,
        resident: p.resident,
        dirty: p.dirty,
        promised: p.promised,
    };
    let on_card = |(name, size)| MemoryPart { name, size, ..MemoryPart::default() };
    let site = |s: bareapk_mem::Site| MemorySite { functions: s.functions, bytes: s.bytes, samples: s.notes };
    MemoryReport {
        parts: bareapk_mem::parts().into_iter().map(part).collect(),
        heap_objects: heap.objects as u64,
        heap_gaps: heap.gaps as u64,
        heap_free: heap.free as u64,
        card: screen::on_card().into_iter().map(on_card).collect(),
        rests: count(|q| &q.rests),
        asleep,
        releases: count(|q| &q.releases),
        sites: bareapk_mem::sites().into_iter().map(site).collect(),
    }
}

impl Engine for Runtime {
    fn handle(&self, request: Request) -> Result<(Reply, Payload), Failure> {
        if self.session.has_ended() {
            return Err(Failure::new(FailureKind::Ended, "the session has ended"));
        }
        // Everything else needs code of the app.
        let is_quiet = matches!(
            request,
            Request::Info
                | Request::Stats
                | Request::Memory
                | Request::Logs { .. }
                | Request::Screenshot { .. }
                | Request::Shell { .. }
                | Request::Pause
                | Request::Resume
                | Request::Stop
        );
        if !is_quiet && self.frozen.lock().is_some() {
            return Err(Failure::new(FailureKind::InvalidRequest, PAUSED));
        }
        let reply = match request {
            Request::Info => Reply::Info(self.info()),
            Request::Stats => Reply::Stats(self.stats()),
            Request::InstallAnswer { number, error } => {
                if !self.on_main(move |env| installer::host_answers(env, number, error))? {
                    let text = format!("the app did not ask for an installation with the number {number}");
                    return Err(Failure::new(FailureKind::NotFound, text));
                }
                Reply::Done
            }
            Request::Memory => Reply::Memory(memory(&self.vm)),
            Request::Logs { level, limit } => {
                Reply::Logs { lines: self.session.log.last(level, limit as usize) }
            }
            Request::Pointer { action, id, x, y, pressure } => {
                self.pointer(action, id, (x, y), pressure)?;
                Reply::Done
            }
            Request::Scroll { x, y, dx, dy } => {
                self.scroll((x, y), (dx, dy))?;
                Reply::Done
            }
            Request::CapturedMouse { dx, dy, buttons, scroll } => {
                self.captured_mouse((dx, dy), buttons, scroll)?;
                Reply::Done
            }
            Request::Key { action, code, meta } => {
                self.focus(true);
                self.key(action, code, meta)?;
                Reply::Done
            }
            Request::Text { text } => {
                self.focus(true);
                self.text(&text)?;
                Reply::Done
            }
            Request::Keyboard { down, code, meta, text } => {
                self.keyboard(down, code, meta, text)?;
                Reply::Done
            }
            Request::Compose { text } => {
                self.on_front(move |env| editor::compose(env, &text))?;
                Reply::Done
            }
            Request::Hover { at } => {
                self.hover(at);
                Reply::Done
            }
            Request::Focus { focused } => {
                self.focus(focused);
                Reply::Done
            }
            Request::Visible { visible } => {
                self.visible(visible)?;
                Reply::Done
            }
            Request::Redraw => {
                self.redraw();
                Reply::Done
            }
            Request::Icon { size, shortcut } => return self.icon(size, shortcut),
            Request::Screenshot { raw, hide_secure } => return self.screenshot(raw, hide_secure),
            Request::ViewTree => Reply::ViewTree { windows: views::read(self)? },
            Request::SetPermission { permission, granted } => {
                self.give_permission(self.session.app.clone(), permission, granted);
                Reply::Done
            }
            Request::SetBattery { percent, charging } => {
                self.session
                    .device
                    .change(|s| (s.battery_percent, s.charging) = (percent.min(100), charging));
                if broadcasts::exist(&self.vm) {
                    self.on_main(|env| broadcasts::broadcasts(env).battery_changed(env))?;
                }
                self.show_bars();
                Reply::Done
            }
            Request::SetLocation { latitude, longitude, altitude, accuracy } => {
                let position = location::Position { latitude, longitude, altitude, accuracy };
                position.check()?;
                self.session.device.change(|s| s.position = Some(position));
                self.on_main(location::changed)?;
                Reply::Done
            }
            Request::WaitForIdle { quiet_ms, timeout_ms } => {
                self.wait_for_idle(quiet_ms, timeout_ms)?;
                Reply::Done
            }
            Request::Rotate { orientation } => {
                self.change_device(move |state| state.orientation = orientation)?
            }
            Request::Tilt { right, forward } => {
                let is_angle = |v: f32| (-90.0..=90.0).contains(&v);
                if !is_angle(right) || !is_angle(forward) {
                    let text = "a tilt is between -90 and 90 degrees";
                    return Err(Failure::new(FailureKind::InvalidRequest, text));
                }
                self.tilt(Tilt { right, forward });
                Reply::Done
            }
            Request::SetAcceleration { x, y, z } => {
                let value = [x, y, z];
                if !value.iter().all(|v| v.is_finite()) {
                    let text = "an acceleration needs three numbers";
                    return Err(Failure::new(FailureKind::InvalidRequest, text));
                }
                self.session.device.motion.accelerate(value, self.vm.os().monotonic_nanos());
                self.session.processes.runtimes().iter().for_each(|vm| sensors::moved(vm));
                Reply::Done
            }
            Request::Resize { width, height, density } => {
                if width == 0 || height == 0 || density == 0 {
                    let text = "a screen needs a width, a height and a density above 0";
                    return Err(Failure::new(FailureKind::InvalidRequest, text));
                }
                self.change_device(move |state| {
                    (state.display.width, state.display.height) = (width, height);
                    state.display.density = density;
                })?
            }
            Request::FitWindow { width, height, density } => {
                if width > 0 && height > 0 && density > 0 {
                    let changes = density != self.session.device.state().display.density;
                    let all = if changes { self.with_windows() } else { Vec::new() };
                    // A process that does not answer has no say.
                    let asks = |vm: &Arc<Vm>| self.on_main_of(vm, activity::is_any_fragile).unwrap_or(false);
                    let is_fragile = all.iter().skip(1).any(asks);
                    let screen = (width, height, density);
                    self.on_main(move |env| activity::stack(env).fit_window(env, screen, is_fragile))?;
                }
                Reply::Done
            }
            Request::SetTheme { theme } => self.change_device(move |state| state.theme = theme)?,
            Request::SetLocale { locale } => self.change_device(move |state| state.locale = locale)?,
            Request::SetNetwork { network } => {
                let policy = network::policy(&network)?;
                let was_online = network::is_online(self.vm.os());
                // What starts from now on takes this one.
                self.session.set_network(network);
                // First the network, and then the app hears of it: an app that hangs must not keep the old one.
                network::change(&self.session, self.vm.os(), policy);
                // Each one has to change, also after an error of another one.
                let changes: Vec<_> = self
                    .session
                    .processes
                    .runtimes()
                    .iter()
                    .map(|vm| crate::web::network_changed(vm))
                    .collect();
                changes.into_iter().collect::<Result<(), _>>().map_err(|e| {
                    let text = format!("web pages have no network, because the change failed: {e}");
                    Failure::new(FailureKind::Internal, text)
                })?;
                for vm in self.session.processes.runtimes().iter().filter(|vm| !Arc::ptr_eq(vm, &self.vm)) {
                    if let Some(main) = looper::main(vm) {
                        main.post(move |env| network::tell_change(env, was_online));
                    }
                }
                if let Err(e) = self.on_main(move |env| network::tell_change(env, was_online)) {
                    // The change stands all the same.
                    self.session
                        .log_error("ConnectivityService", &format!("the app hears no news: {}", e.message));
                }
                Reply::Done
            }
            Request::Notifications => Reply::Notifications {
                items: match notification::of(&self.vm) {
                    Some(all) => self.on_main(move |env| all.infos(env))?,
                    None => Vec::new(),
                },
            },
            Request::TapNotification { id, tag, action } => {
                self.tap_notification(id, tag, action)?;
                Reply::Done
            }
            Request::DismissNotification { id, tag } => {
                if !self.on_main(move |env| notification::dismiss(env, id, tag.as_deref()))? {
                    let text = "there is no such notification, or it stays until the app removes it";
                    return Err(Failure::new(FailureKind::InvalidRequest, text));
                }
                Reply::Done
            }
            Request::Shortcuts => Reply::Shortcuts { items: self.on_main(shortcut::infos)? },
            Request::OpenShortcut { id } => {
                let name = id.clone();
                if !self.on_main(move |env| shortcut::open(env, &name))? {
                    let text = format!("the app has no shortcut {id:?}. `shortcuts` lists them");
                    return Err(Failure::new(FailureKind::NotFound, text));
                }
                Reply::Done
            }
            Request::Send(intent) => {
                self.send(intent)?;
                Reply::Done
            }
            Request::GetClipboard => {
                Reply::Clipboard { text: self.on_main(|env| clipboard::of(env.vm()).text(env))? }
            }
            Request::SetClipboard { text } => {
                self.on_main(move |env| clipboard::of(env.vm()).set_text(env, &text))?;
                Reply::Done
            }
            Request::Shell { command } => {
                let shell = Shell::new(Arc::new(self.clone()), User::SHELL);
                let (code, output) = shell::run_command(&shell, &command);
                Reply::Shell { code, output }
            }
            Request::Pause => {
                self.pause()?;
                Reply::Done
            }
            Request::Resume => {
                self.resume();
                Reply::Done
            }
            Request::Stop => {
                self.resume();
                self.say_goodbye();
                traffic::save(&self.vm, &self.session);
                shortcut::save(&self.vm);
                self.session.end(ExitReason::Stopped);
                Reply::Done
            }
            other => {
                let name = serde_json::to_value(&other).ok();
                let name =
                    name.as_ref().and_then(|v| v["request"].as_str()).unwrap_or("this request").to_owned();
                let text = format!("the runtime cannot do `{name}` yet");
                return Err(Failure::new(FailureKind::Unsupported, text));
            }
        };
        Ok((reply, Payload::default()))
    }
}
