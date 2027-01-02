//! The Linux that Android apps see in BareAPK: files, descriptors, pipes, sockets, epoll and shared memory on every host.
//!
//! An [`Os`] is the kernel of one session. It has no global state, so several can live in one process. Its methods are the
//! system calls: they take Linux flags (see [`abi`]) and fail with Linux error numbers ([`Errno`]) on macOS, Windows and Linux.
//!
//! ```
//! use bareapk_os::{Os, OsConfig, abi::*};
//!
//! let os = Os::new(OsConfig::default())?;
//! let fd = os.open("/tmp/hello", O_CREAT | O_RDWR, 0o600)?;
//! os.write(fd, b"hi")?;
//! assert_eq!(os.stat("/tmp/hello")?.size, 2);
//! os.close(fd)?;
//! # Ok::<(), bareapk_os::Errno>(())
//! ```
//!
//! Blocking calls sleep in the calling host thread. [`Task::interrupt`] and [`Os::interrupt_fd`] end them with `EINTR`.

pub mod abi;
mod actor;
mod behind;
pub mod binder;
mod child;
mod clock;
mod config;
mod context;
mod errno;
mod event;
pub mod fault;
mod fd;
mod fence;
mod file;
mod fresh;
pub mod fs;
mod futex;
mod given;
mod groups;
mod hardware;
mod inotify;
mod locks;
mod mem;
mod mounts;
pub mod net;
#[cfg(any(target_os = "wasi", test))]
#[cfg_attr(not(target_os = "wasi"), allow(dead_code))]
mod own_files;
mod parker;
mod pipe;
mod poll;
pub mod priority;
mod proc;
mod processors;
mod props;
mod remote;
mod share;
mod shared_file;
mod shm;
mod stops;
mod stream;
mod sysinfo;
mod thing;
mod tty;
mod usage;
pub mod user;
mod wait;
mod waits;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::Mutex;

pub use actor::{Actor, act_as};
pub use behind::{on_its_way, save, wait_for_saves, work_behind};
pub use child::{Child, ChildEnd, SignalSink, WNOHANG, WNOWAIT};
pub use clock::{NANOS, PhoneClock, PhoneStart, Time};
pub use config::{AndroidLayout, Identity, Mount, MountSource, OsConfig, PROGRAMS};
pub use context::{FIRST_APP, context_of};
pub use errno::{Errno, Result};
pub use fd::Fd;
pub use file::{DirEntry, OpenFile, Stat, StatFs};
pub use fs::host::HostFolder;
pub use fs::memory::MadeFile;
pub use fs::synthetic::{Content, Sink};
pub use given::{Given, GivenFile};
pub use hardware::{Core, Hardware};
pub use locks::Obstacle;
pub use mem::{Area, Memory, Neighbor, window};
pub use mounts::source_of;
pub use net::{
    Connection, Control, Interface, LogLine, LogSink, Lookup, NetworkPolicy, Proxy, ProxyKind, Received,
    Traffic,
};
pub use net::{OpenPort, OpenPorts, PortSink, SockAddr, UnixAddr};
pub use poll::{EpollEvent, PollFd};
pub use remote::Remote;
pub use share::{CountObjects, ProcessMemory};
pub use shared_file::patiently;
pub use stops::{GOES_ON, STOPPED, WCONTINUED, WUNTRACED};
pub use sysinfo::{MemoryUse, SysInfo, Uname};
pub use thing::Thing;
pub use usage::{Usage, usage};
pub use wait::{Task, deadline_after};
pub use waits::watch_waits;

/// Gets the number of the signal and the report when guest code crashes.
pub type CrashLog = Box<dyn Fn(i32, &str) + Send + Sync>;

/// The kernel of one session.
pub struct Os {
    pub(crate) me: Weak<Os>,
    pub(crate) identity: Identity,
    /// The app has started this program, and it is not a process of the app itself.
    pub(crate) is_child: bool,
    /// A copy of a process that has not started a program. Its parent waits for it.
    pub(crate) is_copy: bool,
    pub(crate) family: Arc<child::Family>,
    pub(crate) children: Arc<child::Children>,
    pub(crate) fds: fd::FdTable,
    pub(crate) locks: Arc<locks::LockTable>,
    /// Another program goes on in this process, with its locks.
    pub(crate) has_next: AtomicBool,
    pub(crate) behind: behind::Behind,
    /// Only for an app that has no data at its start.
    pub(crate) fresh: OnceLock<Arc<fresh::Fresh>>,
    pub(crate) limits: Mutex<[(u64, u64); 16]>,
    pub(crate) tasks: wait::Tasks,
    pub(crate) clocks: clock::Clocks,
    pub(crate) mounts: fs::Mounts,
    pub(crate) root_fs: Arc<fs::memory::MemoryFs>,
    /// Files that only this process sees, in the place of those of the platform.
    pub(crate) own_fs: Arc<fs::memory::MemoryFs>,
    pub(crate) proc_fs: Arc<fs::synthetic::SyntheticFs>,
    pub(crate) sys_fs: Arc<fs::synthetic::SyntheticFs>,
    pub(crate) dev_fs: Arc<fs::synthetic::SyntheticFs>,
    /// Guest path of the current folder. The root is the empty string.
    pub(crate) cwd: Mutex<String>,
    pub(crate) umask: AtomicU32,
    pub(crate) memory: Memory,
    pub(crate) futexes: futex::Futexes,
    /// For words in memory that the process has in common with its copies.
    pub(crate) common_futexes: OnceLock<Arc<futex::Futexes>>,
    /// For words in files that related processes have mapped, each at an address of its own.
    pub(crate) file_futexes: Arc<futex::Futexes>,
    pub(crate) fifos: Arc<pipe::Fifos>,
    /// The calls between the processes of an app, and the part of this one.
    pub(crate) binders: Arc<binder::Hub>,
    pub(crate) binder: OnceLock<Arc<binder::Binder>>,
    pub(crate) watchers: Arc<inotify::Watchers>,
    pub(crate) storage_changes: Arc<AtomicU64>,
    pub(crate) net: Arc<net::Net>,
    pub(crate) temp_dir: PathBuf,
    pub(crate) boot_id: [u8; 16],
    pub(crate) uname: Uname,
    /// The phone that all processes of the session belong to. Without one, the kernel tells what the computer has.
    pub(crate) hardware: Arc<OnceLock<Arc<dyn Hardware>>>,
    /// When the first process of the family began.
    pub(crate) began: std::time::Instant,
    /// The files that the phone has of its own, with their paths without links.
    pub(crate) given: Mutex<Vec<(String, GivenFile)>>,
    pub(crate) command_line: Mutex<Vec<String>>,
    pub(crate) auxv: Mutex<Vec<u8>>,
    pub(crate) start_stack: AtomicU64,
    /// Somebody hears the app, so its threads for sound run before others.
    pub(crate) is_heard: AtomicBool,
    pub(crate) crash_log: Mutex<Option<CrashLog>>,
    pub(crate) objects: Mutex<Option<share::CountObjects>>,
    pub(crate) environment: Vec<(String, String)>,
    pub(crate) props: Arc<props::Properties>,
    pub(crate) props_file: Arc<props::AreaFile>,
}

impl Os {
    /// Ends the kernel of a session whose process is gone: no call waits any more, so its threads can end. The processes that
    /// it has started end too.
    pub fn end(&self) {
        self.stop_threads();
        self.kill_children();
    }

    /// No call waits any more, so the threads of a process that is gone can end.
    pub fn stop_threads(&self) {
        self.tasks.end();
        self.end_signals();
        if let Some(binder) = self.binder.get() {
            binder.end();
        }
    }

    /// Ends the call in which each thread waits with `EINTR`, or its next one.
    pub fn interrupt_threads(&self) {
        self.tasks.list().iter().for_each(|task| task.interrupt());
    }

    /// True after [`Os::stop_threads`].
    pub fn has_ended(&self) -> bool {
        self.tasks.has_ended()
    }

    /// Starts the kernel of a session.
    pub fn new(config: OsConfig) -> Result<Arc<Os>> {
        let identity = config.identity;
        let mut boot_id = [0; 16];
        sysinfo::fill_random(&mut boot_id);
        let os = Arc::new_cyclic(|me: &Weak<Os>| Os {
            me: me.clone(),
            is_child: false,
            is_copy: false,
            family: Arc::default(),
            children: Arc::default(),
            fds: fd::FdTable::default(),
            locks: Arc::default(),
            has_next: AtomicBool::new(false),
            behind: behind::Behind::default(),
            fresh: OnceLock::new(),
            limits: Mutex::new(sysinfo::default_limits()),
            tasks: wait::Tasks::new(identity.pid),
            clocks: clock::Clocks::new(config.clock),
            mounts: fs::Mounts::default(),
            root_fs: fs::memory::MemoryFs::new(0o755, 0, 0),
            own_fs: fs::memory::MemoryFs::new(0o755, 0, 0),
            proc_fs: proc::proc_fs(identity.pid),
            sys_fs: proc::sys_fs(),
            dev_fs: fs::synthetic::dev(),
            cwd: Mutex::default(),
            umask: AtomicU32::new(0o077),
            memory: Memory::new(&config.uname.machine),
            futexes: futex::Futexes::new(),
            common_futexes: OnceLock::new(),
            file_futexes: Arc::new(futex::Futexes::new()),
            fifos: Arc::default(),
            binders: Arc::default(),
            binder: OnceLock::new(),
            watchers: Arc::default(),
            storage_changes: Arc::default(),
            net: Arc::default(),
            temp_dir: config.temp_dir,
            boot_id,
            uname: config.uname,
            hardware: Arc::new(config.hardware.map_or_else(OnceLock::new, OnceLock::from)),
            began: std::time::Instant::now(),
            given: Mutex::default(),
            command_line: Mutex::default(),
            auxv: Mutex::default(),
            start_stack: AtomicU64::new(0),
            is_heard: AtomicBool::new(false),
            crash_log: Mutex::new(None),
            objects: Mutex::new(None),
            environment: config.environment,
            props: Arc::default(),
            props_file: Arc::default(),
            identity,
        });
        os.set_network_policy(config.network);
        os.mount_all(config.mounts, config.folders, config.links)?;
        os.start_properties()?;
        for (name, value) in config.properties {
            os.set_property(&name, &value)?;
        }
        // The thread that starts the session is the main thread, whose ID is that of the process.
        os.tasks.begin();
        os.name_process(&config.process_name);
        os.begin_family();
        Ok(os)
    }

    /// True when the guest has addresses of 32 bits, see [`window`].
    pub fn is_small(&self) -> bool {
        mem::is_small(&self.uname.machine)
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The variables that the process starts with.
    pub fn environment(&self) -> &[(String, String)] {
        &self.environment
    }

    /// What `/proc/self/cmdline` shows.
    pub fn set_command_line(&self, arguments: Vec<String>) {
        *self.command_line.lock() = arguments;
    }

    /// The name of an app's process. Its main thread has the end of it, because the package is longer than the name of a thread can be.
    pub fn name_process(&self, name: &str) {
        self.set_command_line(vec![name.to_owned()]);
        if let Some(main) = self.tasks.find(self.identity.pid) {
            main.set_name(wait::end_of(name));
        }
    }

    /// The name by which other programs find the process: the first part of `/proc/self/cmdline`.
    pub fn process_name(&self) -> String {
        self.command_line.lock().first().cloned().unwrap_or_default()
    }

    /// The program that `/proc/self/exe` leads to, as a guest path.
    pub fn set_program(&self, path: &str) {
        let name = format!("{}/exe", self.identity.pid);
        self.proc_fs.put(&name, fs::synthetic::Item::Link(path.to_owned()));
    }

    /// The bytes of `/proc/self/auxv`.
    pub fn set_auxv(&self, bytes: Vec<u8>) {
        *self.auxv.lock() = bytes;
    }

    /// The first stack pointer of the main thread, which `/proc/self/stat` shows.
    pub fn set_start_stack(&self, address: u64) {
        self.start_stack.store(address, std::sync::atomic::Ordering::Relaxed);
    }

    /// Sets who hears about crashes of guest code. Without anybody the report goes to the standard error of the host.
    pub fn set_crash_log(&self, f: CrashLog) {
        *self.crash_log.lock() = Some(f);
    }

    /// Reports a crash of guest code.
    pub fn log_crash(&self, signal: i32, report: &str) {
        /// Signals that Android writes a report about: from `SIGILL` to `SIGSEGV` without `SIGKILL` and `SIGUSR1`, and
        /// `SIGSYS`.
        const REPORTED: [i32; 7] = [4, 5, 6, 7, 8, 11, 31];
        match &*self.crash_log.lock() {
            Some(f) => f(signal, report),
            // The app goes on when a program that it has started crashes.
            None if self.is_child => {
                if REPORTED.contains(&signal) {
                    self.log_line(7, "DEBUG", report);
                }
            }
            None => eprintln!("*** *** *** native crash *** *** ***\n{report}"),
        }
    }

    /// The threads of the session that the guest sees.
    pub fn threads(&self) -> Vec<Arc<Task>> {
        self.tasks.list()
    }

    pub fn thread(&self, tid: i32) -> Option<Arc<Task>> {
        self.tasks.find(tid)
    }

    /// The calling thread becomes the main thread, whose ID is that of the process. At first that is the thread which has
    /// made the session.
    pub fn become_main_thread(&self) {
        if let Some(task) = self.thread(self.identity.pid) {
            self.tasks.adopt(task);
        }
    }

    /// Makes the task of a thread that is about to start. The new thread calls [`Os::adopt_thread`] with it.
    pub fn new_thread(&self, name: &str) -> Arc<Task> {
        let task = self.tasks.create(name);
        task.set_of_app();
        task
    }

    /// The task of a thread of this program. The guest does not see it in any list.
    pub fn own_thread(&self, name: &str) -> Arc<Task> {
        self.tasks.create_own(name)
    }

    /// Lists threads that a phone starts with each process of an app, before this program has them, if it ever does.
    pub fn await_threads<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        self.tasks.await_threads(names);
    }

    /// The name of one of those that has not come yet and begins like this.
    pub fn awaited_thread(&self, start: &str) -> Option<String> {
        self.tasks.awaited(start)
    }

    /// The calling thread is one of the app from now on, with this name. True when it was none before: then
    /// [`thread_exit`](Self::thread_exit) must tell of its end.
    pub fn enter_thread(&self, name: &str) -> bool {
        self.tasks.enter(name)
    }

    pub fn adopt_thread(&self, task: Arc<Task>) {
        self.tasks.adopt(task);
    }

    /// The calling thread works for another process from now on. The task stays for whoever comes next.
    pub fn leave_thread(&self) {
        self.tasks.leave();
    }

    /// The calling thread ends. Without this call its ID stays in the list of threads.
    pub fn thread_exit(&self) {
        self.tasks.exit();
    }
}
