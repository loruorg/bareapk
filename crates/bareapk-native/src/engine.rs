//! Runs guest code of one thread in the way that fits its processor type and the host: directly, copied, translated or
//! interpreted.

use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bareapk_os::Os;
use bareapk_os::fault::Fault;

use crate::a64::engine as a64;
use crate::abi::Abi;
use crate::cpu::{Cpu, Stop};
use crate::functions::Shortcut;
use crate::process::Start;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use crate::process::gate;
use crate::user;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use crate::x86::direct;

/// The processor types that this host can run, best first: direct or copied code, then translated code. Every host runs all of
/// them.
pub fn offered() -> [Abi; 3] {
    if crate::x86::is_direct() {
        [Abi::X86_64, Abi::Arm64, Abi::Arm32]
    } else {
        [Abi::Arm64, Abi::Arm32, Abi::X86_64]
    }
}

/// What all threads of a process share.
pub struct Shared {
    abi: Abi,
    /// The processor of the host runs the code where it lies.
    is_direct: bool,
    /// System calls for which the kernel had to send a signal.
    signals: AtomicU64,
    a64: a64::Shared,
}

impl Shared {
    /// Calls of addresses in `gates` stop with [`Stop::Host`]. The program goes on behind the call.
    pub fn new(abi: Abi, gates: Range<u64>, start: &Start) -> Shared {
        let is_forced = start.interpret_only || start.translate_all;
        let is_direct = abi == Abi::X86_64 && !is_forced && crate::x86::is_direct();
        let a64 = a64::Shared::new(gates, abi, a64::How::Best);
        Shared { abi, is_direct, signals: AtomicU64::new(0), a64 }
    }

    /// Prepares the session for the way in which its code runs. Files for that can lie in `folder`.
    pub fn prepare(&self, os: &Os, folder: Option<&Path>) {
        if let Some(nanos) = os.runs_since() {
            crate::a64::interp::set_counter(Duration::from_nanos(nanos.max(0) as u64));
        }
        if self.is_direct {
            os.memory().set_native_code(true);
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            direct::calls::shorten(os, folder);
        }
        let _ = folder;
    }

    /// System calls that have cost a signal.
    pub fn signals(&self) -> u64 {
        self.signals.load(Ordering::Relaxed)
    }

    /// Where direct code goes to reach a function of the host, whose number is in `r11`.
    pub fn way_out(&self) -> Option<u64> {
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        if self.is_direct {
            return Some(direct::way_out());
        }
        None
    }

    /// The code of the kernel that tells the time without a system call, for `AT_SYSINFO_EHDR`. Zero when guest code cannot run
    /// it. A system call of direct code costs a signal, and many games ask for the time all the time.
    pub fn clocks(&self) -> u64 {
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        if self.is_direct {
            // SAFETY: it reads what the kernel has given to this process.
            return unsafe { libc::getauxval(libc::AT_SYSINFO_EHDR) };
        }
        0
    }

    /// Guest code in a range has changed or is gone.
    pub fn invalidate(&self, range: Range<u64>) {
        if !self.is_direct {
            self.a64.invalidate(range);
        }
    }

    /// Notes where the code of the C library is. Only code of another processor gains from this.
    pub fn watch_library(&self, range: Range<u64>) {
        if !self.is_direct && (cfg!(target_arch = "x86_64") || self.abi == Abi::Arm32) {
            self.a64.functions.watch(range);
        }
    }

    /// Notes that a library lies in a range, and takes what a file in `folder` has for it.
    pub fn open_library(&self, range: Range<u64>, folder: &Path, key: [u8; 32]) {
        #[cfg(target_arch = "x86_64")]
        self.a64.keeper().open_library(range, folder, key);
        #[cfg(not(target_arch = "x86_64"))]
        let _ = (range, folder, key);
    }

    /// True when translations of libraries can be kept in files.
    pub fn keeps(&self) -> bool {
        !self.is_direct && self.a64.keeps()
    }

    /// What of this host decides how code is translated.
    pub fn features(&self) -> u64 {
        #[cfg(target_arch = "x86_64")]
        return self.a64.keeper().features();
        #[cfg(not(target_arch = "x86_64"))]
        0
    }

    /// Pieces of code that this process has translated itself.
    pub fn translations(&self) -> usize {
        self.a64.translations()
    }

    /// Translations of libraries that are in no file yet.
    pub fn fresh(&self) -> usize {
        #[cfg(target_arch = "x86_64")]
        return self.a64.keeper().fresh();
        #[cfg(not(target_arch = "x86_64"))]
        0
    }

    /// Writes them.
    pub fn save(&self) -> std::io::Result<()> {
        #[cfg(target_arch = "x86_64")]
        self.a64.keeper().save()?;
        Ok(())
    }

    /// Uses the files in the place of what this process has translated itself, when that has so many bytes. False when a thread
    /// runs code at this moment.
    pub fn move_to_files(&self, worth: usize) -> bool {
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        return self.keeps() && self.a64.keeper().move_to_files(worth);
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
        {
            let _ = worth;
            false
        }
    }

    /// The thread that is woken when there are translations for files.
    pub fn set_writer(&self, thread: std::thread::Thread) {
        #[cfg(target_arch = "x86_64")]
        self.a64.keeper().set_writer(thread);
        #[cfg(not(target_arch = "x86_64"))]
        let _ = thread;
    }

    pub fn wake_writer(&self) {
        #[cfg(target_arch = "x86_64")]
        self.a64.keeper().wake_writer();
    }

    /// True when this thread must look for the functions that the host runs itself, and call [`host`](Self::host) for each.
    pub fn takes_search(&self) -> bool {
        self.a64.functions.takes_search()
    }

    /// The host runs the function at an address from now on.
    pub fn host(&self, at: u64, f: Shortcut) {
        self.a64.functions.put(at, f);
        let place = if self.abi.is_wide() { at } else { user::host(at & !1) };
        self.a64.replace(place);
    }

    /// Never translates from now on. For tests, and for the comparison of engines.
    pub fn interpret_only(&self) {
        self.a64.interpret_only();
    }

    /// Translates everything before it runs. For tests.
    pub fn translate_all(&self) {
        self.a64.translate_all();
    }
}

/// Runs `f`, which runs guest code, while the data of a thread goes at its end.
pub fn at_thread_end<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    return direct::with_signal_stack(f);
    #[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
    f()
}

/// The part of the engine that belongs to one thread.
pub enum Engine {
    Translated(Box<a64::Engine>),
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    Direct(direct::Engine),
}

/// The thread of the host that runs a guest directly. Others can stop it.
#[derive(Default)]
pub struct Runner {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    thread: std::sync::atomic::AtomicI32,
}

impl Runner {
    /// Makes direct code look at the flag for attention.
    pub fn stop(&self) {
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        {
            let thread = self.thread.load(std::sync::atomic::Ordering::SeqCst);
            if thread != 0 {
                bareapk_os::fault::redirect::interrupt(thread);
            }
        }
    }
}

impl Engine {
    pub fn new(shared: &Shared) -> Engine {
        let _ = shared;
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        if shared.is_direct {
            return Engine::Direct(direct::Engine::new());
        }
        Engine::Translated(Box::default())
    }

    /// Frees what the thread can make again, for a long wait. None when it has nothing like this.
    pub fn spare(&self) -> Option<Box<dyn Fn() + Send>> {
        match self {
            Engine::Translated(e) => Some(e.spare()),
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            Engine::Direct(_) => None,
        }
    }

    /// Runs until something stops the processor, or until about `budget` blocks were interpreted. `runnable` tells whether an
    /// address lies in memory with code.
    pub fn run(
        &mut self,
        cpu: &mut Cpu,
        shared: &Shared,
        runner: &Runner,
        budget: u64,
        runnable: &dyn Fn(u64) -> bool,
    ) -> Result<Stop, Fault> {
        let _ = runner;
        match self {
            Engine::Translated(e) => e.run(cpu, &shared.a64, budget, runnable),
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            Engine::Direct(e) => {
                let me = bareapk_os::fault::redirect::thread();
                if runner.thread.load(Ordering::Relaxed) != me {
                    runner.thread.store(me, Ordering::SeqCst);
                }
                let stop = e.run(cpu)?;
                match stop {
                    // Nobody has called these: a function returns to one, and the linker jumps to the other.
                    Stop::Host(gate::RETURN | gate::START) => {}
                    Stop::Host(_) => shared.abi.return_from_host(cpu),
                    Stop::Service => {
                        shared.signals.fetch_add(1, Ordering::Relaxed);
                    }
                    _ => {}
                }
                Ok(stop)
            }
        }
    }

    /// The state of the floating point and vector units of an x86 guest, as `XSAVE` stores it. Changes count when the guest
    /// goes on.
    pub fn extended(&mut self, cpu: &Cpu) -> &mut [u8] {
        match self {
            Engine::Translated(e) => e.extended(cpu),
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            Engine::Direct(e) => e.extended(cpu),
        }
    }
}
