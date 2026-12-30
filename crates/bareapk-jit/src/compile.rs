//! One compilation, and what all of a runtime share: stubs, memory for code, settings of Cranelift.

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};

use bareapk_vm::compiled::{CodeMemory, MachineCode, Source};
use bareapk_vm::{Method, Vm};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, ir::Function};
use cranelift_frontend::FunctionBuilderContext;

use crate::Refused;
use crate::plan::Planner;
use crate::shape::Shape;
use crate::translate;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The ways between the two calling conventions, for one shape, as offsets in the memory of the runtime.
#[derive(Clone, Copy)]
pub struct Stubs {
    pub enter: u32,
    pub leave: u32,
}

/// Words that machine code uses as its memory, one for each place that remembers something.
#[derive(Default)]
struct Cells {
    pieces: Vec<Box<[AtomicU64]>>,
    /// Words of the last piece that are taken.
    used: usize,
}

/// What all compilations of a runtime have in common.
pub struct Shared {
    pub isa: OwnedTargetIsa,
    pub conv: CallConv,
    pub memory: Arc<CodeMemory>,
    stubs: Mutex<HashMap<Shape, Stubs>>,
    cells: Mutex<Cells>,
    /// The number of `java.lang.Object`.
    pub object_class: u32,
    /// The table with a bit for the start of each object.
    pub starts: usize,
    /// The processor can make a store visible before those in front of it.
    pub weak_stores: bool,
}

fn failed(e: impl std::fmt::Display) -> Refused {
    Refused::Failed(e.to_string())
}

impl Shared {
    pub fn new(memory: Arc<CodeMemory>, object_class: u32, starts: usize) -> Result<Shared, Refused> {
        let mut flags = settings::builder();
        for (name, value) in [
            ("opt_level", "speed"),
            ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
            // Windows gives a stack its pages one after the other, so no function may jump over one.
            ("enable_probestack", if cfg!(windows) { "true" } else { "false" }),
            ("probestack_strategy", "inline"),
            ("unwind_info", if cfg!(windows) { "true" } else { "false" }),
        ] {
            flags.set(name, value).map_err(failed)?;
        }
        let isa = cranelift_native::builder().map_err(failed)?;
        let isa = isa.finish(settings::Flags::new(flags)).map_err(failed)?;
        Ok(Shared {
            conv: CallConv::triple_default(isa.triple()),
            isa,
            memory,
            stubs: Mutex::default(),
            cells: Mutex::default(),
            object_class,
            starts,
            weak_stores: cfg!(not(target_arch = "x86_64")),
        })
    }

    /// The address of new words that are zero, up to eight of them.
    pub fn new_cells(&self, count: usize) -> usize {
        const PIECE: usize = 512;
        let mut cells = lock(&self.cells);
        if cells.pieces.is_empty() || PIECE - cells.used < count {
            cells.pieces.push((0..PIECE).map(|_| AtomicU64::new(0)).collect());
            cells.used = 0;
        }
        let n = cells.used;
        cells.used += count;
        cells.pieces.last().map_or(0, |p| std::ptr::from_ref(&p[n]) as usize)
    }

    /// Lets Cranelift turn a function into machine code.
    fn finish<'c>(&self, context: &'c mut Context) -> Result<&'c [u8], Refused> {
        let made = context.compile(&*self.isa, &mut Default::default()).map_err(|e| failed(format!("{e:?}")))?;
        if !made.buffer.relocs().is_empty() {
            return Err(Refused::Failed("the code names something outside of it".into()));
        }
        Ok(made.code_buffer())
    }

    pub fn stubs(&self, shape: &Shape) -> Result<Stubs, Refused> {
        if let Some(known) = lock(&self.stubs).get(shape) {
            return Ok(*known);
        }
        let mut context = FunctionBuilderContext::new();
        let make = |make: &mut dyn FnMut(&mut Function)| {
            let mut c = Context::new();
            make(&mut c.func);
            self.memory.add(self.finish(&mut c)?).map_err(failed)
        };
        let enter = make(&mut |f| translate::stub::enter(self, shape, f, &mut context))?;
        let leave = make(&mut |f| translate::stub::leave(self, shape, f, &mut context))?;
        let made = Stubs { enter, leave };
        Ok(*lock(&self.stubs).entry(shape.clone()).or_insert(made))
    }

    /// The code that a call goes to if a method of this shape has no code of its own.
    pub fn leave(&self, shape: &Shape) -> Result<u32, Refused> {
        self.stubs(shape).map(|s| s.leave)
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
        let source = Source::new(method).ok_or(Refused::Damaged)?;
        let unit = vm.new_unit(method);
        let mut builder = FunctionBuilderContext::new();
        let body = Planner::new(vm).method(source, loop_at)?;
        let inlined = translate::translate(self, body, loop_at, unit.number(vm), &mut context.func, &mut builder)?;
        let bytes = self.finish(context)?;
        match loop_at {
            None => {
                let enter = self.stubs(&Shape::of(method))?.enter;
                vm.install(unit, &MachineCode { bytes, enter, inlined: &inlined })
            }
            Some(pc) => vm.install_loop(pc, unit, &MachineCode { bytes, enter: 0, inlined: &inlined }),
        }
        .map_err(failed)?;
        Ok(bytes.len())
    }
}
