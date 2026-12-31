//! Work of the screens that can take long, on a thread of its own. Android refuses the network on the main thread.

use bareapk_vm::{Env, Ref, Thrown};

use crate::java;
use crate::natives::os::looper;

/// What an exception says to a person. The log gets all of it.
pub(super) fn reason(env: &Env, thrown: Thrown) -> String {
    let error = env.catch(thrown);
    let text = (|| {
        let types = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/Throwable;)I";
        let words = (env.new_string("Files")?, env.new_string("a screen of the system has failed")?);
        env.call_static::<i32>("android/util/Log", "w", types, (words.0, words.1, error))?;
        let mut first = error;
        // A cycle of causes is possible.
        for _ in 0..8 {
            match env.call::<Ref>(first, "getCause", "()Ljava/lang/Throwable;", ())? {
                Ref::NULL => break,
                cause => first = cause,
            }
        }
        let message = java::string(env, env.call(first, "getLocalizedMessage", "()Ljava/lang/String;", ())?)?;
        let name = java::string(env, first)?;
        Ok(message.filter(|m| !m.is_empty()).or(name).unwrap_or_default())
    })();
    env.ignore(text).unwrap_or_default()
}

/// Copies an `InputStream` to an `OutputStream` and closes both.
pub(super) fn copy(env: &Env, input: Ref, output: Ref) -> Result<(), Thrown> {
    let types = "(Ljava/io/InputStream;Ljava/io/OutputStream;)J";
    env.call_static::<i64>("android/os/FileUtils", "copy", types, (input, output))?;
    env.call::<()>(output, "close", "()V", ())?;
    env.call(input, "close", "()V", ())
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
