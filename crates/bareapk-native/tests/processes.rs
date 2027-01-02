//! Two processes of an app with machine code: two runtimes in this program, the second one on a kernel that comes from the first.

#[path = "common/java.rs"]
mod java;
#[path = "common/session.rs"]
mod session;

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bareapk_native::{Abi, Jni};
use bareapk_os::{Child, Os};
use bareapk_vm::{Env, Kind, This, Vm};
use java::{Printed, Started, call_main, new_loader, start, start_on};
use session::APP;

const PATIENCE: Duration = Duration::from_secs(30);

/// What the thread of the second process works with.
struct Second<'a> {
    env: &'a Env,
    jni: &'a Arc<Jni>,
    out: &'a Printed,
    /// The code with which the process wants to end.
    ends: Receiver<i32>,
}

/// Runs a second process beside that of `first` on a thread of its own, from its start to its end.
fn beside<R: Send>(
    first: &Env,
    abi: Abi,
    work: impl FnOnce(Second<'_>) -> R + Send,
    meanwhile: impl FnOnce(i32),
) -> (i32, i32, R) {
    let os = first.vm().os();
    let child =
        Child { command_line: vec!["org.example:other".into()], folder: "/".into(), ..Child::default() };
    let (kernel, end) = os.child(Child { environment: os.environment().to_vec(), ..child }).unwrap();
    let number = kernel.getpid();
    let run = move || {
        kernel.become_main_thread();
        let (env, jni, out) = start_on(&kernel, abi, true);
        let (code, ends) = channel();
        env.vm().on_exit(move |with| {
            let _ = code.send(with);
        });
        let hears = jni.clone();
        end.on_signal(Box::new(move |signal| hears.signal(signal)));
        let result = work(Second { env: &env, jni: &jni, out: &out, ends });
        let vm = env.vm().clone();
        drop(env);
        finish(&vm, &jni, &kernel);
        end.tell(jni.died_of().unwrap_or(7 << 8));
        result
    };
    std::thread::scope(|s| {
        // Main threads need the stack that they have on a phone.
        let thread = std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, run).unwrap();
        meanwhile(number);
        let result = first.blocking(|| thread.join().unwrap());
        let ended = first.blocking(|| os.wait_child(number, 0)).unwrap().unwrap();
        assert_eq!(ended.0, number);
        (number, ended.1, result)
    })
}

/// Takes a process away, and looks that nothing of it stays.
fn finish(vm: &Arc<Vm>, jni: &Jni, kernel: &Os) {
    vm.end_threads().unwrap();
    assert!(jni.end(PATIENCE, || ()), "a thread of the machine code is still there");
    kernel.stop_threads();
    // SAFETY: no thread of the process is there any more, neither of Java code nor of machine code.
    unsafe { kernel.release() };
    assert!(kernel.memory().areas().is_empty());
}

fn main_of(env: &Env) {
    call_main(env, &[]).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
}

/// The address of a function in the library of the program.
fn function(env: &Env, jni: &Jni, name: &str) -> u64 {
    let loader = new_loader(env).unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
    jni.symbol(env, &format!("{APP}/libjnifixture.so"), loader, name).unwrap()
}

fn call(env: &Env, jni: &Jni, function: u64, arguments: &[u64]) -> Option<u64> {
    jni.call(env, function, |_| arguments.to_vec()).map_err(|t| env.catch(t)).ok()
}

#[test]
fn both_run_the_same_library() {
    for abi in [Abi::Arm64, Abi::X86_64] {
        let Some(Started { env, out, .. }) = start(abi, false) else { return };
        // Each library counts from zero, which the program sees in its own results.
        let (_, status, text) = beside(
            &env,
            abi,
            |second| {
                main_of(second.env);
                second.out.text()
            },
            |_| main_of(&env),
        );
        java::compare(&text);
        java::compare(&out.text());
        assert_eq!(status, 7 << 8);
    }
}

/// What another process needs for a call of `getpid` in one.
type Process = (Arc<Vm>, Arc<Jni>, u64);
/// How machine code of one process reaches the other on its own thread.
type Way = Box<dyn Fn(&Env) + Send + Sync>;

#[test]
fn one_thread_goes_through_both() {
    for abi in [Abi::Arm64, Abi::X86_64] {
        let Some(Started { env, jni, .. }) = start(abi, false) else { return };
        let ((tell, told), (release, released)) = (channel::<()>(), channel::<()>());
        let place: Arc<Mutex<Option<Process>>> = Arc::default();
        let (own, other, mine) = (function(&env, &jni, "getpid"), place.clone(), place.clone());
        let (first_vm, first_jni) = (env.vm().clone(), jni.clone());
        let numbers = Arc::new(Mutex::new(vec![]));
        let seen = numbers.clone();
        // Machine code of the first process calls Java, that calls the second process, and its code calls back.
        let way: Way = Box::new(move |env: &Env| {
            env.blocking(|| {
                let (vm, jni, getpid) = other.lock().unwrap().clone().unwrap();
                let there = vm.attach_java("Binder", true).unwrap();
                let number = call(&there, &jni, getpid, &[]);
                let back = there.blocking(|| {
                    let env = first_vm.current().unwrap();
                    env.managed(|| call(env, &first_jni, own, &[]))
                });
                seen.lock().unwrap().push((number, back, call(&there, &jni, getpid, &[])));
            });
        });
        let work = move |second: Second<'_>| {
            let getpid = function(second.env, second.jni, "getpid");
            *mine.lock().unwrap() = Some((second.env.vm().clone(), second.jni.clone(), getpid));
            tell.send(()).unwrap();
            second.env.blocking(|| released.recv_timeout(PATIENCE).unwrap());
            mine.lock().unwrap().take();
        };
        let (number, ..) = beside(&env, abi, work, |_| {
            env.blocking(|| told.recv_timeout(PATIENCE).unwrap());
            // The thread has a context in the second process, which ends with it. So it is one that ends before.
            let (vm, jni) = (env.vm().clone(), jni.clone());
            let calls = move || {
                let env = vm.attach_java("calls", true).unwrap();
                let apply = |way: &This<Way>, env: &Env| (**way)(env);
                let name = "com/bareapk/test/Way";
                let made = Kind::ensure(&env, name, || {
                    Kind::new(name, "java/lang/Object", &["java/lang/Runnable"]).method("run", apply)
                });
                let way = made.and_then(|_| env.new_of_kind(name, "()V", (), way));
                let way = way.unwrap_or_else(|t| panic!("{}", env.describe(env.catch(t))));
                let known = function(&env, &jni, "Java_Jni_known");
                for _ in 0..50 {
                    let result =
                        jni.call(&env, known, |java| vec![jni.interfaces().0, 0, 1, java.local(way)]);
                    assert_eq!(result.map_err(|t| env.describe(env.catch(t))), Ok(711));
                }
            };
            let thread = std::thread::Builder::new().stack_size(8 << 20).spawn(calls).unwrap();
            env.blocking(|| thread.join().unwrap());
            release.send(()).unwrap();
        });
        let pid = env.vm().os().getpid() as u64;
        let expected = (Some(number as u64), Some(pid), Some(number as u64));
        assert_eq!(*numbers.lock().unwrap(), vec![expected; 50]);
    }
}

#[test]
fn the_end_of_one_leaves_the_other() {
    for abi in [Abi::Arm64, Abi::X86_64] {
        let Some(Started { env, jni, out, .. }) = start(abi, false) else { return };
        let ours = function(&env, &jni, "getppid");
        let before = call(&env, &jni, ours, &[]);
        let crash = |name: &'static str| {
            move |second: Second<'_>| {
                let function = if name.is_empty() { 8 } else { function(second.env, second.jni, name) };
                // A mask without any signal, for the function that waits.
                let nothing = second.jni.process().unwrap().lend(vec![0; 8]).unwrap();
                let result = call(second.env, second.jni, function, &[nothing.address()]);
                (result, second.ends.recv_timeout(PATIENCE).unwrap())
            }
        };
        let (_, status, result) = beside(&env, abi, crash("abort"), |_| {});
        assert_eq!((status, result), (6, (None, 134)));
        // It jumps to an address where nothing is.
        function(&env, &jni, "abort");
        let (_, status, result) = beside(
            &env,
            abi,
            |second| {
                function(second.env, second.jni, "abort");
                crash("")(second)
            },
            |_| {},
        );
        assert_eq!((status, result), (11, (None, 139)));
        // The first process ends one that waits in machine code.
        let (_, status, result) = beside(&env, abi, crash("sigsuspend"), |number| {
            env.blocking(|| std::thread::sleep(Duration::from_millis(300)));
            env.vm().os().signal_child(number, 9).unwrap();
        });
        assert_eq!((status, result), (9, (None, 137)));
        assert_eq!(call(&env, &jni, ours, &[]), before);
        main_of(&env);
        java::compare(&out.text());
    }
}
