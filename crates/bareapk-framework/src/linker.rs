//! Where native libraries come from. Those of the platform are Rust code in this program, so loading one has nothing to
//! do. Those of the app go to the loader for native code.

use std::sync::OnceLock;

use bareapk_vm::{Class, Env, Method, NativeCode, NativeLinker, Ref};

use crate::recorder;

#[derive(Default)]
pub(crate) struct Linker {
    app: OnceLock<Box<dyn NativeLinker>>,
}

impl NativeLinker for Linker {
    fn find(&self, env: &Env, method: &Method) -> Option<NativeCode> {
        let found = self.app.get().and_then(|app| app.find(env, method));
        found.or_else(|| recorder::code(env, method))
    }

    fn load(&self, env: &Env, path: &str, loader: Ref, caller: Option<&Class>) -> Result<(), String> {
        if loader.is_null() || env.class_of(loader).name() == "java.lang.BootClassLoader" {
            return Ok(());
        }
        match self.app.get() {
            Some(app) => app.load(env, path, loader, caller),
            None => Err(format!("dlopen failed: native libraries of apps are not supported yet ({path})")),
        }
    }
}
