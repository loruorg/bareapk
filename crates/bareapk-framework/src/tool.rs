//! Programs of Java that a shell starts with `app_process`. Each has a runtime beside those of the app, without an application and an
//! activity thread, and calls the services of the first process.

use bareapk_shell::JavaProgram;
use bareapk_vm::{Env, Ref, Thrown};

use crate::session::Session;

/// Runs `main` and waits for the threads that it has started.
pub(crate) fn run(env: &Env, session: &Session, program: &JavaProgram) -> Result<(), Thrown> {
    env.round(|| {
        env.run_steps(crate::start::STEPS)?;
        let runtime =
            env.call_static("dalvik/system/VMRuntime", "getRuntime", "()Ldalvik/system/VMRuntime;", ())?;
        env.call::<()>(runtime, "setTargetSdkVersion", "(I)V", (session.device.api as i32,))
    })?;
    let loader = env.call_static::<Ref>(
        "java/lang/ClassLoader",
        "getSystemClassLoader",
        "()Ljava/lang/ClassLoader;",
        (),
    )?;
    let class = env.find_class_in(loader, &program.class.replace('.', "/"))?;
    let Some(main) = env.find_method(class, "main", "([Ljava/lang/String;)V").filter(|main| main.is_static())
    else {
        let text = format!("no static method \"{}.main([Ljava/lang/String;)V\"", program.class);
        return Err(env.throw("java/lang/NoSuchMethodError", &text));
    };
    env.invoke::<()>(main, Ref::NULL, (env.new_string_array(&program.arguments)?,))?;
    env.vm().wait_for_threads(env);
    Ok(())
}
