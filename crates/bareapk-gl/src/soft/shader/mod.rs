//! Runs shaders on the processor.

pub mod code;
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
mod compile;
pub mod frame;
mod maths;
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
mod memory;
pub mod plain;
mod run;
mod translate;

use std::sync::atomic::{AtomicU64, Ordering};

use code::{Code, Look, Step};
use frame::Frame;

/// How often the interpreter runs a shader for four before machine code is worth the time of the compiler. Most shaders of an
/// app draw a few small things and stay below.
const PATIENCE: u64 = 1 << 12;

/// When shaders become machine code.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Compile {
    /// When they have much to do.
    #[default]
    WhenWorth,
    /// Before they run for the first time.
    Always,
    /// This is for tests, and for processors without a compiler.
    Never,
}

/// A shader that can run. It starts in the interpreter, and gets machine code when it has much to do.
pub struct Shader {
    pub code: Code,
    /// It changes something besides its outputs, so it has to run even for pixels that nobody sees.
    pub acts: bool,
    /// The shader only colors a texture.
    pub plain: Option<plain::Plain>,
    pub compile: Compile,
    labels: Vec<usize>,
    /// Steps that the interpreter has done.
    steps: AtomicU64,
    #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
    compiled: std::sync::OnceLock<Option<compile::Compiled>>,
}

/// What a thread needs to run shaders.
#[derive(Default)]
pub struct Machine {
    own: run::Machine,
    interprets: bool,
}

impl Shader {
    pub fn new(module: &naga::Module, compile: Compile) -> Result<Self, String> {
        let code = translate::translate(module)?;
        let labels = run::labels(&code);
        // The back end without a compiler does everything in the long way, so tests see both.
        let plain = if compile == Compile::Never { None } else { plain::find(&code) };
        let acts = code.calls.iter().any(|c| c.look == Look::Store)
            || code.steps.iter().any(|s| matches!(s, Step::StoreBuffer { .. } | Step::Atomic { .. }));
        Ok(Self {
            code,
            acts,
            plain,
            compile,
            labels,
            steps: AtomicU64::new(0),
            #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
            compiled: Default::default(),
        })
    }

    /// Makes machine code if the shader has done much, or will do it now for so many groups of four.
    pub fn expect(&self, fours: u64) {
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        {
            let len = self.code.steps.len() as u64;
            let all = self.steps.load(Ordering::Relaxed).saturating_add(fours.saturating_mul(len));
            let is_worth = match self.compile {
                Compile::WhenWorth => all >= PATIENCE * len,
                Compile::Always => true,
                Compile::Never => false,
            };
            if is_worth {
                // The interpreter does the same, so a processor that the compiler does not know is no fault.
                self.compiled.get_or_init(|| compile::compile(&self.code).ok());
            }
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
        let _ = fours;
    }

    #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
    fn compiled(&self) -> Option<&compile::Compiled> {
        self.compiled.get()?.as_ref()
    }

    /// Makes a machine ready for this shader. The result is the number of [`Lanes`](code::Lanes) of memory that the four need
    /// for themselves in this machine.
    pub fn prepare(&self, machine: &mut Machine) -> usize {
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        if let Some(c) = self.compiled() {
            machine.interprets = false;
            return c.memory as usize;
        }
        machine.interprets = true;
        machine.own.prepare(&self.code);
        self.code.memory as usize
    }

    /// Remembers what a machine has done since it was made ready.
    pub fn count(&self, machine: &Machine) {
        if machine.interprets {
            self.steps.fetch_add(machine.own.steps, Ordering::Relaxed);
        }
    }

    /// Runs the shader for four, up to its end or to a barrier. `from` is 0 at the start, and the last result after a barrier.
    ///
    /// # Safety
    /// The frame has addresses of memory with the sizes that the code and [`prepare`](Self::prepare) say. Parts of uniforms are
    /// at least as long as the code says. The machine was made ready for this shader and, behind a barrier, has run these four.
    pub unsafe fn run(&self, machine: &mut Machine, frame: &Frame, from: u32) -> u32 {
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        if let Some(c) = self.compiled().filter(|_| !machine.interprets) {
            // SAFETY: the caller promises the same.
            return unsafe { c.run(frame, from) };
        }
        // SAFETY: as above.
        unsafe { machine.own.run(&self.code, &self.labels, frame, from) }
    }
}

#[cfg(test)]
mod tests;
