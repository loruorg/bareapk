//! Runs guest code of one thread in the way that fits its processor type and the host: directly, copied, translated or
//! interpreted.

use std::ops::Range;

use bareapk_os::Os;
use bareapk_os::fault::Fault;

use crate::a64::engine as a64;
use crate::abi::Abi;
use crate::cpu::{Cpu, Stop};
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use crate::process::gate;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use crate::x86::direct;

/// True when this host can run guests of a processor type.
pub fn runs(abi: Abi) -> bool {
    match abi {
        Abi::Arm64 | Abi::Arm32 => true,
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        Abi::X86_64 => direct::is_able(),
        #[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
        Abi::X86_64 => false,
    }
}

/// The processor types that this host can run, best first: direct or copied code, then translated code.
pub fn offered() -> Vec<Abi> {
    let order = if cfg!(target_arch = "x86_64") {
        [Abi::X86_64, Abi::Arm64, Abi::Arm32]
    } else {
        [Abi::Arm64, Abi::Arm32, Abi::X86_64]
    };
    order.into_iter().filter(|abi| runs(*abi)).collect()
}

/// What all threads of a process share.
pub struct Shared {
    abi: Abi,
    a64: a64::Shared,
}

impl Shared {
    /// Calls of addresses in `gates` stop with [`Stop::Host`]. The program goes on behind the call.
    pub fn new(abi: Abi, gates: Range<u64>) -> Shared {
        Shared { abi, a64: a64::Shared::new(gates, abi == Abi::Arm32, false) }
    }

    /// Prepares the memory of the session for the way in which its code runs.
    pub fn prepare(&self, os: &Os) {
        if self.abi == Abi::X86_64 {
            os.memory().set_native_code(true);
        }
    }

    /// Where direct code goes to reach a function of the host, whose number is in `r11`.
    pub fn way_out(&self) -> Option<u64> {
        match self.abi {
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            Abi::X86_64 => Some(direct::way_out()),
            _ => None,
        }
    }

    /// Guest code in a range has changed or is gone.
    pub fn invalidate(&self, range: Range<u64>) {
        match self.abi {
            Abi::Arm64 | Abi::Arm32 => self.a64.invalidate(range),
            Abi::X86_64 => {}
        }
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
    pub fn new(abi: Abi) -> Engine {
        match abi {
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            Abi::X86_64 => Engine::Direct(direct::Engine::new()),
            _ => Engine::Translated(Box::default()),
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
                if runner.thread.load(std::sync::atomic::Ordering::Relaxed) != me {
                    runner.thread.store(me, std::sync::atomic::Ordering::SeqCst);
                }
                let stop = e.run(cpu)?;
                // Nobody has called the first two: a function returns to one, and the linker jumps to the other.
                if matches!(stop, Stop::Host(n) if n != gate::RETURN && n != gate::START) {
                    shared.abi.return_from_host(cpu);
                }
                Ok(stop)
            }
        }
    }

    /// The state of the floating point and vector units of an x86 guest, as `XSAVE` stores it.
    pub fn extended(&mut self, cpu: &Cpu) -> Option<&mut [u8]> {
        let _ = cpu;
        match self {
            Engine::Translated(_) => None,
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            Engine::Direct(e) => Some(e.extended(cpu)),
        }
    }
}
