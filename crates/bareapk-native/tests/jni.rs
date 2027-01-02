//! Java code and a guest library that call each other. `cargo xtask native-fixtures` builds both.

#[path = "common/java.rs"]
mod java;
#[path = "common/session.rs"]
mod session;

use bareapk_native::{Abi, user};
use bareapk_vm::Thrown;
use java::{Started, call_main, new_loader, start};
use session::APP;

/// Runs the Java program and returns what it prints.
fn run(abi: Abi, arguments: &[&str], checked: bool) -> Option<String> {
    run_in(start(abi, checked)?, arguments)
}

fn run_in(started: Started, arguments: &[&str]) -> Option<String> {
    let Started { env, jni, out, folder: _folder } = started;
    let result = call_main(&env, arguments);
    let mut text = out.text();
    if let Err(t) = result {
        text += &format!("uncaught {}", env.describe(env.catch(t)));
    }
    let mut missing = [env.vm().missing(), jni.process().unwrap().missing()].concat();
    // The program calls it once before the library has registered it.
    missing.retain(|(name, _)| name != "Jni.registered(I)I");
    assert!(missing.is_empty(), "{text}\nmissing: {missing:?}");
    Some(text)
}

fn compare(abi: Abi, checked: bool) {
    if let Some(text) = run(abi, &[], checked) {
        java::compare(&text);
    }
}

#[test]
fn java_and_guest_code_call_each_other() {
    compare(Abi::Arm64, false);
}

#[test]
fn java_and_x86_64_code_call_each_other() {
    compare(Abi::X86_64, false);
    compare(Abi::X86_64, true);
}

#[test]
fn java_and_arm32_code_call_each_other() {
    // Once, because only one runtime at a time can have 32-bit code, and the threads of the first one end late.
    compare(Abi::Arm32, true);
}

#[test]
fn a_correct_library_passes_all_checks() {
    compare(Abi::Arm64, true);
}

#[test]
fn variables_of_java_code_reach_the_c_library() {
    let Some(Started { env, jni, .. }) = start(Abi::Arm64, false) else { return };
    let set = |name: &str, value: &str, over: bool| {
        let (name, value) = (env.new_string(name)?, env.new_string(value)?);
        let descriptor = "(Ljava/lang/String;Ljava/lang/String;Z)V";
        env.call_static::<()>("android/system/Os", "setenv", descriptor, (name, value, over))
    };
    let run = || -> Result<(), Thrown> {
        set("EARLY", "before the library", true)?;
        let loader = new_loader(&env)?;
        let library = format!("{APP}/libjnifixture.so");
        let getenv = jni.symbol(&env, &library, loader, "getenv").expect("the C library has it");
        let get = |name: &str| -> Result<Option<String>, Thrown> {
            let name = jni.process().unwrap().lend_text(name).unwrap();
            let at = jni.call(&env, getenv, |_| vec![name.address()])?;
            Ok((at != 0).then(|| String::from_utf8(user::text(at).unwrap()).unwrap()))
        };
        assert_eq!(get("EARLY")?.as_deref(), Some("before the library"));
        assert_eq!(get("ANDROID_ROOT")?.as_deref(), Some("/system"));
        set("LATE", "after the library", false)?;
        assert_eq!(get("LATE")?.as_deref(), Some("after the library"));
        set("LATE", "not again", false)?;
        assert_eq!(get("LATE")?.as_deref(), Some("after the library"));
        set("LATE", "once more", true)?;
        assert_eq!(get("LATE")?.as_deref(), Some("once more"));
        let name = env.new_string("LATE")?;
        env.call_static::<()>("android/system/Os", "unsetenv", "(Ljava/lang/String;)V", (name,))?;
        assert_eq!(get("LATE")?, None);
        Ok(())
    };
    run().unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
}

/// Threads of a pool end long after their last call. Their guest stacks are packed by then, and the C library still runs on them.
#[test]
fn a_thread_ends_after_a_long_rest() {
    for abi in [Abi::X86_64, Abi::Arm64] {
        let Some(Started { env, jni, .. }) = start(abi, false) else { return };
        let library = format!("{APP}/libjnifixture.so");
        let loader = new_loader(&env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
        let getenv = jni.symbol(&env, &library, loader, "getenv").expect("the C library has it");
        let (vm, own) = (env.vm().clone(), jni.clone());
        let (called, wait_for_call) = std::sync::mpsc::channel();
        let (end, wait_for_end) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let env = vm.attach("pool", true).unwrap();
            let name = own.process().unwrap().lend_text("ANDROID_ROOT").unwrap();
            let at = own.call(&env, getenv, |_| vec![name.address()]);
            called.send(at.is_ok_and(|at| at != 0)).unwrap();
            // The thread waits for work that never comes.
            let _ = wait_for_end.recv();
        });
        assert!(wait_for_call.recv().unwrap());
        let packed = env.blocking(|| env.vm().os().memory().pack());
        assert!(packed.is_some() || !cfg!(target_os = "linux"));
        drop(end);
        env.blocking(|| thread.join()).unwrap();
    }
}

/// The first thing that some threads do is a call into the app. When they end, its destructors for data of a thread need the kernel.
#[test]
fn a_thread_ends_whose_first_step_was_a_call() {
    for abi in [Abi::X86_64, Abi::Arm64] {
        let Some(Started { env, jni, .. }) = start(abi, false) else { return };
        let library = format!("{APP}/libjnifixture.so");
        let loader = new_loader(&env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
        let find = |name: &str| jni.symbol(&env, &library, loader, name).expect("the fixture has it");
        let (keep, ends) = (find("keep_until_the_end"), find("count_ends"));
        let (vm, own) = (env.vm().clone(), jni.clone());
        let thread = std::thread::spawn(move || {
            let env = vm.attach("bridge", true).unwrap();
            own.call(&env, keep, |_| Vec::<u64>::new()).is_ok()
        });
        assert!(env.blocking(|| thread.join()).unwrap());
        assert!(jni.call(&env, ends, |_| Vec::<u64>::new()).is_ok_and(|n| n as u32 == 1));
    }
}

/// Libraries of apps free their objects with a function of their own, which Java code calls when an object is gone.
#[test]
fn a_library_frees_its_objects() {
    for abi in [Abi::X86_64, Abi::Arm64] {
        let Some(Started { env, jni, .. }) = start(abi, false) else { return };
        let library = format!("{APP}/libjnifixture.so");
        let loader = new_loader(&env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
        let find = |name: &str| jni.symbol(&env, &library, loader, name).expect("the fixture has it");
        let (free, count) = (find("free_number"), find("count_freed"));
        let class = "libcore/util/NativeAllocationRegistry";
        for object in [40i64, 2] {
            let done = env.call_static::<()>(class, "applyFreeFunction", "(JJ)V", (free as i64, object));
            done.unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
        }
        assert!(jni.call(&env, count, |_| Vec::<u64>::new()).is_ok_and(|n| n as u32 == 42));
    }
}

/// The cost of calls: `cargo test --release -p bareapk-native --test jni speed -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn speed() {
    for abi in Abi::ALL {
        let Some(started) = start(abi, false) else { continue };
        // Code of an app that calls so often is machine code.
        if let Err(e) = bareapk_jit::install(started.env.vm(), bareapk_jit::Options::default()) {
            println!("Java code is interpreted: {e}");
        }
        if let Some(text) = run_in(started, &["1000000"]) {
            println!("{}", abi.name());
            text.lines().filter(|l| l.contains(" ns")).for_each(|l| println!("{l}"));
        }
    }
}
