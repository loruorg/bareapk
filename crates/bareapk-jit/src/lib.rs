//! Compiler from Android DEX bytecode to machine code, based on Cranelift.
//!
//! The interpreter of `bareapk-vm` defines what is correct. It notes methods and loops that run often, and [`install`]
//! makes threads that compile them while the interpreter goes on:
//!
//! 1. `flow` splits the code of a method into blocks, from its start or from the head of a loop on.
//! 2. `facts` finds out which kind of value the readers of each register want, and which references cannot be null.
//! 3. `plan` decides which methods become a part of their caller, and `loops` copies small loops.
//! 4. `translate` makes Cranelift's instructions, and `opt` removes checks and loads whose result is certain. What the runtime does not know yet, such as a field that no code has
//!    used so far, becomes a call of the runtime. There are no assumptions that can turn out wrong later, so machine code
//!    never has to give an activation back to the interpreter.
//! 5. The code goes to the memory of the runtime for it, and the runtime sends the next calls there. An activation that is in a loop enters the
//!    code of the loop when it comes to its head.

#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
pub mod ahead;

pub mod profile;

/// The parts for processors that Cranelift knows.
macro_rules! parts {
    ($($name:ident)*) => { $(
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        mod $name;
    )* };
}
parts! { compile facts flow known loops names objects operands opt plan queue recent shape translate }

#[cfg(all(test, any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use bareapk_vm::Vm;

/// The keys are numbers of this program, and nobody from outside chooses them.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
type Map<K, V> = std::collections::HashMap<K, V, rustc_hash::FxBuildHasher>;

/// Why a method stays with the interpreter.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refused {
    /// The code breaks a rule of the format that the interpreter can live with.
    Damaged,
    /// It would take too long.
    Large,
    /// Cranelift or the system refused. The text has the reason.
    Failed(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Damaged => f.write_str("the code breaks a rule of the format"),
            Refused::Large => f.write_str("the method is too large"),
            Refused::Failed(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for Refused {}

/// What happened to one method or loop.
pub struct Report {
    /// The method with its class and types.
    pub method: String,
    /// The head of the loop, if this is about a loop.
    pub loop_at: Option<u32>,
    /// Bytes of machine code.
    pub result: Result<usize, Refused>,
    pub time: Duration,
    /// Cranelift's instructions and the machine code, if [`Options::explain`] is set.
    pub text: String,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.method)?;
        if let Some(pc) = self.loop_at {
            write!(f, " loop at {pc}")?;
        }
        match &self.result {
            Ok(size) => write!(f, ": {size} bytes in {:?}", self.time),
            Err(why) => write!(f, ": {why} in {:?}", self.time),
        }
    }
}

#[derive(Clone)]
pub struct Options {
    /// Threads that compile at most. With none, nothing is compiled. All but one come only when a computation waits for its code.
    pub threads: usize,
    /// The interpreter looks at what runs after this many calls and rounds of loops.
    pub period: i32,
    /// A method that was seen this often is compiled, plus [`per_unit`](Self::per_unit) times for each unit of its code.
    pub threshold: u32,
    /// Large methods take the compiler longer, so they must run longer before that pays.
    pub per_unit: f32,
    /// The program is young until the interpreter has noted this many methods.
    pub young: u32,
    /// A young program needs this many times more. Most code of the start of an app never runs again.
    pub patience: f32,
    /// Rounds of loops in machine code, and calls of it eight times, until the compiler looks at what the code has seen. After
    /// the same number again it makes better code.
    pub rounds: u32,
    /// Large methods take the compiler longer. For each so many bytes of the first code, that code runs for the same number of
    /// rounds once more.
    pub bytes: u32,
    /// Not zero: about half of the methods, chosen by this number, stay with the interpreter. For tests.
    pub seed: u32,
    /// The thread that asks for code waits for it. For tests, because it makes programs do the same in each run.
    pub wait: bool,
    /// Gets a report after each compilation.
    pub report: Option<Arc<dyn Fn(Report) + Send + Sync>>,
    pub explain: bool,
}

impl Default for Options {
    fn default() -> Options {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Options {
            threads: (cores / 4).clamp(1, 4),
            period: 251,
            // The interpreter takes about 3 us from one look to the next, and the compiler about 40 us for a unit. So a
            // method of a young program gets code when it has run for as long as that takes, and few do. Later there is a
            // processor to spare, and the threads that compute should not wait for it.
            threshold: 6,
            per_unit: 1.0,
            young: 1 << 16,
            patience: 10.0,
            // That takes about 0.3 ms. The compiler takes about 0.5 us for a byte of better code, and it saves a third of the
            // time. A method that has run for longer is likely to go on, and one that only the start needs has its end.
            rounds: 100_000,
            bytes: 256,
            seed: 0,
            wait: false,
            report: None,
            explain: false,
        }
    }
}

impl Options {
    /// Compiles every method before its first call and every loop at its first round, so all code runs as machine code.
    pub fn eager() -> Options {
        Options {
            period: 1,
            threshold: 1,
            per_unit: 0.0,
            patience: 1.0,
            rounds: 10,
            bytes: u32::MAX,
            wait: true,
            ..Options::default()
        }
    }

    /// The same for about half of all methods. So machine code and the interpreter call each other in many ways.
    pub fn random(seed: u32) -> Options {
        Options { seed: seed.max(1), ..Options::eager() }
    }

    /// Only counts what runs, more often than usual, for [`profile::noted`].
    pub fn count() -> Options {
        Options { threads: 0, period: 31, ..Options::default() }
    }
}

#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
pub use queue::Keeper;
/// Keeps what the compiler of a runtime has made. There is none for this processor.
#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
#[derive(Clone)]
pub enum Keeper {}

#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
impl Keeper {
    pub fn is_quiet(&self) -> bool {
        match *self {}
    }

    pub fn has_worked(&self) -> bool {
        match *self {}
    }

    pub fn has_news(&self, _: &bareapk_vm::Env) -> bool {
        match *self {}
    }

    pub fn notes_of_start(&self, _: &bareapk_vm::Env) -> String {
        match *self {}
    }
}

/// Gives a runtime a compiler. On a processor that Cranelift does not know, the result is an error, and the interpreter
/// goes on to run all code.
pub fn install(vm: &Arc<Vm>, options: Options) -> Result<Keeper, Refused> {
    #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
    return queue::install(vm, options);
    #[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
    {
        let _ = (vm, options);
        Err(Refused::Failed("Cranelift makes no code for this processor".into()))
    }
}
