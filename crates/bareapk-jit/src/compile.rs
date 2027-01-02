//! One compilation, and what all of a runtime share: memory for code and the settings of Cranelift.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

use bareapk_vm::compiled::ahead::Part;
use bareapk_vm::compiled::{
    CallSite, CodeMemory, Inlined, Link, LinkTarget, MachineCode, Probe, Source, Unit,
};
use bareapk_vm::{Method, Vm};
use cranelift_codegen::ir::{ExternalName, UserExternalName};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, MachExceptionHandler, MachReloc, RelocTarget};
use cranelift_frontend::FunctionBuilderContext;

use crate::Refused;
use crate::names::Names;
use crate::plan::{Extent, Planner};
use crate::profile::Feedback;
use crate::translate;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the code goes, which decides about the words that it uses to remember something and about direct calls.
pub enum Cells {
    /// New ones in the memory of a runtime.
    Run(Arc<CodeMemory>),
    /// Those that belong to a file with code. The number is how many are taken, and the set has the methods with code in the
    /// file.
    Ahead(Part, AtomicU32, HashSet<u32>),
}

/// What all compilations of a runtime have in common.
pub struct Shared {
    /// The processor with the settings for the best code, and for quick work.
    pub isa: OwnedTargetIsa,
    quick: OwnedTargetIsa,
    /// Methods get quick code first.
    is_quick_first: bool,
    /// The convention of functions of the system, which native methods have.
    pub native_conv: CallConv,
    cells: Cells,
    /// The number of `java.lang.Object`.
    pub object_class: u32,
    /// The processor can make a store visible before those in front of it.
    pub weak_stores: bool,
    /// Where a `java.lang.ref.Reference` has its object.
    pub referent: u32,
    /// Calls and rounds of loops until code tells what it has seen.
    pub rounds: u32,
    /// What the code of methods has seen, by the numbers of the methods.
    feedback: Mutex<HashMap<u32, Arc<Feedback>>>,
}

/// The convention between methods, and for functions of the runtime.
pub const CONV: CallConv = CallConv::SystemV;

/// The machine code of a method or a loop.
pub struct Translated {
    pub bytes: Vec<u8>,
    pub inlined: Vec<Inlined>,
    pub calls: Vec<CallSite>,
    pub links: Vec<Link>,
    pub probes: Vec<Probe>,
    /// Where the code counts, or zero.
    pub counter: u32,
    /// Of its own, or of a method inside of it.
    pub has_loop: bool,
    /// Classes that must be there before the code runs, for code of an app's file.
    pub names: Vec<u32>,
}

fn failed(e: impl std::fmt::Display) -> Refused {
    Refused::Failed(e.to_string())
}

/// How much work goes into code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Quality {
    /// For code that a session needs soon. If it runs for long, better code follows.
    Quick,
    Best,
}

/// The processor of this computer, with the settings for code of a quality.
pub fn isa(quality: Quality) -> Result<OwnedTargetIsa, Refused> {
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", if quality == Quality::Best { "speed" } else { "none" }),
        ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        // Windows gives a stack its pages one after the other, so no function may jump over one.
        ("enable_probestack", if cfg!(windows) { "true" } else { "false" }),
        ("probestack_strategy", "inline"),
        ("preserve_frame_pointers", "true"),
        ("unwind_info", "false"),
    ] {
        flags.set(name, value).map_err(failed)?;
    }
    let mut isa = cranelift_native::builder().map_err(failed)?;
    if cfg!(target_arch = "aarch64") {
        // The runtime reads return addresses from the stack, and it changes them after an exception.
        isa.set("sign_return_address", "false").map_err(failed)?;
    }
    isa.finish(settings::Flags::new(flags)).map_err(failed)
}

/// The name of a call target for Cranelift.
pub fn name_of(target: LinkTarget) -> UserExternalName {
    let (namespace, index) = match target {
        LinkTarget::Own => (0, 0),
        LinkTarget::Code(at) => (1, at),
        LinkTarget::Method(number) => (2, number),
    };
    UserExternalName { namespace, index }
}

fn target_of(name: &UserExternalName) -> Option<LinkTarget> {
    match name.namespace {
        0 => Some(LinkTarget::Own),
        1 => Some(LinkTarget::Code(name.index)),
        2 => Some(LinkTarget::Method(name.index)),
        _ => None,
    }
}

impl Shared {
    pub fn new(vm: &Vm, cells: Cells, rounds: u32, is_quick_first: bool) -> Result<Shared, Refused> {
        let (isa, quick) = (isa(Quality::Best)?, isa(Quality::Quick)?);
        Ok(Shared {
            native_conv: CallConv::triple_default(isa.triple()),
            isa,
            quick,
            is_quick_first,
            cells,
            object_class: vm.object_class(),
            weak_stores: cfg!(not(target_arch = "x86_64")),
            referent: vm.referent_offset(),
            rounds,
            feedback: Mutex::default(),
        })
    }

    /// True if the code is for methods that run often, so it may be larger if that makes it faster.
    fn is_hot(&self) -> bool {
        !matches!(self.cells, Cells::Ahead(Part::Platform, ..))
    }

    /// What the code of methods has seen.
    pub fn all_seen(&self) -> HashMap<u32, Arc<Feedback>> {
        lock(&self.feedback).clone()
    }

    /// True if code of the method has run often, so that the next one is made with more work.
    pub fn is_often(&self, method: u32) -> bool {
        lock(&self.feedback).contains_key(&method)
    }

    /// The same settings with what other code has seen.
    pub fn with_seen(mut self, seen: HashMap<u32, Arc<Feedback>>) -> Shared {
        self.feedback = Mutex::new(seen);
        self
    }

    /// Keeps what a unit has seen, for the next code of its method.
    pub fn learn(&self, vm: &Vm, method: &Method, unit: &Unit) {
        let seen = vm.seen(unit).into_iter().collect();
        lock(&self.feedback).insert(method.number(), Arc::new(seen));
    }

    /// The offset of new words that are zero, which machine code uses to remember something.
    pub fn new_cells(&self, count: u32) -> Result<u32, Refused> {
        match &self.cells {
            Cells::Run(memory) => memory.new_cells(count).map_err(failed),
            Cells::Ahead(part, taken, _) => {
                let n = taken.fetch_add(count, Relaxed);
                if (n + count) as usize > part.cells().len() / 8 {
                    return Err(Refused::Failed("the file has no more cells".into()));
                }
                Ok(part.cells().start + n * 8)
            }
        }
    }

    /// How code can call a method directly, if it always reaches exactly this one.
    pub fn link_to(&self, vm: &Vm, method: &Method) -> Option<LinkTarget> {
        match &self.cells {
            Cells::Run(_) => vm.final_code(method).map(LinkTarget::Code),
            Cells::Ahead(part, _, methods) => {
                if methods.contains(&method.number()) {
                    return Some(LinkTarget::Method(method.number()));
                }
                // The file of an app belongs to one file of the platform, so that code has its place.
                let there = || vm.code_ahead(Part::Platform, method).map(LinkTarget::Code);
                (*part == Part::App).then(there).flatten()
            }
        }
    }

    /// Cells of a file that are taken.
    pub fn cells_used(&self) -> u32 {
        match &self.cells {
            // Methods for which there were no more were refused.
            Cells::Ahead(part, taken, _) => taken.load(Relaxed).min(part.cells().len() as u32 / 8),
            Cells::Run(_) => 0,
        }
    }

    /// Lets Cranelift turn a function into machine code.
    fn finish(
        &self,
        context: &mut Context,
        made: translate::Tables,
        quality: Quality,
    ) -> Result<Translated, Refused> {
        let translate::Tables { inlined, probes, counter, has_loop } = made;
        let isa = if quality == Quality::Best { &*self.isa } else { &*self.quick };
        context.compute_cfg();
        context.compute_domtree();
        context.eliminate_unreachable_code(isa).map_err(|e| failed(format!("{e:?}")))?;
        context.remove_constant_phis(isa).map_err(|e| failed(format!("{e:?}")))?;
        context.func.dfg.resolve_all_aliases();
        crate::opt::run(&mut context.func);
        // It has changed branches. A build with debug checks compares the function with these, before Cranelift makes new ones.
        context.cfg.clear();
        context.domtree.clear();
        let made = context.compile(isa, &mut Default::default()).map_err(|e| failed(format!("{e:?}")))?;
        let bytes = made.code_buffer().to_vec();
        // Each call was made with its site as the source position.
        let places = made.buffer.get_srclocs_sorted();
        let site = |back: u32| {
            let n = places.partition_point(|p| p.start < back).checked_sub(1)?;
            (places[n].end >= back).then(|| places[n].loc.as_abs().bits())
        };
        let landing = |handlers: &[MachExceptionHandler]| match handlers {
            [MachExceptionHandler::Default(at)] => at.as_offset(),
            _ => 0,
        };
        let calls = made.buffer.call_sites();
        let calls = calls.map(|c| {
            Some(CallSite { back: c.ret_addr, site: site(c.ret_addr)?, landing: landing(c.exception_handlers) })
        });
        let calls = calls.collect::<Option<_>>().ok_or_else(|| failed("a call has no site"))?;
        let relocs = made.buffer.relocs().to_vec();
        let names = context.func.params.user_named_funcs();
        let link = |r: &MachReloc| match &r.target {
            RelocTarget::ExternalName(ExternalName::User(name)) => {
                Some(Link { at: r.offset, target: target_of(names.get(*name)?)? })
            }
            _ => None,
        };
        let links = relocs.iter().map(link).collect::<Option<_>>();
        let links = links.ok_or_else(|| failed("the code names something outside of it"))?;
        Ok(Translated { bytes, inlined, calls, links, probes, counter, has_loop, names: Vec::new() })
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
        let epoch = vm.code_epoch();
        let unit = vm.new_unit(method);
        let made = self.translate(vm, method, loop_at, unit.number(vm), context)?;
        let code = MachineCode {
            bytes: &made.bytes,
            inlined: &made.inlined,
            calls: &made.calls,
            links: &made.links,
            probes: &made.probes,
            counter: made.counter,
            has_loop: made.has_loop,
            epoch,
        };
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
        let seen = |method: u32| lock(&self.feedback).get(&method).cloned();
        let is_second = seen(method.number()).is_some();
        let is_quick = self.is_quick_first && !is_second;
        let extent = match (is_second, is_quick) {
            (true, _) => Extent::Much,
            (_, true) => Extent::Little,
            _ => Extent::Usual,
        };
        let names = Names::new(vm, matches!(self.cells, Cells::Ahead(Part::App, ..)));
        if names.method(method).is_none() {
            return Err(failed("the class of the method exists only in this session"));
        }
        let mut planner = Planner::new(vm, &names, self.is_hot() && !is_quick, extent, &seen);
        let body = planner.method(source, loop_at)?;
        // Little can be better in code that calls nothing and has no loop.
        let is_simple = body.calls.is_empty() && !body.flow.blocks.iter().any(|b| b.is_loop);
        let quality = if is_quick && !is_simple { Quality::Quick } else { Quality::Best };
        // Code that knows what there is to see does not look again.
        let looks = !is_second && (planner.open_calls > 0 || quality == Quality::Quick);
        let mut builder = FunctionBuilderContext::new();
        let mut sites = planner.sites;
        if looks {
            // Better code can take over in the middle of an activation, and it takes all from registers.
            sites.iter_mut().for_each(|s| s.escapes = true);
        }
        let made = translate::translate(self, vm, &names, body, sites, loop_at, unit, looks, &mut context.func, &mut builder)?;
        let made = self.finish(context, made, quality)?;
        Ok(Translated { names: names.used(), ..made })
    }
}
