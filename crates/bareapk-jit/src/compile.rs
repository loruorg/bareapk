//! One compilation, and what all of a runtime share: memory for code and the settings of Cranelift.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

use bareapk_vm::compiled::ahead::MOST_CELLS;
use bareapk_vm::compiled::{CallSite, CodeMemory, Inlined, MachineCode, Source, layout};
use bareapk_vm::{Method, Vm};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::FunctionBuilderContext;

use crate::Refused;
use crate::plan::Planner;
use crate::translate;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where words come from that machine code uses to remember something.
pub enum Cells {
    /// New ones in the memory of a runtime.
    Run(Arc<CodeMemory>),
    /// Those that belong to a file with code. The number is how many are taken.
    Ahead(AtomicU32),
}

/// What all compilations of a runtime have in common.
pub struct Shared {
    pub isa: OwnedTargetIsa,
    /// The convention of functions of the system, which native methods have.
    pub native_conv: CallConv,
    cells: Cells,
    /// The number of `java.lang.Object`.
    pub object_class: u32,
    /// The processor can make a store visible before those in front of it.
    pub weak_stores: bool,
}

/// The convention between methods, and for functions of the runtime.
pub const CONV: CallConv = CallConv::SystemV;

/// The machine code of a method or a loop.
pub struct Translated {
    pub bytes: Vec<u8>,
    pub inlined: Vec<Inlined>,
    pub calls: Vec<CallSite>,
}

fn failed(e: impl std::fmt::Display) -> Refused {
    Refused::Failed(e.to_string())
}

/// The processor of this computer, with the settings for good code.
pub fn isa() -> Result<OwnedTargetIsa, Refused> {
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", "speed"),
        ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        // Windows gives a stack its pages one after the other, so no function may jump over one.
        ("enable_probestack", if cfg!(windows) { "true" } else { "false" }),
        ("probestack_strategy", "inline"),
        ("preserve_frame_pointers", "true"),
        ("unwind_info", "false"),
    ] {
        flags.set(name, value).map_err(failed)?;
    }
    cranelift_native::builder().map_err(failed)?.finish(settings::Flags::new(flags)).map_err(failed)
}

impl Shared {
    pub fn new(cells: Cells, object_class: u32) -> Result<Shared, Refused> {
        let isa = isa()?;
        Ok(Shared {
            native_conv: CallConv::triple_default(isa.triple()),
            isa,
            cells,
            object_class,
            weak_stores: cfg!(not(target_arch = "x86_64")),
        })
    }

    /// The offset of new words that are zero, which machine code uses to remember something.
    pub fn new_cells(&self, count: u32) -> Result<u32, Refused> {
        match &self.cells {
            Cells::Run(memory) => memory.new_cells(count).map_err(failed),
            Cells::Ahead(taken) => {
                let n = taken.fetch_add(count, Relaxed);
                if n + count > MOST_CELLS {
                    return Err(Refused::Failed("the file has no more cells".into()));
                }
                Ok(layout::CELLS_START + n * 8)
            }
        }
    }

    /// Cells of a file that are taken.
    pub fn cells_used(&self) -> u32 {
        if let Cells::Ahead(taken) = &self.cells { taken.load(Relaxed).min(MOST_CELLS) } else { 0 }
    }

    /// Lets Cranelift turn a function into machine code.
    fn finish(&self, context: &mut Context) -> Result<(Vec<u8>, Vec<CallSite>), Refused> {
        let made = context.compile(&*self.isa, &mut Default::default()).map_err(|e| failed(format!("{e:?}")))?;
        if !made.buffer.relocs().is_empty() {
            return Err(Refused::Failed("the code names something outside of it".into()));
        }
        // Each call was made with its site as the source position.
        let places = made.buffer.get_srclocs_sorted();
        let site = |back: u32| {
            let n = places.partition_point(|p| p.start < back).checked_sub(1)?;
            (places[n].end >= back).then(|| places[n].loc.as_abs().bits())
        };
        let calls = made.buffer.call_sites();
        let calls = calls.map(|c| Some(CallSite { back: c.ret_addr, site: site(c.ret_addr)? }));
        let calls = calls.collect::<Option<_>>().ok_or_else(|| failed("a call has no site"))?;
        Ok((made.code_buffer().to_vec(), calls))
    }

    /// Makes the code for a method or loop. The text explains it if somebody asks.
    pub fn compile(
        &self,
        vm: &Vm,
        method: &'static Method,
        loop_at: Option<u32>,
        explain: bool,
    ) -> (Result<usize, Refused>, String) {
        let mut context = Context::new();
        context.set_disasm(explain);
        let result = self.compile_in(vm, method, loop_at, &mut context);
        let mut text = String::new();
        if explain {
            text = context.func.display().to_string();
            if let Some(code) = context.compiled_code().and_then(|c| c.vcode.as_ref()) {
                text.push_str(code);
            }
        }
        (result, text)
    }

    fn compile_in(
        &self,
        vm: &Vm,
        method: &'static Method,
        loop_at: Option<u32>,
        context: &mut Context,
    ) -> Result<usize, Refused> {
        let unit = vm.new_unit(method);
        let made = self.translate(vm, method, loop_at, unit.number(vm), context)?;
        let code = MachineCode { bytes: &made.bytes, inlined: &made.inlined, calls: &made.calls };
        match loop_at {
            None => vm.install(unit, &code),
            Some(pc) => vm.install_loop(pc, unit, &code),
        }
        .map_err(failed)?;
        Ok(made.bytes.len())
    }

    /// Makes code for the unit with a number.
    pub fn translate(
        &self,
        vm: &Vm,
        method: &'static Method,
        loop_at: Option<u32>,
        unit: u32,
        context: &mut Context,
    ) -> Result<Translated, Refused> {
        let source = Source::new(method).ok_or(Refused::Damaged)?;
        let body = Planner::new(vm).method(source, loop_at)?;
        let mut builder = FunctionBuilderContext::new();
        let inlined = translate::translate(self, body, loop_at, unit, &mut context.func, &mut builder)?;
        let (bytes, calls) = self.finish(context)?;
        Ok(Translated { bytes, inlined, calls })
    }
}
