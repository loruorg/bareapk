//! Two processes of one app: two runtimes in this host process, the second one on a kernel that comes from the first.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bareapk_jit::Options as Jit;
use bareapk_os::{Child, Os};
use bareapk_vm::{Attached, Env, Global, Kind, Options, Ref, This, Thrown, Vm};

use common::{Printed, registry, session};

const WAY: &str = "com/bareapk/test/Way";
const TEXT_TO_TEXT: &str = "(Ljava/lang/String;)Ljava/lang/String;";
const PATIENCE: Duration = Duration::from_secs(20);

/// The program `Processes` in one runtime.
struct Program {
    vm: Arc<Vm>,
    loader: Global,
}

/// How one process finds the other. Whoever ends takes itself out, or each would keep the other alive.
type Place = Arc<Mutex<Option<Arc<Program>>>>;

fn at(place: &Place) -> Option<Arc<Program>> {
    place.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

impl Program {
    fn load(env: &Env) -> Result<Arc<Program>, Thrown> {
        let types = "()Ljava/lang/BootClassLoader;";
        let boot: Ref = env.call_static("java/lang/BootClassLoader", "getInstance", types, ())?;
        let loader = env.new_object(
            "dalvik/system/PathClassLoader",
            "(Ljava/lang/String;Ljava/lang/ClassLoader;)V",
            (env.new_string("/data/app/test/programs.dex")?, boot),
        )?;
        Ok(Arc::new(Program { vm: env.vm().clone(), loader: env.global(loader) }))
    }

    /// Gives the program the way to another process.
    fn connect(&self, env: &Env, other: Place) -> Result<(), Thrown> {
        Kind::ensure(env, WAY, || {
            let ask = |other: &This<Place>, env: &Env, text: Ref| -> Result<Ref, Thrown> {
                let text = env.string(text)?;
                // The collector of this runtime does not wait for the other one.
                let answer = env.blocking(|| match at(other) {
                    Some(other) => other.call("answer", &text),
                    None => Err("the process is dead".into()),
                });
                env.new_string(&answer.map_err(|why| env.throw_state(&why))?)
            };
            Kind::new(WAY, "java/lang/Object", &["java/util/function/Function"]).method("apply", ask)
        })?;
        let way = env.new_of_kind(WAY, "()V", (), other)?;
        let class = env.find_class_in(self.loader.get(env), "Processes")?;
        env.invoke(env.method(class, "use", "(Ljava/util/function/Function;)V")?, Ref::NULL, (way,))
    }

    fn main(&self, env: &Env) -> Result<(), Thrown> {
        let class = env.find_class_in(self.loader.get(env), "Processes")?;
        let main = env.method(class, "main", "([Ljava/lang/String;)V")?;
        env.invoke(main, Ref::NULL, (env.new_string_array::<&str>(&[])?,))
    }

    /// Calls a method of the program on the thread of the caller, which can be one of another runtime. No reference goes
    /// over.
    fn call(&self, method: &str, text: &str) -> Result<String, String> {
        let run = |env: &Env| {
            let call = || {
                let class = env.find_class_in(self.loader.get(env), "Processes")?;
                let method = env.method(class, method, TEXT_TO_TEXT)?;
                env.string(env.invoke(method, Ref::NULL, (env.new_string(text)?,))?)
            };
            env.round(call).map_err(|thrown| env.describe(env.catch(thrown)))
        };
        // A call that comes back finds its own thread here.
        if let Some(env) = self.vm.current() {
            return env.managed(|| run(env));
        }
        let env = self.vm.attach_java("Binder", true).map_err(|e| e.to_string())?;
        run(&env)
    }
}

/// The platform and the folder with the program, or None without a platform.
fn places() -> Option<(PathBuf, PathBuf)> {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let folder = target.join("fixtures/java");
    assert!(folder.join("Processes.expected").exists(), "run `cargo xtask java-fixtures` first");
    Some((image, folder))
}

fn start(image: &Path, os: Arc<Os>) -> Attached {
    let mut options = Options::new(image, os);
    options.class_path = "/data/app/test/programs.dex".into();
    Vm::start(options, registry()).unwrap_or_else(|e| panic!("{e}"))
}

fn ok<T>(env: &Env, result: Result<T, Thrown>) -> T {
    result.unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))))
}

/// Collects garbage in a runtime again and again until it is dropped.
struct Collector {
    is_done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Collector {
    fn start(vm: &Arc<Vm>) -> Collector {
        vm.check_collections();
        let is_done = Arc::new(AtomicBool::new(false));
        let (vm, done) = (vm.clone(), is_done.clone());
        let work = move || {
            let env = vm.attach("collector", true).unwrap();
            while !done.load(Relaxed) {
                env.collect_garbage();
                env.blocking(|| std::thread::sleep(Duration::from_millis(1)));
            }
        };
        Collector { is_done, thread: Some(std::thread::spawn(work)) }
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.is_done.store(true, Relaxed);
        let ended = self.thread.take().map(JoinHandle::join);
        assert!(std::thread::panicking() || ended.is_none_or(|end| end.is_ok()), "the collector has failed");
    }
}

/// Ends a runtime that no thread of the caller is in, and waits until nothing of it is left.
fn end_all(vm: Arc<Vm>) {
    vm.end_threads().unwrap();
    let left = Arc::downgrade(&vm);
    drop(vm);
    let start = Instant::now();
    while left.strong_count() > 0 {
        assert!(start.elapsed() < PATIENCE, "{} threads still have the runtime", left.strong_count());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_second_process_works_beside_the_first() {
    let Some((image, folder)) = places() else { return };
    let out = Printed::default();
    let os = session(&image, &folder, &out).unwrap();
    let env = start(&image, os.clone());
    let first = ok(&env, Program::load(&env));
    let (to_first, to_second) = (Place::default(), Place::default());
    ok(&env, first.connect(&env, to_second.clone()));

    // What the second process prints goes into a pipe of the first one.
    let (read, write) = os.pipe2(bareapk_os::abi::O_CLOEXEC).unwrap();
    let child = Child {
        command_line: vec!["com.bareapk.test:other".into()],
        environment: os.environment().to_vec(),
        folder: "/".into(),
        files: vec![0, write, write],
        ..Child::default()
    };
    let (kernel, tell_end) = os.child(child).unwrap();
    os.close(write).unwrap();
    let number = kernel.getpid();
    assert_ne!(number, os.getpid());

    let (is_ready, ready) = channel();
    let (go_on, wait) = channel::<()>();
    let (place, way_back) = (to_second.clone(), to_first.clone());
    let work = move || {
        kernel.become_main_thread();
        let env = start(&image, kernel.clone());
        let vm = env.vm().clone();
        let program = ok(&env, Program::load(&env));
        ok(&env, program.connect(&env, way_back));
        let collector = Collector::start(&vm);
        *place.lock().unwrap() = Some(program.clone());
        is_ready.send(()).unwrap();
        // The first process has its own thread in here meanwhile.
        ok(&env, program.main(&env));
        env.blocking(|| wait.recv_timeout(PATIENCE).unwrap());
        env.blocking(|| {
            *place.lock().unwrap() = None;
            drop(collector);
        });
        assert!(vm.missing().is_empty(), "{:?}", vm.missing());
        drop((env, program));
        end_all(vm);
        // SAFETY: the runtime is gone with all its threads, and no other code has memory of this process.
        unsafe { kernel.release() };
        tell_end.tell(7 << 8);
    };
    let collector = Collector::start(env.vm());
    *to_first.lock().unwrap() = Some(first.clone());
    // Main threads need the stack that they have on a phone.
    let second = std::thread::Builder::new().stack_size(8 << 20).spawn(work).unwrap();
    env.blocking(|| ready.recv_timeout(PATIENCE).unwrap());

    // Both ask each other at the same time, each on its own main thread.
    for _ in 0..50 {
        let answer = env.blocking(|| at(&to_second).unwrap().call("answer", "one"));
        assert_eq!(answer.as_deref(), Ok("(((((one+++++)))))"));
    }
    let failed = env.blocking(|| at(&to_second).unwrap().call("fail", "on purpose"));
    assert!(failed.is_err_and(|why| why.starts_with("java.lang.IllegalArgumentException: on purpose")));
    go_on.send(()).unwrap();
    env.blocking(|| second.join().unwrap());

    let ended = env.blocking(|| os.wait_child(number, 0));
    assert_eq!(ended, Ok(Some((number, 7 << 8))));
    let mut buffer = [0; 200];
    let mut printed = Vec::new();
    // The pipe has an end only when the second process has closed all its files.
    while let Ok(count @ 1..) = env.blocking(|| os.read(read, &mut buffer)) {
        printed.extend_from_slice(&buffer[..count]);
    }
    let printed = String::from_utf8(printed).unwrap();
    assert!(printed.starts_with("count ") && printed.contains(" after (((((abc+++++)))))\n"), "{printed}");
    assert_eq!(out.text(), "", "the first process has printed nothing yet");

    // The first one goes on, and hears that the other is dead.
    let alone = env.round(|| first.main(&env).err().map(|thrown| env.describe(env.catch(thrown))));
    let alone = alone.unwrap_or_default();
    assert!(alone.starts_with("java.lang.IllegalStateException: the process is dead"), "{alone}");
    env.blocking(|| drop(collector));
    assert!(env.vm().missing().is_empty(), "{:?}", env.vm().missing());
    *to_first.lock().unwrap() = None;
    let vm = env.vm().clone();
    drop((env, first));
    end_all(vm);
}

/// Calls a method on a new thread, and does not wait for ever when a lock is taken.
fn take(env: &Env, program: &Arc<Program>) -> String {
    let (tell, told) = channel();
    let program = program.clone();
    std::thread::spawn(move || tell.send(program.call("take", "")));
    env.blocking(|| told.recv_timeout(PATIENCE)).expect("nobody has the locks").unwrap()
}

#[test]
fn a_runtime_goes_on_without_its_app() {
    goes_on_without_its_app(None);
}

#[test]
fn compiled_code_ends_in_the_same_way() {
    goes_on_without_its_app(Some(&Jit::eager()));
}

fn goes_on_without_its_app(jit: Option<&Jit>) {
    // The main thread does work of the system at the end of the app, or it has a lock and never leaves by itself.
    for does_work in [true, false] {
        let Some((image, folder)) = places() else { return };
        let env = start(&image, session(&image, &folder, &Printed::default()).unwrap());
        let keeper =
            jit.map(|jit| bareapk_jit::install(env.vm(), jit.clone()).map_err(|e| e.to_string()).unwrap());
        let program = ok(&env, Program::load(&env));
        assert_eq!(program.call("hold", "one").as_deref(), Ok("one"));
        let vm = env.vm().clone();
        let end = move || {
            std::thread::sleep(Duration::from_millis(50));
            vm.end_app().unwrap();
        };
        let ending = std::thread::spawn(end);
        if does_work {
            env.shielded(|| {
                env.blocking(|| ending.join().unwrap());
                assert_eq!(program.call("take", "two").as_deref(), Ok("two0"));
            });
            assert!(env.is_leaving() && program.call("take", "three").is_err());
        } else {
            assert!(program.call("spin", "two").is_err() && env.is_leaving());
            ending.join().unwrap();
        }
        let env = env.begin_again().unwrap();
        assert!(!env.is_leaving());
        // The locks are free, and no handler of the app has run.
        assert_eq!(take(&env, &program), "0");
        assert_eq!(program.call("take", "four").as_deref(), Ok("four0"));
        let vm = env.vm().clone();
        drop((env, program, keeper));
        end_all(vm);
    }
}
