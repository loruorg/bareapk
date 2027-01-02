//! The end of a process, and what the first one keeps when it goes on without the app.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bareapk_control::ExitReason;
use bareapk_vm::Vm;

use super::{FAREWELL, News, PATIENCE, Running};
use crate::natives::os::{looper, remote};
use crate::services::{self, activity};
use crate::session::{Session, ShellRights};

/// Waits for something that happens in a moment.
pub(super) fn wait_while(goes_on: impl Fn() -> bool) {
    let end = Instant::now() + PATIENCE;
    while goes_on() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Ends what the app has in the first process, whose runtime goes on for the others.
pub(super) fn end_app(session: &Session, vm: &Arc<Vm>) {
    crate::natives::media::silence(vm);
    if let Err(e) = vm.end_app() {
        session.log_error("ActivityManager", &format!("the threads of {} stay: {e}", session.process));
        return session.end_for_good(ExitReason::Finished { code: 0 });
    }
    // The main thread leaves the app, and then does the work of the system, see `launch.rs`.
    if let Some(main) = looper::main(vm) {
        main.wake();
    }
    services::camera::end(vm);
    session.code.end(vm);
    crate::gl::end(vm, FAREWELL);
    crate::web::end(vm);
    crate::natives::database::abandon(vm);
    vm.os().kill_programs_of_app(PATIENCE);
    vm.os().close_files_of_app();
    session.processes.is_clear.store(true, Ordering::SeqCst);
    if let Ok(env) = vm.attach("end", true) {
        let result = remote::end_objects(&env, services::is_of_system);
        env.ignore(result);
    }
    if session.code.leave(vm, PATIENCE) {
        // SAFETY: no thread runs machine code of the app any more, and the services do not read what it has left.
        unsafe { vm.os().empty_memory_of_app() };
    }
}

/// Waits until the first process has worked on what another one has said before its end, such as the state of an activity. On a phone such
/// calls arrive before the news of the end.
fn hear_out(session: &Session) {
    const LONGEST: Duration = Duration::from_secs(1);
    let first = session.processes.first_runtime();
    if let Some(binder) = first.as_ref().and_then(|first| first.os().binder()) {
        let (pid, end) = (session.os.getpid(), Instant::now() + LONGEST);
        while binder.is_called_by(pid) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    if let Some(own) = session.other() {
        own.is_heard.store(true, Ordering::SeqCst);
    }
}

/// Takes a process away, and gives the signal that has ended it, if one did.
pub(super) fn end(mut gone: Running) -> Option<i32> {
    // Threads that stand still cannot end.
    gone.session.code.thaw();
    gone.frozen = None;
    let Running { session, vm, .. } = &gone;
    session.retire();
    if session.tests().is_some() {
        session.set_shell_rights(ShellRights::None);
    }
    session.screen.set_walls(session.os.getpid(), Vec::new());
    hear_out(session);
    // Another one with the same name can have begun already.
    if let Some(own) = session.other() {
        session.processes.forget(own);
    }
    crate::natives::media::silence(vm);
    let missed = session.other().map(|own| own.close()).unwrap_or_default();
    let left = Arc::new(activity::left(session, vm, missed));
    if let Some(own) = session.other().filter(|own| !own.has_left()) {
        if own.program().is_none() {
            session.log_death();
        }
        let (process, number) = (session.process.clone(), own.number);
        let has_crashed = own.has_crashed.get().copied().unwrap_or_default();
        session.processes.tell_all(&News::Ended { process, number, has_crashed, left });
    }
    if let Err(e) = vm.end_threads() {
        session.log_error("ActivityManager", &format!("the threads of {} stay: {e}", session.process));
        if let Ok(frozen) = vm.freeze() {
            std::mem::forget(frozen);
        }
    }
    crate::natives::database::abandon(vm);
    looper::end(vm);
    services::camera::end(vm);
    // The threads for calls of other processes wait in the kernel, and can have run machine code.
    vm.os().stop_threads();
    vm.os().kill_programs_of_app(PATIENCE);
    // The next process of the app can begin now. Only memory is left here.
    vm.os().close_files();
    if let Some(own) = session.other() {
        own.has_files.store(false, Ordering::SeqCst);
    }
    let is_gone = session.code.leave(vm, PATIENCE);
    if !is_gone {
        let (name, threads) = (&session.process, session.code.threads());
        session.log_error("ActivityManager", &format!("threads of {name} do not leave: {threads:?}"));
    }
    crate::gl::end(vm, FAREWELL);
    let (os, died_of, left) = (vm.os().clone(), session.code.died_of(), Arc::downgrade(vm));
    os.end();
    remote::end(vm);
    // The runtime goes with the last of its threads.
    drop(gone);
    let start = Instant::now();
    while left.strong_count() > 0 && start.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(5));
    }
    if is_gone && left.strong_count() == 0 {
        // SAFETY: no thread of the process is there any more, neither of Java code nor of machine code.
        unsafe { os.release() };
    } else {
        os.keep_memory();
    }
    died_of
}
