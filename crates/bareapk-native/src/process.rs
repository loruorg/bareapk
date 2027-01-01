//! The guest side of a session: one Linux process with Android's own linker and C library in it.
//!
//! The linker of the platform is a guest program here, not a part of this crate. It has the rules that apps depend on:
//! namespaces, search paths, versions of symbols, packed relocations, thread-local storage, the order of constructors, texts of
//! errors, and `dlopen` out of an APK. A second linker in Rust would have to be equal in all of this, and `libc.so` would still
//! need its private interface to it. The price is a start of a few milliseconds.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use bareapk_os::abi::*;
use bareapk_os::{Errno, Fd, Neighbor, Os, fault};
use parking_lot::{Condvar, Mutex, RwLock};

use crate::abi::{Abi, LEAVE};
use crate::cpu::Cpu;
use crate::elf::{Builder, Header, Loaded, Symbol};
use crate::engine::Shared;
use crate::keeper::{self, Keeper};
use crate::program::{Commands, Next};
use crate::signal::{self, Info, Signals};
use crate::thread::{Exit, Thread, ThreadLink};
use crate::user;

/// A function of the host that guest code calls. Arguments are in the registers of the thread.
pub type HostFunction = Box<dyn Fn(&mut Thread) -> Result<(), Exit> + Send + Sync>;

/// Numbers of `HLT` that the thread loop itself understands.
pub mod gate {
    /// A guest function that the host has called returns.
    pub const RETURN: u16 = 0;
    /// The linker has done its work, and the program begins.
    pub const START: u16 = 1;
    /// A thread that was made for the host is ready.
    pub const PARK: u16 = 2;
    /// The C library makes a system call, see `x86::direct::calls`. No stub has this number.
    pub const CALL: u16 = 3;
    /// First number for functions.
    pub const FIRST: u16 = 16;
}

const FUNCTIONS: usize = 1 << 16;
const MAIN_STACK: usize = 8 << 20;
const STACK_GUARD: usize = 1 << 20;

/// Functions of the linker that the host calls.
const HIDDEN: &[&str] = &["dlopen", "dlsym", "dlerror", "android_update_LD_LIBRARY_PATH"];
/// The place in the first program where the linker puts their addresses.
const IMPORTS: &str = "host_imports";

/// Search paths of the linker. A phone makes this file when it starts, from the modules that it has. Here all libraries of the
/// platform are in one namespace, and those of the app get their own when they are loaded.
const LINKER_CONFIG: &str = "\
dir.system = /system/bin/
dir.system = /data
[system]
namespace.default.isolated = false
namespace.default.visible = true
namespace.default.search.paths = /system/${LIB}
namespace.default.search.paths += /apex/com.android.i18n/${LIB}
namespace.default.search.paths += /vendor/${LIB}
";

/// `HWCAP` bits of arm64: what the guest processor can do.
const HWCAP: u64 = 1 // fp
    | 1 << 1 // asimd
    | 1 << 3 // aes
    | 1 << 4 // pmull
    | 1 << 5 // sha1
    | 1 << 6 // sha2
    | 1 << 7 // crc32
    | 1 << 8 // atomics
    | 1 << 12 // asimdrdm
    | 1 << 15 // lrcpc
    | 1 << 16 // dcpop
    | 1 << 20; // asimddp

/// `HWCAP` bits of 32-bit Arm: half words, Thumb, fast multiplication, floating point (v3, v4, with 32 registers), DSP, NEON,
/// thread register, division in both forms, 64-bit atomics.
const HWCAP_ARM32: u64 = 1 << 1
    | 1 << 2
    | 1 << 4
    | 1 << 6
    | 1 << 7
    | 1 << 12
    | 1 << 13
    | 1 << 15
    | 1 << 16
    | 1 << 17
    | 1 << 18
    | 1 << 19
    | 1 << 20;

pub(crate) fn hwcap(abi: Abi) -> u64 {
    match abi {
        Abi::Arm64 => HWCAP,
        Abi::X86_64 => crate::x86::features(),
        Abi::Arm32 => HWCAP_ARM32,
    }
}

/// Why the native side of a session did not start, or a library did not load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeError {
    /// A file of the platform is missing or damaged.
    Platform {
        path: String,
        reason: String,
    },
    /// The text of `dlerror`.
    Library(String),
    /// The guest ended while it was started.
    Ended(Exit),
    Os(Errno),
}

impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NativeError::Platform { path, reason } => {
                write!(f, "{path}: {reason}. Make the platform folder again")
            }
            NativeError::Library(text) => f.write_str(text),
            NativeError::Ended(Exit::Signal { report, .. }) => {
                write!(f, "guest code crashed while it started\n{report}")
            }
            NativeError::Ended(e) => write!(f, "guest code ended early: {e:?}"),
            NativeError::Os(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for NativeError {}

impl From<Errno> for NativeError {
    fn from(e: Errno) -> NativeError {
        NativeError::Os(e)
    }
}

impl From<Exit> for NativeError {
    fn from(e: Exit) -> NativeError {
        NativeError::Ended(e)
    }
}

/// Hears the code when the guest ends the process.
pub type OnExit = Box<dyn Fn(i32) + Send + Sync>;

/// The code of a process, which it has in common with the copies that `fork` makes of it, and what is known about it.
pub(crate) struct Code {
    abi: Abi,
    pub engine: Shared,
    keeper: Option<Keeper>,
    /// The code of the C library, whose allocator tags addresses on arm64. Start and end.
    tagging: RwLock<[u64; 2]>,
    functions: Functions,
    next_function: AtomicU16,
    /// Start of the stubs, one for each number of a function.
    stubs: u64,
    /// Start and end of the linker of the platform.
    linker: OnceLock<[u64; 2]>,
    symbols: RwLock<HashMap<String, u64>>,
    libraries: Mutex<HashMap<String, Arc<Loaded>>>,
    options: Start,
    pub hosted: crate::hostlib::Hosted,
}

pub struct Process {
    os: Arc<Os>,
    pub(crate) code: Arc<Code>,
    pub(crate) signals: Signals,
    pub(crate) threads: Mutex<HashMap<i32, Arc<ThreadLink>>>,
    pub(crate) timers: crate::syscall::timers::Timers,
    pub(crate) deputies: crate::deputy::Deputies,
    /// A guest thread that only makes others. Whoever needs one borrows it.
    maker: Mutex<Option<Thread>>,
    /// The context of the main thread, until that thread asks for it.
    main: Mutex<Option<Thread>>,
    exit: OnceLock<i32>,
    /// The signal that has ended the process.
    pub(crate) died_of: OnceLock<i32>,
    /// Threads of the host that run threads which the guest has made.
    made: (Mutex<usize>, Condvar),
    /// A program that the app has started, so it can put another program in its own place.
    pub(crate) is_program: AtomicBool,
    pub(crate) next: Mutex<Option<Next>>,
    /// True while no guest code may run. Threads that are frozen wait for the end of it.
    frozen: (AtomicBool, Mutex<()>, Condvar),
    /// Calls and options that nobody has written yet, with their number of uses.
    missing: Mutex<BTreeMap<String, u64>>,
    /// Called with the code when the guest ends the process.
    on_exit: Mutex<Option<OnExit>>,
    pub(crate) system_calls: AtomicU64,
    /// Why the program ends itself, for the crash report.
    abort_message: Mutex<Option<String>>,
    /// Memory that the host lends to a guest with 32 bits.
    pub(crate) pool: crate::loan::Pool,
    /// Set when the process works for a runtime.
    pub(crate) jni: OnceLock<Arc<crate::jni::Runtime>>,
}

/// Functions of the host by their number. Few of the numbers are in use, so they have memory in parts.
#[derive(Default)]
struct Functions([OnceLock<Box<[OnceLock<HostFunction>; PART]>>; FUNCTIONS / PART]);

const PART: usize = 2048;

impl Functions {
    fn set(&self, n: u16, f: HostFunction) {
        let part = self.0[n as usize / PART].get_or_init(|| Box::new([const { OnceLock::new() }; PART]));
        let _ = part[n as usize % PART].set(f);
    }

    fn get(&self, n: u16) -> Option<&HostFunction> {
        self.0[n as usize / PART].get()?[n as usize % PART].get()
    }
}

/// The parts of the session that the guest program starts with.
#[derive(Clone, Debug, Default)]
pub struct Start {
    /// The processor type of the program. The kernel of the session must have the files of the same type.
    pub abi: Abi,
    /// All variables. Without a list, the program gets those of the session.
    pub environment: Option<Vec<(String, String)>>,
    /// Libraries that the program needs beside the C library.
    pub needed: Vec<String>,
    /// What [`Process::execute`] gives as the name of the program, when that is not its path.
    pub name: Option<String>,
    /// Arguments of [`Process::execute`], without the name of the program.
    pub arguments: Vec<String>,
    /// Programs of the platform that the host runs when the guest starts them.
    pub commands: Option<Arc<dyn Commands>>,
    /// Never translates guest code. For comparisons, because it is slow.
    pub interpret_only: bool,
    /// Translates all guest code before it runs for the first time. For tests, because it is slow too.
    pub translate_all: bool,
    /// Where translations of libraries stay from session to session. Only the user and the app may write there, because the
    /// files have machine code.
    pub code_folder: Option<PathBuf>,
}

/// A thread that the guest has made and that has not ended yet.
pub(crate) struct Made(Arc<Process>);

impl Drop for Made {
    fn drop(&mut self) {
        *self.0.made.0.lock() -= 1;
        self.0.made.1.notify_all();
    }
}

/// What the copies of a process say to it.
struct Relative(Weak<Process>);

impl Neighbor for Relative {
    fn look_up(&self) {
        if let Some(process) = self.0.upgrade() {
            process.threads.lock().values().for_each(|t| t.look_up());
        }
    }

    fn code_changed(&self, range: Range<usize>) {
        if let Some(process) = self.0.upgrade() {
            process.code.engine.invalidate(range.start as u64..range.end as u64);
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // It ends when there is no process any more.
        self.code.engine.wake_writer();
    }
}

impl Process {
    /// Starts the guest side, on any thread. The main thread of the session gets the main context from [`attach`](Self::attach).
    pub fn start(os: Arc<Os>, start: &Start) -> Result<Arc<Process>, NativeError> {
        let process = Process::new(os, start)?;
        let abi = start.abi;
        let mut program = Builder::new(abi.machine());
        program.interpreter = Some(abi.linker().to_owned());
        // The interface to namespaces was in `libdl.so` before it had its own library.
        let libraries = ["libc.so", "libdl.so", "libdl_android.so"].into_iter();
        let there = |name: &&str| process.os.stat(format!("{}/{name}", abi.library_folder())).is_ok();
        program.needed = libraries.filter(there).map(str::to_owned).collect();
        program.needed.extend(start.needed.iter().cloned());
        program.code = process.jump_code(process.gate_address(gate::START));
        // Before Android 8, these functions are in the linker and in no file, so only the linker can tell where.
        let hidden = if there(&"libdl_android.so") { &[][..] } else { HIDDEN };
        let word = abi.word();
        program.imports = hidden.iter().zip(0..).map(|(n, i)| ((*n).to_owned(), word * i)).collect();
        program.data = vec![0; hidden.len() * word as usize];
        program.objects = vec![(IMPORTS.to_owned(), 0, program.data.len() as u64)];
        process.os.add_file(abi.program(), program.build(), 0o755)?;
        let cpu = process.load_program(abi.program(), start)?;
        // A thread that has made the session and then left has taken the main task with it.
        let task = process.os.thread(process.os.getpid()).unwrap_or_else(|| process.os.new_thread("main"));
        let mut main = Thread::new(process.clone(), task, cpu);
        match main.run() {
            Exit::Gate(gate::START) => {}
            other => return Err(NativeError::Ended(other)),
        }
        let name = abi.program().rsplit('/').next().unwrap_or_default();
        if let Some(Symbol::At(at)) = process.library(name).and_then(|l| l.symbol(IMPORTS)) {
            for (name, i) in hidden.iter().zip(0..) {
                process.remember_symbol("libdl.so", name, main.read_address(at + word * i)?);
            }
        }
        let maker = main.make_thread(process.os.new_thread("maker"))?;
        *process.maker.lock() = Some(maker);
        *process.main.lock() = Some(main);
        Ok(process)
    }

    /// Runs a guest program from its start to its end, as `execve` does, with the calling thread as its main thread. `path` is a
    /// guest path.
    pub fn execute(os: Arc<Os>, path: &str, start: &Start) -> Result<(Arc<Process>, Exit), NativeError> {
        os.become_main_thread();
        let process = Process::new(os, start)?;
        let exit = process.main_thread(path, start)?.run();
        process.keep_code();
        Ok((process, exit))
    }

    /// Loads a program. The calling thread is to run it.
    pub(crate) fn main_thread(self: &Arc<Process>, path: &str, start: &Start) -> Result<Thread, NativeError> {
        let cpu = self.load_program(path, start)?;
        Ok(Thread::new(self.clone(), self.os.task(), cpu))
    }

    /// Keeps translations for the next start.
    pub(crate) fn keep_code(&self) {
        if self.code.keeper.is_some() {
            keeper::save(self);
        }
    }

    /// Writes the translations of libraries, and uses the files from now on. The thread that keeps them does this when the app
    /// stands still. False when some thread runs code at this moment, and on systems where the change saves no memory.
    pub fn move_translations(&self) -> bool {
        self.code.keeper.is_some() && keeper::save(self) && self.code.engine.move_to_files(0)
    }

    pub(crate) fn new(os: Arc<Os>, start: &Start) -> Result<Arc<Process>, NativeError> {
        fault::install();
        let abi = start.abi;
        if !abi.is_wide() {
            bareapk_os::window::open()?;
        }
        let size = FUNCTIONS * abi.stub_size() as usize;
        // It is common to all copies of the process, as the functions are.
        // SAFETY: a new mapping, which lives as long as the session.
        let stubs =
            unsafe { os.mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0)? } as u64;
        os.memory().set_name(stubs as usize, size, "[anon:host functions]");
        let engine = Shared::new(abi, stubs..stubs + size as u64, start);
        let keeps = engine.keeps() && !start.interpret_only;
        let keeper = start.code_folder.as_deref().filter(|_| keeps).and_then(Keeper::new);
        let code = Code {
            abi,
            engine,
            keeper,
            tagging: RwLock::default(),
            functions: Functions::default(),
            next_function: AtomicU16::new(gate::FIRST),
            stubs,
            linker: OnceLock::new(),
            symbols: RwLock::default(),
            libraries: Mutex::default(),
            options: start.clone(),
            hosted: Default::default(),
        };
        let process = Process::with(os, Arc::new(code));
        process.code.engine.prepare(&process.os, start.code_folder.as_deref());
        if start.interpret_only {
            process.code.engine.interpret_only();
        }
        if start.translate_all {
            process.code.engine.translate_all();
        }
        if process.code.keeper.is_some() {
            keeper::start(&process);
        }
        for n in [gate::RETURN, gate::START, gate::PARK] {
            process.write_stub(n)?;
        }
        if let Some(leave) = process.code.engine.way_out() {
            user::write(stubs + LEAVE as u64 * abi.stub_size(), leave)?;
            // SAFETY: the range is the new mapping from above. Guest code jumps into it.
            unsafe { process.os.mprotect(stubs as usize, size, PROT_READ | PROT_WRITE | PROT_EXEC)? };
        }
        if abi == Abi::Arm32 {
            process.map_helpers()?;
        }
        process.describe_processor()?;
        process.add_name_service()?;
        process.os.add_file("/linkerconfig/ld.config.txt", LINKER_CONFIG.into(), 0o644)?;
        Ok(process)
    }

    fn with(os: Arc<Os>, code: Arc<Code>) -> Arc<Process> {
        Arc::new(Process {
            os,
            code,
            signals: Signals::default(),
            threads: Mutex::default(),
            timers: Default::default(),
            deputies: Default::default(),
            maker: Mutex::new(None),
            main: Mutex::new(None),
            exit: OnceLock::new(),
            died_of: OnceLock::new(),
            made: Default::default(),
            is_program: AtomicBool::new(false),
            next: Mutex::new(None),
            frozen: Default::default(),
            missing: Mutex::default(),
            on_exit: Mutex::new(None),
            system_calls: AtomicU64::new(0),
            abort_message: Mutex::new(None),
            pool: Default::default(),
            jni: OnceLock::new(),
        })
    }

    /// A program with the code and the signal handlers of this one. `os` has a copy of the memory.
    pub(crate) fn copy(&self, os: Arc<Os>) -> Result<Arc<Process>, Errno> {
        let copy = Process::with(os, self.code.clone());
        copy.signals.put(self.signals.all());
        copy.begin_program();
        copy.describe_processor()?;
        Ok(copy)
    }

    /// The process is a program beside the app, so it can have copies.
    pub(crate) fn begin_program(self: &Arc<Process>) {
        self.is_program.store(true, Ordering::Relaxed);
        self.os.take_turns(Arc::new(Relative(Arc::downgrade(self))));
    }

    pub fn os(&self) -> &Arc<Os> {
        &self.os
    }

    pub fn abi(&self) -> Abi {
        self.code.abi
    }

    /// Maps the page of the kernel with functions for 32-bit Arm. It belongs to the program, as the window does, because
    /// another session can run its code already.
    fn map_helpers(&self) -> Result<(), NativeError> {
        use crate::a32::helpers::{PAGE, SIZE, page};
        static IS_THERE: Mutex<bool> = Mutex::new(false);
        let at = user::host(PAGE as u64) as usize;
        let mut is_there = IS_THERE.lock();
        if !*is_there {
            let how = MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED;
            // SAFETY: the range lies in the window for guests, in a part that a runtime does not use, and nobody has it yet.
            unsafe {
                self.os.mmap(at, SIZE, PROT_READ | PROT_WRITE, how, -1, 0)?;
                user::write_bytes(at as u64, &page())?;
                self.os.mprotect(at, SIZE, PROT_READ | PROT_EXEC)?;
            }
            *is_there = true;
        }
        self.os.memory().note(at, SIZE, PROT_READ | PROT_EXEC, "[vectors]");
        Ok(())
    }

    /// Code of a program that jumps to an address.
    fn jump_code(&self, to: u64) -> Vec<u8> {
        match self.abi() {
            // `ldr x16, address; br x16; address`.
            Abi::Arm64 => {
                let mut code = [0x5800_0050u32, 0xd61f_0200].map(u32::to_le_bytes).concat();
                code.extend(to.to_le_bytes());
                code
            }
            // `jmp [address]`, and the address behind it.
            Abi::X86_64 => {
                let mut code = vec![0xff, 0x25, 0, 0, 0, 0];
                code.extend(to.to_le_bytes());
                code
            }
            // `ldr pc, address; address`.
            Abi::Arm32 => [0xe51f_f004, to as u32].map(u32::to_le_bytes).concat(),
        }
    }

    fn describe_processor(&self) -> Result<(), Errno> {
        let abi = self.abi();
        self.os.add_synthetic("/proc/cpuinfo", move |os| {
            let mut s = String::new();
            if abi == Abi::X86_64 {
                return crate::x86::cpuinfo(os.cpu_count()).into_bytes();
            }
            if abi == Abi::Arm32 {
                for i in 0..os.cpu_count() {
                    s += &format!(
                        "processor\t: {i}\nmodel name\t: ARMv8 Processor rev 0 (v8l)\nBogoMIPS\t: 38.40\n\
                         Features\t: half thumb fastmult vfp edsp neon vfpv3 tls vfpv4 idiva idivt vfpd32 lpae\n\
                         CPU implementer\t: 0x41\nCPU architecture: 8\nCPU variant\t: 0x1\nCPU part\t: 0xd0b\n\
                         CPU revision\t: 0\n\n"
                    );
                }
                return s.into_bytes();
            }
            for i in 0..os.cpu_count() {
                s += &format!(
                    "processor\t: {i}\nBogoMIPS\t: 38.40\nFeatures\t: fp asimd aes pmull sha1 sha2 crc32 atomics asimdrdm \
                     lrcpc dcpop asimddp\nCPU implementer\t: 0x41\nCPU architecture: 8\nCPU variant\t: 0x1\n\
                     CPU part\t: 0xd0b\nCPU revision\t: 0\n\n"
                );
            }
            s.into_bytes()
        })
    }

    /// Maps a program as the kernel does. Returns the base, the header and the path of its interpreter.
    fn map(&self, path: &str) -> Result<(u64, Header, Option<String>), NativeError> {
        let bad = |reason: String| NativeError::Platform { path: path.to_owned(), reason };
        let os = &self.os;
        let fd = os.open(path, O_RDONLY | O_CLOEXEC, 0).map_err(|e| bad(e.message().to_owned()))?;
        let mut head = vec![0; 4096];
        let n = os.pread(fd, &mut head, 0)?;
        let h = Header::parse(&head[..n]).map_err(|e| bad(e.to_string()))?;
        if h.machine != self.abi().machine() {
            let name = self.abi().name();
            return Err(bad(format!("it is for processor type {}, not for {name}", h.machine)));
        }
        let (from, to) = h.span().ok_or_else(|| bad("it has nothing to load".to_owned()))?;
        let len = (to - from) as usize;
        let interpreter = match h.interpreter() {
            Some((at, len)) => {
                let mut b = vec![0; len.min(256) as usize];
                let n = os.pread(fd, &mut b, at as i64)?;
                Some(String::from_utf8_lossy(&b[..n]).trim_end_matches('\0').to_owned())
            }
            None => None,
        };
        // SAFETY: the first mapping is new, or at the fixed place of a program that comes before everything else. The others
        // replace parts of it.
        let base = unsafe {
            let place = if h.fixed { MAP_FIXED } else { 0 };
            let anon = MAP_PRIVATE | MAP_ANONYMOUS;
            let wanted = match (h.fixed, self.abi().is_wide()) {
                (false, _) => 0,
                (true, true) => from,
                (true, false) => user::host(from),
            };
            let base = os.mmap(wanted as usize, len, 0, anon | place, -1, 0)? as u64;
            let bias = base.wrapping_sub(from);
            for s in h.loads() {
                let slack = s.vaddr & 4095;
                let at = bias.wrapping_add(s.vaddr - slack);
                let file_end = bias.wrapping_add(s.vaddr + s.filesz);
                let end = bias.wrapping_add(s.vaddr + s.memsz);
                if s.filesz > 0 {
                    let offset = (s.offset - slack) as i64;
                    let len = (s.filesz + slack) as usize;
                    os.mmap(at as usize, len, s.prot(), MAP_PRIVATE | MAP_FIXED, fd, offset)?;
                    if s.prot() & PROT_EXEC != 0 {
                        self.loaded(fd, offset as u64, at..at + len as u64)?;
                    }
                }
                let page_end = file_end.next_multiple_of(4096);
                if s.memsz > s.filesz && s.prot() & PROT_WRITE != 0 && s.filesz > 0 {
                    // What the file has behind the segment does not belong to it.
                    user::write_bytes(file_end, &vec![0; (page_end - file_end) as usize])?;
                }
                let from = if s.filesz > 0 { page_end } else { at };
                if end > from {
                    let len = (end - from) as usize;
                    os.mmap(from as usize, len, s.prot(), MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0)?;
                }
            }
            base
        };
        os.close(fd)?;
        Ok((base, h, interpreter))
    }

    /// Loads the program and the linker, and builds the first stack.
    fn load_program(&self, path: &str, start: &Start) -> Result<Cpu, NativeError> {
        let os = &self.os;
        let (base, h, interpreter) = self.map(path)?;
        // A static program begins at once.
        let (linker, entry) = match interpreter {
            Some(i) => {
                let (linker, h, _) = self.map(&i)?;
                let (from, to) = h.span().unwrap_or_default();
                let _ = self.code.linker.set([linker, linker + to - from]);
                (linker, linker + h.entry)
            }
            None => (0, base - h.span().map_or(0, |s| s.0) + h.entry),
        };

        // SAFETY: a new mapping, whose lower part stays closed, so that a stack that grows too far does not reach others.
        let stack = unsafe {
            let anon = MAP_PRIVATE | MAP_ANONYMOUS | MAP_STACK;
            let guard = os.mmap(0, STACK_GUARD + MAIN_STACK, 0, anon, -1, 0)?;
            os.mprotect(guard + STACK_GUARD, MAIN_STACK, PROT_READ | PROT_WRITE)?;
            guard + STACK_GUARD
        };
        os.memory().set_name(stack, MAIN_STACK, "[stack]");
        let mut top = (stack + MAIN_STACK) as u64 - 4096;
        let mut push = |b: &[u8]| {
            top -= b.len() as u64;
            user::write_bytes(top, b).map(|()| top)
        };
        let mut text = |s: &str| push(&[s.as_bytes(), &[0]].concat());
        let file = text(path)?;
        let mut arguments = vec![text(start.name.as_deref().unwrap_or(path))?];
        for a in &start.arguments {
            arguments.push(text(a)?);
        }
        let platform = text(self.abi().platform())?;
        let mut variables = vec![];
        for (k, v) in start.environment.as_deref().unwrap_or(os.environment()) {
            variables.push(text(&format!("{k}={v}"))?);
        }
        let mut random = [0; 16];
        os.getrandom(&mut random);
        let random = push(&random)?;
        let id = os.identity();
        let auxv: [(u64, u64); 19] = [
            (3, base + h.phoff),
            (4, if self.abi().is_wide() { 56 } else { 32 }),
            (5, h.segments.len() as u64),
            (6, 4096),
            (7, linker),
            (8, 0),
            (9, base - h.span().map_or(0, |s| s.0) + h.entry),
            (11, id.uid as u64),
            (12, id.uid as u64),
            (13, id.gid as u64),
            (14, id.gid as u64),
            (15, platform),
            (16, hwcap(self.abi())),
            (17, 100),
            (23, 0),
            (25, random),
            (31, file),
            (33, self.code.engine.clocks()),
            (0, 0),
        ];
        let mut words = vec![arguments.len() as u64];
        words.extend(&arguments);
        words.push(0);
        words.extend(&variables);
        words.push(0);
        let auxv: Vec<u64> = auxv.iter().flat_map(|(k, v)| [*k, *v]).collect();
        let word = self.abi().word() as usize;
        os.set_auxv(auxv.iter().flat_map(|w| w.to_le_bytes().into_iter().take(word)).collect());
        words.extend(auxv);
        let word = self.abi().word() as usize;
        let sp = (top - (words.len() * word) as u64) & !15;
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes().into_iter().take(word)).collect();
        user::write_bytes(sp, &bytes)?;
        os.set_start_stack(sp);
        os.set_program(path);

        let mut cpu = Cpu::default();
        self.abi().set_sp(&mut cpu, sp);
        cpu.pc = if self.abi().is_wide() { entry } else { entry as u32 as u64 };
        Ok(cpu)
    }

    fn write_stub(&self, n: u16) -> Result<(), Errno> {
        user::write_bytes(self.code.stubs + n as u64 * self.abi().stub_size(), &self.abi().stub(n))
    }

    /// The address that guest code calls for a number of a function.
    pub fn gate_address(&self, n: u16) -> u64 {
        self.code.stubs + n as u64 * self.abi().stub_size()
    }

    /// Gives a function of the host an address that guest code can call.
    pub fn add_function(&self, f: HostFunction) -> Result<u64, Errno> {
        let n = self.code.next_function.fetch_add(1, Ordering::Relaxed);
        // The counter would begin again with the numbers of the gates.
        if n < gate::FIRST || n == u16::MAX {
            self.code.next_function.store(u16::MAX, Ordering::Relaxed);
            return Err(Errno::ENOSPC);
        }
        self.code.functions.set(n, f);
        self.write_stub(n)?;
        Ok(self.gate_address(n))
    }

    pub(crate) fn function(&self, n: u16) -> Option<&HostFunction> {
        self.code.functions.get(n)
    }

    /// Makes a guest context for the calling thread of the host, so that it can call guest functions.
    pub fn attach(self: &Arc<Process>) -> Result<Thread, NativeError> {
        let task = self.os.task();
        if task.tid() == self.os.getpid()
            && let Some(main) = self.main.lock().take()
        {
            return Ok(main);
        }
        let mut maker = self.maker.lock();
        let maker = maker.as_mut().ok_or(NativeError::Os(Errno::ESRCH))?;
        maker.make_thread(task)
    }

    /// The loaded library whose path ends in `/name`.
    fn library(&self, name: &str) -> Option<Arc<Loaded>> {
        let mut known = self.code.libraries.lock();
        if let Some(l) = known.get(name) {
            return Some(l.clone());
        }
        let areas = self.os.memory().areas();
        let mut found = areas.iter().filter(|a| a.file && a.offset == 0);
        let a = found.find(|a| a.name.rsplit('/').next() == Some(name))?;
        let l = Arc::new(Loaded::at(a.start as u64)?);
        known.insert(name.to_owned(), l.clone());
        Some(l)
    }

    /// A symbol of a platform library that is loaded from the start: `libc.so` or `libdl.so`.
    pub(crate) fn find_symbol(&self, library: &str, name: &str) -> Result<Symbol, NativeError> {
        if let Some(a) = self.code.symbols.read().get(&format!("{library}:{name}")) {
            return Ok(Symbol::At(*a));
        }
        let missing = || NativeError::Platform {
            path: format!("{}/{library}", self.abi().library_folder()),
            reason: format!("it has no symbol {name}"),
        };
        self.library(library).and_then(|l| l.symbol(name)).ok_or_else(missing)
    }

    pub(crate) fn remember_symbol(&self, library: &str, name: &str, address: u64) {
        self.code.symbols.write().insert(format!("{library}:{name}"), address);
    }

    /// The guest wants the process to end.
    pub(crate) fn exit(&self, code: i32) {
        if self.exit.set(code).is_err() {
            return;
        }
        // Threads that run or wait notice it soon. Threads in functions of the host go on until they come back.
        for t in self.threads.lock().values() {
            t.poke();
        }
        if let Some(f) = &*self.on_exit.lock() {
            f(code);
        }
    }

    /// Sends a signal to the process.
    pub(crate) fn signal(self: &Arc<Process>, info: Info) {
        let threads = self.threads.lock();
        let link = threads.get(&self.os.getpid()).or_else(|| threads.values().next()).cloned();
        drop(threads);
        if let Some(link) = link {
            signal::send(self, &link, info);
        }
    }

    /// Ends the process as a signal from outside does it that no handler sees.
    pub(crate) fn kill(&self, signal: i32) {
        // The first reason counts.
        if self.exit_code().is_none() {
            let _ = self.died_of.set(signal);
        }
        self.exit(128 + signal);
    }

    /// The options that it has started with, which its children get too.
    pub(crate) fn start_options(&self) -> &Start {
        &self.code.options
    }

    /// Counts a thread that the guest makes, until the result goes away.
    pub(crate) fn count_thread(self: &Arc<Process>) -> Made {
        *self.made.0.lock() += 1;
        Made(self.clone())
    }

    /// Waits until all threads have ended that the guest has made. Without a limit, it also comes back when somebody ends the
    /// process. False when some are left.
    pub(crate) fn wait_for_threads(&self, limit: Option<Duration>) -> bool {
        let until = limit.map(|l| Instant::now() + l);
        let mut left = self.made.0.lock();
        while *left > 0 {
            match until {
                Some(until) => {
                    if self.made.1.wait_until(&mut left, until).timed_out() {
                        break;
                    }
                }
                None if self.exit_code().is_some() => break,
                // The end of the process does not tell this queue.
                None => drop(self.made.1.wait_for(&mut left, Duration::from_millis(100))),
            }
        }
        *left == 0
    }

    /// The names of the threads that have a context of the process.
    pub(crate) fn context_names(&self) -> Vec<String> {
        self.threads.lock().values().map(|thread| thread.task.name()).collect()
    }

    /// Waits until no thread of the host has a context of the process any more. False when some are left.
    pub(crate) fn wait_for_contexts(&self, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while !self.threads.lock().is_empty() {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.wait_for_threads(Some(until.saturating_duration_since(Instant::now())))
    }

    /// Ends the process from outside, also one that is frozen. Its threads end when they notice it.
    pub fn end(&self) {
        self.exit(0);
        self.thaw();
        // These two hold the process.
        let (maker, main) = (self.maker.lock().take(), self.main.lock().take());
        drop((maker, main));
    }

    /// Lets no guest code run until [`thaw`](Self::thaw). Threads stop a little later, each at its next jump. One that waits
    /// in a system call stays there.
    pub fn freeze(&self) {
        self.frozen.0.store(true, Ordering::SeqCst);
        self.threads.lock().values().for_each(|t| t.look_up());
    }

    pub fn thaw(&self) {
        let guard = self.frozen.1.lock();
        self.frozen.0.store(false, Ordering::SeqCst);
        drop(guard);
        self.frozen.2.notify_all();
    }

    /// Waits as long as the process is frozen.
    pub(crate) fn wait_for_thaw(&self) {
        if self.frozen.0.load(Ordering::Relaxed) {
            let mut guard = self.frozen.1.lock();
            while self.frozen.0.load(Ordering::SeqCst) {
                self.frozen.2.wait(&mut guard);
            }
        }
    }

    /// The code that the guest has ended with.
    pub fn exit_code(&self) -> Option<i32> {
        self.exit.get().copied()
    }

    pub fn set_on_exit(&self, f: OnExit) {
        *self.on_exit.lock() = Some(f);
    }

    /// Notes something that the guest wanted and that does not exist here.
    pub fn note_missing(&self, what: impl Into<String>) {
        self.os.count_missing(&mut self.missing.lock(), what.into());
    }

    /// Everything that was missing so far, with counts.
    pub fn missing(&self) -> Vec<(String, u64)> {
        self.missing.lock().iter().map(|(k, v)| (k.clone(), *v)).collect()
    }

    /// True when a part of the range could be run until now.
    pub(crate) fn code_in(&self, at: u64, len: u64) -> bool {
        self.os.memory().any(at as usize, len as usize, PROT_EXEC)
    }

    /// Notes a change of the memory map. Code from before must not run again when its place got other contents.
    pub(crate) fn mapped(&self, at: u64, len: u64, had_code: bool) {
        if had_code {
            self.code.engine.invalidate(at..at.saturating_add(len));
        }
    }

    pub(crate) fn is_in_linker(&self, at: u64) -> bool {
        self.code.linker.get().is_some_and(|[from, to]| (*from..*to).contains(&at))
    }

    /// The guest has mapped code of a file.
    pub(crate) fn loaded(&self, fd: Fd, offset: u64, range: Range<u64>) -> bareapk_os::Result<()> {
        let path = self.os.file(fd)?.path();
        let platform = path.starts_with("/system/") || path.starts_with("/apex/");
        let is_c_library = platform && path.ends_with("/libc.so");
        if is_c_library {
            self.code.engine.watch_library(range.clone());
            if cfg!(target_arch = "x86_64") && self.abi() == Abi::Arm64 {
                *self.code.tagging.write() = [range.start, range.end];
            }
        }
        if let Some(keeper) = &self.code.keeper
            // Such files are made anew for each session, and have almost no code.
            && !self.os.is_in_memory(fd)?
        {
            keeper.open(&self.code.engine, &self.os.fstat(fd)?, offset, range, is_c_library);
        }
        Ok(())
    }

    /// Pieces of code that this session has translated itself.
    pub fn translations(&self) -> usize {
        self.code.engine.translations()
    }

    pub(crate) fn tagging(&self) -> [u64; 2] {
        *self.code.tagging.read()
    }

    /// Notes why the program is about to end itself. Only the first reason counts.
    pub(crate) fn set_abort_message(&self, text: &str) {
        self.abort_message.lock().get_or_insert_with(|| text.to_owned());
    }

    pub(crate) fn abort_message(&self) -> Option<String> {
        self.abort_message.lock().clone()
    }

    /// Number of system calls that guest code has made.
    pub fn system_call_count(&self) -> u64 {
        self.system_calls.load(Ordering::Relaxed)
    }

    /// How many of them have cost a signal. Only code that runs directly has such ones.
    pub fn refused_call_count(&self) -> u64 {
        self.code.engine.signals()
    }
}
