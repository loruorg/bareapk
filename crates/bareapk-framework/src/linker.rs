//! Where native libraries come from. Those of the platform are Rust code in this program, so loading one has nothing to
//! do. Those of the app are guest code.

use std::sync::Arc;

use bareapk_control::{ExitReason, LogLevel};
use bareapk_vm::{Class, Env, Method, NativeCode, NativeLinker, Ref, Thrown, Vm};

use crate::code::Code;
use crate::processes;
use crate::session::{Session, log_level};

struct Linker {
    app: Arc<Code>,
}

impl NativeLinker for Linker {
    fn find(&self, env: &Env, method: &Method) -> Option<NativeCode> {
        crate::gl::find(env, method).or_else(|| self.app.find(env, method))
    }

    fn load(&self, env: &Env, path: &str, loader: Ref, caller: Option<&Class>) -> Result<(), String> {
        if loader.is_null() || env.class_of(loader).name() == "java.lang.BootClassLoader" {
            return Ok(());
        }
        self.app.load(env, path, loader, caller)
    }

    fn variable_changed(&self, env: &Env, name: &str, value: Option<&str>) {
        self.app.variable_changed(env, name, value);
    }

    fn free_with(&self, env: &Env, function: u64, object: u64) -> Option<Result<(), Thrown>> {
        self.app.free_with(env, function, object)
    }
}

/// Connects the native code of the app with the session.
pub(crate) fn connect(vm: &Arc<Vm>, session: &Arc<Session>) {
    // The session holds the kernel, so the kernel must not hold the session.
    let log = session.log.clone();
    vm.os().set_log_sink(Box::new(move |line| {
        let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
        log.write(line.tid.into(), log_level(line.priority.into()), text(line.tag), text(line.text));
    }));
    let crash = Arc::downgrade(session);
    vm.os().set_crash_log(Box::new(move |_, report| {
        // Threads of a process that has ended lose their files before they stop. What they say of that is for nobody.
        let is_over =
            |own: &Arc<Session>| own.has_ended() || own.other().is_none() && own.processes.only_serves();
        if let Some(session) = crash.upgrade().filter(|own| !is_over(own)) {
            session.log.write(0, LogLevel::Fatal, "DEBUG".to_owned(), report.to_owned());
            session.end(ExitReason::Crashed { trace: report.to_owned() });
        }
    }));
    session.code.connect(vm, session);
    // For a second process this does nothing: the one that starts it does the same with its end.
    vm.os().on_signal(processes::hear(session, vm));
    vm.set_native_linker(Linker { app: session.code.clone() });
}
