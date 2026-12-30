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

use code::{Code, Look, Step};
use frame::Frame;

/// A shader that can run.
pub struct Shader {
    pub code: Code,
    /// It changes something besides its outputs, so it has to run even for pixels that nobody sees.
    pub acts: bool,
    /// The shader only colors a texture.
    pub plain: Option<plain::Plain>,
    labels: Vec<usize>,
    #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
    compiled: Option<compile::Compiled>,
}

/// What a thread needs to run shaders.
#[derive(Default)]
pub struct Machine(run::Machine);

impl Shader {
    /// `interpret` keeps the shader from being compiled.
    pub fn new(module: &naga::Module, interpret: bool) -> Result<Self, String> {
        let code = translate::translate(module)?;
        let labels = run::labels(&code);
        // The back end without a compiler does everything in the long way, so tests see both.
        let plain = if interpret { None } else { plain::find(&code) };
        let acts = code.calls.iter().any(|c| c.look == Look::Store)
            || code.steps.iter().any(|s| matches!(s, Step::StoreBuffer { .. } | Step::Atomic { .. }));
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        {
            // The interpreter does the same, so a processor that the compiler does not know is no fault.
            let compiled = if interpret { None } else { compile::compile(&code).ok() };
            Ok(Self { code, acts, plain, labels, compiled })
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
        {
            let _ = interpret;
            Ok(Self { code, acts, plain, labels })
        }
    }

    pub fn is_compiled(&self) -> bool {
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        return self.compiled.is_some();
        #[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64")))]
        false
    }

    /// [`Lanes`](code::Lanes) of memory that the four need for themselves.
    pub fn memory(&self) -> usize {
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        if let Some(c) = &self.compiled {
            return c.memory as usize;
        }
        self.code.memory as usize
    }

    /// Makes a machine ready for this shader.
    pub fn prepare(&self, machine: &mut Machine) {
        if !self.is_compiled() {
            machine.0.prepare(&self.code);
        }
    }

    /// Runs the shader for four, up to its end or to a barrier. `from` is 0 at the start, and the last result after a barrier.
    ///
    /// # Safety
    /// The frame has addresses of memory with the sizes that the code and [`memory`](Self::memory) say. Parts of uniforms are
    /// at least as long as the code says. The machine was made ready for this shader and, behind a barrier, has run these four.
    pub unsafe fn run(&self, machine: &mut Machine, frame: &Frame, from: u32) -> u32 {
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86_64"))]
        if let Some(c) = &self.compiled {
            // SAFETY: the caller promises the same.
            return unsafe { c.run(frame, from) };
        }
        // SAFETY: as above.
        unsafe { machine.0.run(&self.code, &self.labels, frame, from) }
    }
}

#[cfg(test)]
mod tests;
