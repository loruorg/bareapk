//! Where native libraries come from. Those of the platform are Rust code in this program, so loading one has nothing to
//! do. Those of the app are guest code.

use std::sync::Arc;

use bareapk_control::{ExitReason, LogLevel};
use bareapk_vm::{Class, Env, Method, NativeCode, NativeLinker, Ref, Vm};

use crate::code::Code;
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
        if let Some(session) = crash.upgrade() {
            session.log.write(0, LogLevel::Fatal, "DEBUG".to_owned(), report.to_owned());
            session.end(ExitReason::Crashed { trace: report.to_owned() });
        }
    }));
    session.code.connect(vm, session);
    // For a second process this does nothing: the one that starts it does the same with its end.
    let code = Arc::downgrade(&session.code);
    vm.os().on_signal(Box::new(move |signal| {
        if let Some(code) = code.upgrade() {
            code.signal(signal);
        }
    }));
    vm.set_native_linker(Linker { app: session.code.clone() });
}
