//! A runtime: one heap, one set of classes, its threads. Several can exist in one process.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, RwLockReadGuard};
use std::time::Instant;

use bareapk_dex::{Dex, Live};
use bareapk_os::Os;

use crate::class::at::At;
use crate::class::dexfile::DexFile;
use crate::class::link::{self, ArrayParents};
use crate::class::loader::{BootPath, Loader};
use crate::class::{Class, at, mirror};
use crate::compiled::ahead::{Ahead, Part};
use crate::compiled::evict::Evictions;
use crate::compiled::kept::Kept;
use crate::compiled::listing::Listing;
use crate::compiled::{CodeMemory, Compiler, Unit};
use crate::debug::Debug;
use crate::hash::Map;
use crate::hostmem::HostMemory;
use crate::image::app::AppImage;
use crate::image::format::Key;
use crate::image::load;
use crate::image::make::Maker;
use crate::image::ready::Ready;
use crate::image::roots::Roots;
use crate::interp::call::NativeLinker;
use crate::known::{Known, MirrorFields};
use crate::mem::collect::GcStats;
use crate::mem::handles::{Global, HandleTable};
use crate::mem::heap::{Heap, HeapImage};
use crate::mem::space::Space;
use crate::monitor::Monitors;
use crate::natives::icu::Icu;
use crate::peers::Peers;
use crate::registry::{NativeCode, Natives, Registry};
use crate::strings::Interned;
use crate::thread::{Attached, Threads};
use crate::{Env, Thrown};

/// How to start a runtime.
#[derive(Clone)]
pub struct Options {
    /// The folder with the platform files.
    pub image: PathBuf,
    /// The largest size of the Java heap in bytes, for an app that asks for a large one.
    pub heap_max: usize,
    /// The largest size for all others.
    pub heap_growth: usize,
    /// System properties in addition to those of the platform. They win over those.
    pub properties: Vec<(String, String)>,
    /// The value of `java.class.path`.
    pub class_path: String,
    /// Where [start images](crate::image) are. Without one for this platform and program, a runtime starts slower and works
    /// the same.
    pub start_images: Option<StartImages>,
    /// A folder for DEX files that the app has in compressed form. Without it each start unpacks them into memory.
    pub unpacked_dex: Option<PathBuf>,
    /// A folder for the [image of the app](Vm::plan_app_image). It has an effect only with a start image.
    pub app_images: Option<PathBuf>,
    /// Write the names of all machine code to `/tmp/perf-PID.map`, where `perf` looks for them. For Linux only.
    pub lists_code: bool,
    /// The Linux that the code sees.
    pub os: Arc<Os>,
}

/// The files of an image and nothing else: ICU data, time zones and configuration at the places where the platform looks
/// for them, and folders in memory for the rest. It serves tests and programs without an app. Descriptors 0 to 2 are
/// those of this process.
pub fn plain_os(image: &Path, mounts: Vec<bareapk_os::Mount>) -> bareapk_os::Result<Arc<Os>> {
    let mut config = bareapk_os::OsConfig::default();
    for (at, from) in [
        ("/system/etc", "etc"),
        ("/system/framework", "framework"),
        ("/apex/com.android.i18n/etc/icu", "icu"),
        ("/apex/com.android.tzdata/etc/tz", "tz/tz"),
        ("/apex/com.android.tzdata/etc/icu", "tz/icu"),
    ] {
        config.mounts.push(bareapk_os::Mount::host(at, bareapk_os::HostFolder::read_only(image.join(from))));
    }
    config.mounts.extend(mounts);
    let os = Os::new(config)?;
    os.use_host_streams()?;
    Ok(os)
}

/// The place of start images, and what they are for.
#[derive(Clone, Debug)]
pub struct StartImages {
    pub folder: PathBuf,
    /// What the machine code of an image depends on besides the runtime and the platform: the processor and the settings of
    /// the compiler.
    pub target: String,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("image", &self.image)
            .field("heap_max", &self.heap_max)
            .field("heap_growth", &self.heap_growth)
            .finish_non_exhaustive()
    }
}

impl Options {
    pub fn new(image: impl Into<PathBuf>, os: Arc<Os>) -> Options {
        Options {
            image: image.into(),
            heap_max: 512 << 20,
            heap_growth: usize::MAX,
            properties: Vec::new(),
            class_path: ".".into(),
            start_images: None,
            unpacked_dex: None,
            app_images: None,
            lists_code: false,
            os,
        }
    }
}

/// Why a runtime did not start.
#[derive(Debug)]
pub enum StartError {
    /// A file of the image is missing or cannot be read.
    Image {
        path: PathBuf,
        error: std::io::Error,
    },
    /// A file of the image has wrong contents.
    Damaged {
        path: PathBuf,
        reason: String,
    },
    Memory(std::io::Error),
    /// Java code of the platform failed. The text has the exception.
    Platform(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Image { path, error } => {
                write!(
                    f,
                    "cannot read {}: {error}. Make the image again or name another folder",
                    path.display()
                )
            }
            StartError::Damaged { path, reason } => write!(f, "{} is damaged: {reason}", path.display()),
            StartError::Memory(e) => write!(f, "no address space for the Java heap: {e}"),
            StartError::Platform(text) => write!(f, "the platform code did not start: {text}"),
        }
    }
}

impl std::error::Error for StartError {}

/// Work for the thread that hands dead references to their queues.
#[derive(Default)]
pub(crate) struct Tasks {
    state: Mutex<TaskState>,
    ready: Condvar,
}

#[derive(Default)]
struct TaskState {
    due: bool,
    stopped: bool,
}

impl Tasks {
    pub fn wake(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).due = true;
        self.ready.notify_all();
    }

    pub fn stop(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        self.ready.notify_all();
    }

    /// Waits for work. False if there will be none any more.
    pub fn wait(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = self.ready.wait_while(guard, |s| !s.due && !s.stopped).unwrap_or_else(|e| e.into_inner());
        s.due = false;
        !s.stopped
    }
}

/// Memory that lives as long as the runtime.
#[derive(Default)]
struct Keep(Mutex<Vec<Box<dyn Any + Send + Sync>>>);

pub struct Vm {
    /// The first field, so that its threads end before anything else goes away.
    pub(crate) compiler: OnceLock<Box<dyn Compiler>>,
    /// Machine code of loops by method and position. None means that it is not there yet.
    pub(crate) loops: Mutex<Map<(u32, u32), Option<&'static Unit>>>,
    /// In front of the heap, because its end brings the pages of the heap back.
    pub(crate) sleep: crate::sleep::Sleep,
    pub(crate) id: u64,
    pub(crate) globals: Arc<HandleTable>,
    pub(crate) weaks: Arc<HandleTable>,
    pub(crate) threads: Threads,
    pub(crate) monitors: Monitors,
    pub(crate) interned: Interned,
    pub(crate) peers: Arc<Peers>,
    pub(crate) gc_stats: Mutex<GcStats>,
    /// Who collects garbage has it, also while the app goes on.
    pub(crate) gc_turn: Mutex<()>,
    pub(crate) gc_workers: usize,
    /// Registers that are alive, by method and position, and if the call there has started.
    pub(crate) live: Mutex<Map<(u32, u32, bool), Arc<Live>>>,
    /// The ring of references that wait for their queues.
    pub(crate) pending: AtomicU32,
    pub(crate) finalizers: crate::mem::finalizers::Finalizers,
    /// Hashes of the steps that the start image has.
    pub(crate) steps_ahead: OnceLock<&'static [u32]>,
    pub(crate) tasks: Tasks,
    /// Threads that wait for a static initializer.
    pub(crate) init_gate: (Mutex<()>, Condvar),
    pub(crate) options: Options,
    classes: RwLock<Vec<&'static Class>>,
    /// How many of them the start image has.
    pub(crate) ahead_classes: AtomicUsize,
    /// How many of them were there at the last collection.
    pub(crate) old_classes: AtomicUsize,
    /// See [`Vm::check_collections`].
    pub(crate) checks_collections: AtomicBool,
    /// The interpreter marks what it runs, because no image of the app has code for that yet.
    pub(crate) marks_runs: AtomicBool,
    /// How many the table of the session has.
    loaders: Mutex<usize>,
    boot: OnceLock<&'static Loader>,
    class_class: OnceLock<&'static Class>,
    mirror_fields: OnceLock<MirrorFields>,
    static_base: AtomicU32,
    primitives: OnceLock<[&'static Class; 9]>,
    array_parents: OnceLock<ArrayParents>,
    known: OnceLock<Known>,
    missing: Mutex<BTreeMap<String, u64>>,
    pub(crate) linker: OnceLock<Box<dyn NativeLinker>>,
    /// How many DEX files the table of the session has. Java code has their numbers, which start at 1.
    dex_files: Mutex<usize>,
    pub(crate) host_memory: HostMemory,
    pub(crate) target_sdk: AtomicI32,
    pub(crate) api_level: OnceLock<Option<i32>>,
    pub(crate) environment: Mutex<Vec<(String, String)>>,
    pub(crate) icu: OnceLock<Result<&'static Icu, String>>,
    default_locale: Mutex<String>,
    /// Method handles, method types and call sites by file, table and index.
    pub(crate) dynamic: Mutex<Map<(usize, u8, u32), Global>>,
    /// Functions that free native objects. Java code has their numbers.
    free_functions: RwLock<Vec<FreeFunction>>,
    exit: OnceLock<Box<dyn Fn(i32) + Send + Sync>>,
    /// The object that ends each thread as an exception, once the runtime is over.
    pub(crate) over: OnceLock<Global>,
    /// See [`Vm::keep_garbage_while`].
    pub(crate) wait_with_garbage: OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
    daemons: AtomicBool,
    extensions: Mutex<Map<TypeIdKey, Arc<dyn Any + Send + Sync>>>,
    /// What went wrong before exceptions could be made.
    pub(crate) early_error: Mutex<Option<String>>,
    /// What a thread throws when there is no memory for an error of its own.
    pub(crate) last_error: OnceLock<Global>,
    /// When the runtime started.
    pub(crate) started: Instant,
    /// The order matters: natives and files go after the heap that names them.
    heap: Heap,
    keep: Keep,
    pub(crate) code_memory: Arc<CodeMemory>,
    /// See [`Options::lists_code`].
    pub(crate) listing: Option<Listing>,
    pub(crate) evictions: Evictions,
    pub(crate) kept: Kept,
    pub(crate) debug: Debug,
    /// The units of code of this process by the start of their code.
    pub(crate) units: RwLock<BTreeMap<u32, u32>>,
    /// Mapped files with code, by [`Part`](crate::compiled::ahead::Part).
    pub(crate) ahead: [OnceLock<Ahead>; 2],
    /// How often the units of the file had to look for something.
    pub(crate) ahead_misses: Mutex<Map<u32, u32>>,
    natives: Arc<Natives>,
    /// Only while a start image is made.
    pub(crate) maker: Option<Maker>,
    /// True while the session does the calls of its start image again.
    pub(crate) repeats_calls: AtomicBool,
    /// The key of the start image, if there is one.
    start_image: Option<Key>,
    pub(crate) app_image: OnceLock<AppImage>,
    space: Arc<Space>,
}

type TypeIdKey = TypeId;

/// A function that frees a native object by its number.
type FreeFunction = Arc<dyn Fn(&Env, i64) -> Result<(), Thrown> + Send + Sync>;

/// Numbers of functions start here, away from null and from the number for peers.
const FIRST_FREE_FUNCTION: i64 = 0x1000;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

const PRIMITIVES: &[u8; 9] = b"VZBCSIJFD";

impl Drop for Vm {
    fn drop(&mut self) {
        self.heap.activity.stop();
        // What lies in packed pages is dropped, too.
        self.bring_all_back();
    }
}

impl Vm {
    /// Starts a runtime. The calling thread becomes its main thread as long as the returned guard lives.
    pub fn start(options: Options, registry: Registry) -> Result<Attached, StartError> {
        Vm::start_with(options, registry.into(), None, |_| ())
    }

    /// The same with parts that other threads have made ready.
    pub fn start_ready(
        options: Options,
        natives: Natives,
        ready: Option<Ready>,
    ) -> Result<Attached, StartError> {
        Vm::start_with(options, natives, ready, |_| ())
    }

    /// The same with something to do before the first code runs.
    pub(crate) fn start_with(
        options: Options,
        natives: Natives,
        ready: Option<Ready>,
        first: impl FnOnce(&Vm),
    ) -> Result<Attached, StartError> {
        let natives = Arc::new(natives);
        let ahead = match load::open(&options, &natives, ready) {
            Ok(Some(memory)) => Vm::begin(options.clone(), natives.clone(), memory, None).map(Some),
            Ok(None) => Ok(None),
            Err(e) => Err(StartError::Platform(e.to_string())),
        };
        let env = match ahead {
            Ok(Some(env)) => env,
            other => {
                if let Err(e) = other {
                    eprintln!("this session starts without the start image: {e}");
                }
                let memory = Memory::new(&options)?;
                Vm::begin(options, natives, memory, None)?
            }
        };
        first(env.vm());
        crate::natives::start::run(&env).map_err(|_| env.vm().start_error(&env))?;
        env.vm().watch_heap();
        Ok(env)
    }

    /// Makes a runtime that has its first classes and has run no code.
    pub(crate) fn begin(
        options: Options,
        natives: Arc<Natives>,
        memory: Memory,
        maker: Option<Maker>,
    ) -> Result<Attached, StartError> {
        let Memory { space, files, roots, key, code, .. } = memory;
        let ahead = roots.map_or(HeapImage::default(), |r| r.heap());
        let heap = Heap::new(space.clone(), options.heap_max.min(options.heap_growth), ahead)
            .map_err(StartError::Memory)?;
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let lists_code = options.lists_code && cfg!(target_os = "linux");
        let listing = lists_code
            .then(Listing::new)
            .and_then(|made| made.inspect_err(|e| eprintln!("perf gets no names of machine code: {e}")).ok());
        let vm = Arc::new(Vm {
            compiler: OnceLock::new(),
            loops: Mutex::default(),
            id: NEXT_ID.fetch_add(1, Relaxed),
            globals: Arc::default(),
            weaks: Arc::default(),
            threads: Threads::default(),
            monitors: Monitors::default(),
            interned: Interned::default(),
            peers: Arc::default(),
            gc_stats: Mutex::default(),
            gc_turn: Mutex::default(),
            sleep: Default::default(),
            gc_workers: cores.div_ceil(2).min(4),
            live: Mutex::default(),
            pending: AtomicU32::new(0),
            finalizers: Default::default(),
            steps_ahead: OnceLock::new(),
            tasks: Tasks::default(),
            init_gate: (Mutex::new(()), Condvar::new()),
            classes: RwLock::default(),
            ahead_classes: AtomicUsize::new(0),
            old_classes: AtomicUsize::new(0),
            checks_collections: AtomicBool::new(false),
            marks_runs: AtomicBool::new(options.app_images.is_some() && key.is_some()),
            loaders: Mutex::default(),
            boot: OnceLock::new(),
            class_class: OnceLock::new(),
            mirror_fields: OnceLock::new(),
            static_base: AtomicU32::new(0),
            primitives: OnceLock::new(),
            array_parents: OnceLock::new(),
            known: OnceLock::new(),
            missing: Mutex::default(),
            linker: OnceLock::new(),
            dex_files: Mutex::default(),
            host_memory: HostMemory::default(),
            target_sdk: AtomicI32::new(0),
            api_level: OnceLock::new(),
            environment: Mutex::new(options.os.environment().to_vec()),
            icu: OnceLock::new(),
            default_locale: Mutex::new("en-US".into()),
            dynamic: Mutex::default(),
            options,
            free_functions: RwLock::default(),
            exit: OnceLock::new(),
            over: OnceLock::new(),
            wait_with_garbage: OnceLock::new(),
            daemons: AtomicBool::new(false),
            extensions: Mutex::default(),
            early_error: Mutex::default(),
            last_error: OnceLock::new(),
            started: Instant::now(),
            heap,
            keep: Keep::default(),
            code_memory: Arc::new(CodeMemory::new(space.clone()).map_err(StartError::Memory)?),
            listing,
            evictions: Evictions::default(),
            kept: Kept::default(),
            debug: Debug::default(),
            units: RwLock::default(),
            ahead: Default::default(),
            ahead_misses: Mutex::default(),
            natives,
            maker,
            repeats_calls: AtomicBool::new(false),
            start_image: key,
            app_image: OnceLock::new(),
            space,
        });
        let env = vm.attach("main", false).map_err(StartError::Memory)?;
        if let Some(code) = code {
            let _ = vm.ahead[Part::Platform as usize].set(code);
        }
        vm.read_ahead();
        vm.first_classes(&env, files, roots).map_err(|_| vm.start_error(&env))?;
        vm.list_ahead(Part::Platform);
        Ok(env)
    }

    /// Bytes of the Java heap that are in use, counted in whole blocks since the last collection. Objects of the start image
    /// do not count, because all sessions share them.
    pub fn java_heap_bytes(&self) -> usize {
        self.heap.used()
    }

    /// True while a start image is made. Then nothing of a session is there.
    pub fn makes_start_image(&self) -> bool {
        self.maker.is_some()
    }

    /// True while the session does the calls of its start image again.
    pub(crate) fn repeats_calls(&self) -> bool {
        self.repeats_calls.load(Relaxed)
    }

    /// True if this runtime uses a start image.
    pub fn has_start_image(&self) -> bool {
        self.start_image.is_some()
    }

    pub(crate) fn start_image_key(&self) -> Option<&Key> {
        self.start_image.as_ref()
    }

    fn start_error(&self, env: &Env) -> StartError {
        let early = self.early_error.lock().unwrap_or_else(|e| e.into_inner()).take();
        StartError::Platform(early.unwrap_or_else(|| env.describe_pending()))
    }

    fn first_classes(
        self: &Arc<Self>,
        env: &Env,
        files: Vec<DexFile>,
        roots: Option<&'static Roots>,
    ) -> Result<(), Thrown> {
        let too_many = || env.throw("java/lang/OutOfMemoryError", "too many DEX files or class loaders");
        let files: Option<Vec<&'static DexFile>> = files.into_iter().map(|f| self.add_dex_file(f)).collect();
        let files = files.ok_or_else(too_many)?;
        let boot = self.add_loader(None).ok_or_else(too_many)?;
        let path = BootPath { files, index: OnceLock::new() };
        if let Some(roots) = roots {
            return self.take_image(env, boot, path, roots);
        }
        let (file, def) = path
            .find(b"Ljava/lang/Class;")
            .ok_or_else(|| env.throw("java/lang/NoClassDefFoundError", "java/lang/Class"))?;
        let base = link::mirror_base(file, def)
            .map_err(|e| env.throw("java/lang/ClassFormatError", &e.to_string()))?;
        // One word in front of the static fields leads from the object to the class.
        self.static_base.store(base.next_multiple_of(4) + 4, Relaxed);
        let _ = boot.path.set(path);
        let _ = self.boot.set(boot);

        let class_class = env.find_class_static("java/lang/Class")?;
        let fields = MirrorFields::of(class_class)
            .ok_or_else(|| env.throw("java/lang/NoSuchFieldError", "a field of java.lang.Class"))?;
        let _ = self.mirror_fields.set(fields);
        let _ = self.class_class.set(class_class);
        // Superclasses come first in the list, so their objects exist when a subclass names them.
        let first: Vec<_> = self.classes().clone();
        for class in first {
            mirror::create(env, class)?;
        }
        let mut primitives = Vec::with_capacity(PRIMITIVES.len());
        for letter in PRIMITIVES {
            primitives.push(link::primitive(env, boot, *letter)?);
        }
        let _ = self.primitives.set(std::array::from_fn(|i| primitives[i]));
        let _ = self.known.set(Known::load(env)?);
        Ok(())
    }

    /// Takes the classes of a start image over. The memory of the session has them already.
    fn take_image(
        self: &Arc<Self>,
        env: &Env,
        boot: &'static Loader,
        path: BootPath,
        roots: &'static Roots,
    ) -> Result<(), Thrown> {
        let damaged =
            || env.throw("java/lang/InternalError", "the start image has no class for a primitive type");
        self.static_base.store(roots.static_base, Relaxed);
        let _ = path.index.set(roots.index.get());
        let _ = boot.path.set(path);
        let _ = boot.ahead.set(roots.by_name.get());
        let _ = self.boot.set(boot);
        let class_class = roots.class_class.get().ok_or_else(damaged)?;
        if let Some(fields) = MirrorFields::of(class_class) {
            let _ = self.mirror_fields.set(fields);
        }
        let _ = self.class_class.set(class_class);
        let classes: Vec<&'static Class> = roots.classes.get().iter().filter_map(At::get).collect();
        self.ahead_classes.store(classes.len(), Relaxed);
        *self.classes.write().unwrap_or_else(|e| e.into_inner()) = classes;
        let _ = self.interned.ahead.set(roots.strings.get());
        let primitives: Option<Vec<&'static Class>> = roots.primitives.iter().map(At::get).collect();
        let primitives = primitives.ok_or_else(damaged)?;
        let _ = self.primitives.set(std::array::from_fn(|i| primitives[i]));
        let _ = self.known.set(Known::load(env)?);
        self.pending.store(roots.pending, Relaxed);
        let _ = self.steps_ahead.set(roots.steps.get());
        self.fill_natives(roots.natives);
        roots.proxies.get().iter().try_for_each(|p| env.connect_proxy(p))?;
        env.repeat_calls(roots.calls.get()).map_err(|text| env.throw("java/lang/InternalError", &text))
    }

    /// Lets the words of the native methods of a start image lead to code that finds the right code at the first call.
    fn fill_natives(&self, count: u32) {
        let finder = self.keep(NativeCode::raw(|env, m, args| env.call_first(m, args)));
        for _ in 0..count {
            // The image was made by a session with the same limit, so there is room.
            self.space.add_native(finder);
        }
    }

    /// Looks up each class of the boot class path in the background, so later lookups are faster.
    pub(crate) fn index_boot_path(self: &Arc<Self>) {
        if self.boot_loader().path.get().is_some_and(|p| p.index.get().is_some()) {
            return;
        }
        let vm = Arc::downgrade(self);
        let build = move || {
            let Some(vm) = vm.upgrade() else { return };
            // The runtime does not fall asleep while somebody has this lock, so it does not take the new memory away.
            let _turn = vm.gc_turn.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(path) = vm.boot_loader().path.get()
                && let Err(e) = path.build_index(&vm.space)
            {
                eprintln!("no memory for the names of the platform's classes: {e}");
            }
        };
        // Without the thread, lookups stay slower and give the same answers.
        drop(std::thread::Builder::new().name("boot index".into()).spawn(build));
    }

    // --- Memory that stays ---

    pub(crate) fn keep<T: Send + Sync + 'static>(&self, value: T) -> &'static T {
        let boxed = Box::new(value);
        let p: *const T = &*boxed;
        self.keep.0.lock().unwrap_or_else(|e| e.into_inner()).push(boxed);
        // SAFETY: the box is never moved out of or dropped before the runtime, and references do not leave it.
        unsafe { &*p }
    }

    /// Moves values to the memory for class data.
    pub(crate) fn keep_all<T: Send + Sync + 'static>(&self, values: Vec<T>) -> &'static [T] {
        self.space.keep_all(values)
    }

    pub(crate) fn keep_slice<T: Copy + Send + Sync + 'static>(&self, values: &[T]) -> &'static [T] {
        self.keep_all(values.to_vec())
    }

    // --- Parts ---

    #[inline(always)]
    pub(crate) fn space(&self) -> &Space {
        &self.space
    }

    /// The range for a thread that can live longer than the runtime.
    pub(crate) fn share_space(&self) -> Arc<Space> {
        self.space.clone()
    }

    #[inline(always)]
    pub(crate) fn heap(&self) -> &Heap {
        &self.heap
    }

    pub(crate) fn natives(&self) -> &Natives {
        &self.natives
    }

    pub(crate) fn boot_loader(&self) -> &'static Loader {
        self.boot.get().expect("the boot loader exists since the start")
    }

    /// None if the session has too many.
    pub(crate) fn add_loader(&self, object: Option<crate::Global>) -> Option<&'static Loader> {
        let mut count = self.loaders.lock().unwrap_or_else(|e| e.into_inner());
        if *count >= at::MOST {
            return None;
        }
        let loader = self.keep(Loader::new(*count as u32, object));
        self.space.tables().set_loader(*count, loader);
        *count += 1;
        Some(loader)
    }

    pub(crate) fn loader(&self, id: u32) -> Option<&'static Loader> {
        self.space.tables().loader(u16::try_from(id).ok()?)
    }

    pub(crate) fn classes(&self) -> RwLockReadGuard<'_, Vec<&'static Class>> {
        self.classes.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn add_classes(&self, classes: &[&'static Class]) {
        self.classes.write().unwrap_or_else(|e| e.into_inner()).extend(classes);
    }

    pub(crate) fn add_class(&self, class: &'static Class) {
        self.classes.write().unwrap_or_else(|e| e.into_inner()).push(class);
        self.note_class(class.id);
    }

    pub(crate) fn class_class(&self) -> Option<&'static Class> {
        self.class_class.get().copied()
    }

    pub(crate) fn mirror_fields(&self) -> &MirrorFields {
        self.mirror_fields.get().expect("known as soon as `Class` objects are made")
    }

    /// Where the static fields start in a `Class` object.
    #[inline(always)]
    pub(crate) fn static_base(&self) -> u32 {
        self.static_base.load(Relaxed)
    }

    pub(crate) fn primitive(&self, letter: u8) -> Option<&'static Class> {
        let i = PRIMITIVES.iter().position(|l| *l == letter)?;
        self.primitives.get().map(|p| p[i])
    }

    pub(crate) fn primitives(&self) -> [&'static Class; 9] {
        *self.primitives.get().expect("made at the start")
    }

    pub(crate) fn array_parents(&self, env: &Env) -> Result<ArrayParents, Thrown> {
        if let Some(p) = self.array_parents.get() {
            return Ok(*p);
        }
        let object = env.find_class_static("java/lang/Object")?;
        let interfaces =
            [env.find_class_static("java/lang/Cloneable")?, env.find_class_static("java/io/Serializable")?];
        let rows = interfaces.map(|interface| crate::class::Implements::new(interface, &[]));
        let made = ArrayParents { object, interfaces, implements: self.keep_all(rows.into()) };
        Ok(*self.array_parents.get_or_init(|| made))
    }

    #[inline(always)]
    pub(crate) fn known(&self) -> &Known {
        self.known.get().expect("loaded at the start")
    }

    /// True as soon as exceptions can be made.
    pub(crate) fn is_ready(&self) -> bool {
        self.known.get().is_some()
    }

    /// Keeps a file and gives it the next number. None if the session has too many.
    pub(crate) fn add_dex_file(&self, file: DexFile) -> Option<&'static DexFile> {
        let mut count = self.dex_files.lock().unwrap_or_else(|e| e.into_inner());
        let number = *count + 1;
        if number >= at::MOST {
            return None;
        }
        file.set_number(number as u32);
        let file = self.keep(file);
        self.space.tables().set_file(number, file);
        *count = number;
        Some(file)
    }

    /// Leaves out numbers of DEX files, so that the next one gets this number or a higher one.
    pub(crate) fn skip_dex_files_to(&self, number: u32) {
        let mut count = self.dex_files.lock().unwrap_or_else(|e| e.into_inner());
        *count = (*count).max(number as usize - 1);
    }

    /// The file of a number that Java code has.
    pub(crate) fn dex_file(&self, number: i64) -> Option<&'static DexFile> {
        self.space.tables().file(u32::try_from(number).ok()?)
    }

    /// The variables of the process, with the changes of the app.
    pub fn variables(&self) -> Vec<(String, String)> {
        self.environment.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Sets what finds the code of native methods in the libraries of an app. Only the first one counts.
    pub fn set_native_linker(&self, linker: impl NativeLinker) -> bool {
        self.linker.set(Box::new(linker)).is_ok()
    }

    /// Gives a function a number that Java code can use as the address of a native function that frees objects, for
    /// example in `NativeAllocationRegistry`. For a [`Peer`](crate::Peer), use its `finalizer`.
    pub fn add_free_function(
        &self,
        f: impl Fn(&Env, i64) -> Result<(), Thrown> + Send + Sync + 'static,
    ) -> i64 {
        let mut all = self.free_functions.write().unwrap_or_else(|e| e.into_inner());
        all.push(Arc::new(f));
        FIRST_FREE_FUNCTION + (all.len() as i64 - 1) * 16
    }

    pub(crate) fn free_function(&self, number: i64) -> Option<FreeFunction> {
        let index = number.checked_sub(FIRST_FREE_FUNCTION).filter(|n| *n >= 0 && n % 16 == 0)? / 16;
        self.free_functions.read().unwrap_or_else(|e| e.into_inner()).get(index as usize).cloned()
    }

    /// Sets what `System.exit` does. Without it, the process ends. Only the first one counts.
    pub fn on_exit(&self, f: impl Fn(i32) + Send + Sync + 'static) -> bool {
        self.exit.set(Box::new(f)).is_ok()
    }

    /// Ends the process as `System.exit` does.
    pub fn exit(&self, code: i32) {
        if let Some(env) = self.current() {
            self.tell_debugger_of_end(env);
        }
        match self.exit.get() {
            Some(f) => f(code),
            None => std::process::exit(code),
        }
    }

    /// Starts the threads for finalizers and reference queues, when there is work for them the first time.
    pub(crate) fn start_daemons(self: &Arc<Self>) {
        // An image has no threads. Its references wait for the first collection of a session.
        if self.maker.is_some() || self.daemons.swap(true, Relaxed) {
            return;
        }
        let vm = self.clone();
        let start = move || {
            if let Ok(env) = vm.attach_java("daemon start", true) {
                env.ignore(env.call_static::<()>("java/lang/Daemons", "start", "()V", ()));
            }
        };
        if let Err(e) = std::thread::Builder::new().name("daemon start".into()).spawn(start) {
            eprintln!("finalizers will not run: {e}");
            self.daemons.store(false, Relaxed);
        }
    }

    /// Waits until all threads except `env` and daemons have ended.
    pub fn wait_for_threads(&self, env: &Env) {
        env.blocking(|| {
            let (lock, ended) = &self.threads.ended;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while self.threads.has_user_threads(env.tid()) {
                guard = ended.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        });
    }

    pub(crate) fn default_locale(&self) -> String {
        self.default_locale.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn set_default_locale(&self, tag: String) {
        *self.default_locale.lock().unwrap_or_else(|e| e.into_inner()) = tag;
    }

    /// The Linux of this session.
    #[inline(always)]
    pub fn os(&self) -> &Arc<Os> {
        &self.options.os
    }

    /// The folder with the platform files.
    pub fn image(&self) -> &Path {
        &self.options.image
    }

    // --- Services for other crates ---

    /// State of a crate that belongs to this runtime. It is made when it is first asked for.
    ///
    /// ```
    /// # use bareapk_vm::Vm;
    /// #[derive(Default)]
    /// struct Clipboard { text: std::sync::Mutex<String> }
    ///
    /// fn set(vm: &Vm, text: &str) { *vm.extension::<Clipboard>().text.lock().unwrap() = text.into(); }
    /// ```
    pub fn extension<T: Default + Send + Sync + 'static>(&self) -> Arc<T> {
        self.extension_or(T::default)
    }

    /// Like [`extension`](Self::extension), for state that needs arguments.
    pub fn extension_or<T: Send + Sync + 'static>(&self, make: impl FnOnce() -> T) -> Arc<T> {
        let key = TypeId::of::<T>();
        let known = self.extensions.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
        // The lock is free while `make` runs, so it can ask for other extensions.
        let found = known.unwrap_or_else(|| {
            let made: Arc<dyn Any + Send + Sync> = Arc::new(make());
            self.extensions.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_insert(made).clone()
        });
        found.downcast().unwrap_or_else(|_| unreachable!("the key is the type"))
    }

    /// The state of an extension, if somebody has asked for it before.
    pub fn known_extension<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let known =
            self.extensions.lock().unwrap_or_else(|e| e.into_inner()).get(&TypeId::of::<T>()).cloned();
        known.and_then(|any| any.downcast().ok())
    }

    /// Counts a call of something that nobody has written.
    pub fn note_missing(&self, name: &str) {
        let mut missing = self.missing.lock().unwrap_or_else(|e| e.into_inner());
        self.os().count_missing(&mut missing, name.to_owned());
    }

    /// What was called but is not written yet, with the number of calls.
    pub fn missing(&self) -> Vec<(String, u64)> {
        self.missing.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (k.clone(), *v)).collect()
    }
}

/// The memory range of a new runtime with its boot files.
pub(crate) struct Memory {
    pub space: Arc<Space>,
    pub files: Vec<DexFile>,
    /// The part with the tables of the files.
    pub tables: (u32, u32),
    pub roots: Option<&'static Roots>,
    /// The key of the image.
    pub key: Option<Key>,
    /// The machine code that belongs to the image.
    pub code: Option<Ahead>,
}

impl Memory {
    pub fn new(options: &Options) -> Result<Memory, StartError> {
        let image = &options.image;
        let space = Arc::new(Space::new(options.os.is_small()).map_err(StartError::Memory)?);
        space.tables().set_space(&space);
        let mut files = Vec::new();
        let boot = open_boot_files(&space, image)?;
        let start = space.files_end();
        for (dex, location) in boot {
            let made = DexFile::new(&space, dex, &location);
            files.push(made.map_err(|e| StartError::Damaged { path: image.into(), reason: e.to_string() })?);
        }
        let tables = (start, space.files_end());
        Ok(Memory { space, files, tables, roots: None, key: None, code: None })
    }
}

/// Maps the files of the boot class path one after another. The result is the same in each session.
pub(crate) fn open_boot_files(
    space: &Space,
    image: &Path,
) -> Result<Vec<(Dex<'static>, String)>, StartError> {
    let list = image.join("framework/boot.json");
    let text =
        std::fs::read_to_string(&list).map_err(|error| StartError::Image { path: list.clone(), error })?;
    let rows = boot_list(&text).ok_or_else(|| StartError::Damaged {
        path: list.clone(),
        reason: "it is not a list of files".into(),
    })?;
    let mut files = Vec::new();
    for (file, jar) in rows {
        let path = image.join(&file);
        let map = || {
            let file = std::fs::File::open(&path)?;
            let len = file.metadata()?.len() as usize;
            space.add_file(&file, 0, len)
        };
        let bytes = map().map_err(|error| StartError::Image { path: path.clone(), error })?;
        let made = Dex::parse_all(bytes)
            .map_err(|e| StartError::Damaged { path: path.clone(), reason: e.to_string() })?;
        files.extend(made.into_iter().map(|dex| (dex, jar.clone())));
    }
    Ok(files)
}

/// The pairs of `file` and `jar` in a list of flat objects with strings.
fn boot_list(text: &str) -> Option<Vec<(String, String)>> {
    let mut rows = Vec::new();
    for object in text.trim().strip_prefix('[')?.strip_suffix(']')?.split('}') {
        let mut strings = object.split('"').skip(1).step_by(2);
        let (mut file, mut jar) = (None, None);
        while let (Some(key), Some(value)) = (strings.next(), strings.next()) {
            match key {
                "file" => file = Some(value.to_string()),
                "jar" => jar = Some(value.to_string()),
                _ => {}
            }
        }
        if let Some(file) = file {
            rows.push((file.clone(), jar.unwrap_or(file)));
        }
    }
    (!rows.is_empty()).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list_of_boot_files() {
        let text = r#"[ {"file": "a.dex", "jar": "/x/a.jar"}, { "jar": "/x/b.jar", "file": "b.dex" } ]"#;
        let want =
            [("a.dex", "/x/a.jar"), ("b.dex", "/x/b.jar")].map(|(a, b)| (a.to_string(), b.to_string()));
        assert_eq!(boot_list(text).unwrap(), want);
        assert!(boot_list("{}").is_none());
    }
}
