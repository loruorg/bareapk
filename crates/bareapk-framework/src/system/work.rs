//! Work of the screens that can take long, on a thread of its own. Android refuses the network on the main thread.

use bareapk_vm::{Env, Ref, Thrown};

use crate::java;
use crate::natives::os::looper;

/// What an exception says to a person.
pub(super) fn reason(env: &Env, thrown: Thrown) -> String {
    let error = env.catch(thrown);
    let message = env.call::<Ref>(error, "getLocalizedMessage", "()Ljava/lang/String;", ());
    let message = env.ignore(message.and_then(|m| java::string(env, m))).flatten();
    let name = || env.ignore(java::string(env, error)).flatten().unwrap_or_default();
    message.filter(|m| !m.is_empty()).unwrap_or_else(name)
}

/// Runs `work` beside the main thread, and `then` on the main thread with its result or the reason of its failure.
pub(super) fn apart<R: Send + 'static>(
    env: &Env,
    work: impl FnOnce(&Env) -> Result<R, Thrown> + Send + 'static,
    then: impl FnOnce(&Env, Result<R, String>) -> Result<(), Thrown> + Send + 'static,
) -> Result<(), Thrown> {
    let vm = env.vm().clone();
    let run = move || {
        let result = match vm.attach_java("system screen", true) {
            Ok(env) => work(&env).map_err(|thrown| reason(&env, thrown)),
            Err(error) => Err(error.to_string()),
        };
        if let Some(main) = looper::main(&vm) {
            main.post(move |env| then(env, result));
        }
    };
    let made = std::thread::Builder::new().name("system screen".into()).stack_size(8 << 20).spawn(run);
    made.map(drop).map_err(|e| env.throw_state(&format!("no thread for a screen of the system: {e}")))
}
