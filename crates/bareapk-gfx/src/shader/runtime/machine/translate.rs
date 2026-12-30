//! From the steps of a program to Cranelift.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use cranelift_codegen::Context;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::types::{F32X4, I32X4, I64};
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, Signature, Value};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

use super::Machine;
use crate::raster::lanes::{Lanes, N};
use crate::shader::runtime::live::Live;
use crate::shader::runtime::vm::{BANK, Bin, Code, Insn, Slot, Un};

/// Larger programs would keep Cranelift busy for too long.
const MOST_STEPS: usize = 4000;
/// Steps of one part. The time for a part grows faster than its length.
const LONGEST: usize = 400;
/// A branch with at most this many steps always runs. Its results count only where its mask is set, and a jump would end the
/// part.
const SHORT_BRANCH: usize = 60;
/// Fewer steps are not worth the call.
const SHORTEST: usize = 2;
/// Parts start at multiples of this.
const ALIGN: usize = 32;
const PIXELS: i64 = 4;

fn is_simple(insn: &Insn) -> bool {
    match insn {
        Insn::Un(op, ..) => matches!(
            op,
            Un::Move
                | Un::Neg
                | Un::Not
                | Un::Abs
                | Un::Sign
                | Un::Floor
                | Un::Ceil
                | Un::Trunc
                | Un::Sqrt
                | Un::InvSqrt
        ),
        Insn::Bin(op, ..) => !matches!(op, Bin::Atan2 | Bin::Pow),
        Insn::MulAdd(..) | Insn::Select(..) | Insn::Masked { .. } => true,
        _ => false,
    }
}

fn isa() -> Option<OwnedTargetIsa> {
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", "speed"),
        ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        // Windows gives a stack its pages one after the other, so no function may jump over one.
        ("enable_probestack", if cfg!(windows) { "true" } else { "false" }),
        ("probestack_strategy", "inline"),
        ("unwind_info", "false"),
    ] {
        flags.set(name, value).ok()?;
    }
    cranelift_native::builder().ok()?.finish(settings::Flags::new(flags)).ok()
}

/// The program with machine code for its straight parts. None when it has none, or when the processor or the system does not
/// allow it. `bank` is the number of its constants.
pub fn compile(code: &Code, bank: usize) -> Option<Code> {
    let code = &without_short_jumps(code);
    let n = code.insns.len();
    if n > MOST_STEPS || code.registers >= BANK as usize {
        return None;
    }
    let mut target = vec![false; n + 1];
    for i in &code.insns {
        if let Insn::Jump(t) | Insn::JumpIfNone(_, t) | Insn::Repeat(_, t) = i {
            *target.get_mut(*t as usize)? = true;
        }
    }
    let (isa, live) = (isa()?, Live::of(code));
    let mut context = Context::new();
    let mut builder = FunctionBuilderContext::new();
    let (mut bytes, mut starts) = (Vec::new(), Vec::new());
    let mut insns = Vec::with_capacity(n);
    let mut place = vec![0u32; n + 1];
    let mut i = 0;
    while i < n {
        let more = (i + 1..n.min(i + LONGEST)).find(|k| target[*k] || !is_simple(&code.insns[*k]));
        let end = if is_simple(&code.insns[i]) { more.unwrap_or(n.min(i + LONGEST)) } else { i + 1 };
        let here = insns.len() as u32;
        if end - i < SHORTEST {
            for k in i..end {
                place[k] = insns.len() as u32;
                insns.push(code.insns[k]);
            }
            i = end;
            continue;
        }
        place[i..end].fill(here);
        context.clear();
        context.func.signature = signature();
        let b = FunctionBuilder::new(&mut context.func, &mut builder);
        part(b, code, i..end, &live, isa.frontend_config());
        let made = context.compile(&*isa, &mut Default::default()).ok()?;
        if !made.buffer.relocs().is_empty() {
            // It calls a function for something that this processor cannot do.
            return None;
        }
        bytes.resize(bytes.len().next_multiple_of(ALIGN), 0);
        starts.push(bytes.len() as u32);
        bytes.extend_from_slice(made.code_buffer());
        insns.push(Insn::Native(u16::try_from(starts.len() - 1).ok()?));
        i = end;
    }
    if starts.is_empty() {
        return None;
    }
    place[n] = insns.len() as u32;
    let insns = insns.into_iter().map(|insn| moved(insn, &place)).collect();
    let memory = bareapk_mem::Code::new(&bytes).ok()?;
    let machine = Machine { code: memory, starts, registers: code.registers, bank };
    Some(Code { insns, machine: Some(Arc::new(machine)), ..code.clone() })
}

fn without_short_jumps(code: &Code) -> Code {
    let n = code.insns.len();
    let mut gone = vec![false; n];
    // A branch inside of another one loses its jump first.
    for i in (0..n).rev() {
        if let Insn::JumpIfNone(_, end) = code.insns[i] {
            let end = end as usize;
            let mut body = (i + 1..end.min(n)).filter(|k| !gone[*k]);
            gone[i] = end > i && end - i <= SHORT_BRANCH && body.all(|k| is_simple(&code.insns[k]));
        }
    }
    let mut place = Vec::with_capacity(n + 1);
    let mut left = 0;
    for gone in &gone {
        place.push(left);
        left += u32::from(!gone);
    }
    place.push(left);
    let kept = code.insns.iter().zip(&gone).filter(|(_, gone)| !**gone);
    let insns = kept.map(|(insn, _)| moved(*insn, &place)).collect();
    Code { insns, ..code.clone() }
}

/// The step with the new place of its jump.
fn moved(mut insn: Insn, place: &[u32]) -> Insn {
    if let Insn::Jump(t) | Insn::JumpIfNone(_, t) | Insn::Repeat(_, t) = &mut insn {
        *t = place.get(*t as usize).copied().unwrap_or(*t);
    }
    insn
}

/// A part gets the registers and the constants.
fn signature() -> Signature {
    let mut s = Signature::new(CallConv::SystemV);
    s.params.extend([AbiParam::new(I64); 2]);
    s
}

/// What a register holds: its number, and for a truth value also its bits.
#[derive(Clone, Copy)]
struct Held {
    number: Value,
    truth: Option<Value>,
}

struct Part<'a> {
    b: FunctionBuilder<'a>,
    /// The first of the four pixels in the first register and in the first constant.
    regs: Value,
    bank: Value,
    held: HashMap<Slot, Held>,
}

fn part(
    mut b: FunctionBuilder<'_>,
    code: &Code,
    steps: Range<usize>,
    live: &Live,
    config: cranelift_codegen::isa::TargetFrontendConfig,
) {
    let (entry, body, exit) = (b.create_block(), b.create_block(), b.create_block());
    b.append_block_params_for_function_params(entry);
    b.append_block_param(body, I64);
    b.switch_to_block(entry);
    let (regs, bank) = (b.block_params(entry)[0], b.block_params(entry)[1]);
    let zero = b.ins().iconst(I64, 0);
    b.ins().jump(body, &[zero.into()]);
    b.switch_to_block(body);
    let at = b.block_params(body)[0];
    let (regs, bank) = (b.ins().iadd(regs, at), b.ins().iadd(bank, at));
    let mut p = Part { b, regs, bank, held: HashMap::new() };
    let mut written = Vec::new();
    for insn in &code.insns[steps.clone()] {
        written.extend(p.step(insn));
    }
    written.sort_unstable();
    written.dedup();
    for r in written.into_iter().filter(|r| live.is_live(steps.end, *r)) {
        let v = p.held[&r].number;
        p.b.ins().store(MemFlagsData::trusted(), v, p.regs, offset(r));
    }
    let Part { mut b, .. } = p;
    let next = b.ins().iadd_imm_s(at, PIXELS * size_of::<f32>() as i64);
    let more = b.ins().icmp_imm_u(IntCC::UnsignedLessThan, next, size_of::<Lanes>() as i64);
    b.ins().brif(more, body, &[next.into()], exit, &[]);
    b.switch_to_block(exit);
    b.ins().return_(&[]);
    b.seal_all_blocks();
    b.finalize(config);
}

/// Where the numbers of a register or a constant start.
fn offset(s: Slot) -> i32 {
    const { assert!(size_of::<Lanes>() == N * 4) };
    i32::from(s & !BANK) * size_of::<Lanes>() as i32
}

impl Part<'_> {
    fn read(&mut self, s: Slot) -> Held {
        if let Some(held) = self.held.get(&s) {
            return *held;
        }
        let (from, flags) = if s & BANK != 0 {
            (self.bank, MemFlagsData::trusted().with_readonly(true))
        } else {
            (self.regs, MemFlagsData::trusted())
        };
        let number = self.b.ins().load(F32X4, flags, from, offset(s));
        let held = Held { number, truth: None };
        self.held.insert(s, held);
        held
    }

    fn splat(&mut self, v: f32) -> Value {
        let v = self.b.ins().f32const(v);
        self.b.ins().splat(F32X4, v)
    }

    /// One or zero for a comparison.
    fn truth(&mut self, bits: Value) -> Held {
        let one = self.splat(1.0);
        let one = self.b.ins().bitcast(I32X4, MemFlagsData::new(), one);
        let number = self.b.ins().band(bits, one);
        let number = self.b.ins().bitcast(F32X4, MemFlagsData::new(), number);
        Held { number, truth: Some(bits) }
    }

    fn compare(&mut self, how: FloatCC, a: Value, b: Value) -> Held {
        let bits = self.b.ins().fcmp(how, a, b);
        self.truth(bits)
    }

    /// Bits that are set where a number is not zero.
    fn bits(&mut self, v: Held) -> Value {
        v.truth.unwrap_or_else(|| {
            let zero = self.splat(0.0);
            self.b.ins().fcmp(FloatCC::NotEqual, v.number, zero)
        })
    }

    fn choose(&mut self, bits: Value, yes: Value, no: Value) -> Value {
        let bits = self.b.ins().bitcast(F32X4, MemFlagsData::new(), bits);
        self.b.ins().bitselect(bits, yes, no)
    }

    /// `if a < b { yes } else { no }`
    fn choose_less(&mut self, (a, b): (Value, Value), yes: Value, no: Value) -> Value {
        let less = self.b.ins().fcmp(FloatCC::LessThan, a, b);
        self.choose(less, yes, no)
    }

    /// Makes a step. Gives the register that it writes.
    fn step(&mut self, insn: &Insn) -> Option<Slot> {
        let (to, held) = match *insn {
            Insn::Un(op, to, a) => {
                let a = self.read(a);
                (to, self.unary(op, a))
            }
            Insn::Bin(op, to, a, b) => {
                let (a, b) = (self.read(a), self.read(b));
                (to, self.binary(op, a, b))
            }
            Insn::MulAdd(to, a, b, c) => {
                let [a, b, c] = [a, b, c].map(|s| self.read(s).number);
                let product = self.b.ins().fmul(a, b);
                (to, plain(self.b.ins().fadd(product, c)))
            }
            Insn::Select(to, c, a, b) => {
                let [c, a, b] = [c, a, b].map(|s| self.read(s));
                let bits = self.bits(c);
                (to, plain(self.choose(bits, a.number, b.number)))
            }
            Insn::Masked { to, from, mask } => {
                let [mask, from, old] = [mask, from, to].map(|s| self.read(s));
                let bits = self.bits(mask);
                (to, plain(self.choose(bits, from.number, old.number)))
            }
            _ => return None,
        };
        self.held.insert(to, held);
        Some(to)
    }

    fn unary(&mut self, op: Un, a: Held) -> Held {
        let v = a.number;
        plain(match op {
            Un::Move => return a,
            Un::Not => {
                if let Some(bits) = a.truth {
                    let bits = self.b.ins().bnot(bits);
                    return self.truth(bits);
                }
                let one = self.splat(1.0);
                self.b.ins().fsub(one, v)
            }
            Un::Neg => self.b.ins().fneg(v),
            Un::Abs => self.b.ins().fabs(v),
            Un::Sign => {
                let [zero, up, down] = [0.0, 1.0, -1.0].map(|k| self.splat(k));
                let below = self.choose_less((v, zero), down, zero);
                self.choose_less((zero, v), up, below)
            }
            Un::Floor => self.b.ins().floor(v),
            Un::Ceil => self.b.ins().ceil(v),
            Un::Trunc => self.b.ins().trunc(v),
            Un::InvSqrt => {
                let one = self.splat(1.0);
                let root = self.b.ins().sqrt(v);
                self.b.ins().fdiv(one, root)
            }
            // `is_simple` lets no other operation through.
            _ => self.b.ins().sqrt(v),
        })
    }

    fn binary(&mut self, op: Bin, x: Held, y: Held) -> Held {
        let (a, b) = (x.number, y.number);
        plain(match op {
            Bin::Add => self.b.ins().fadd(a, b),
            Bin::Sub => self.b.ins().fsub(a, b),
            Bin::Mul => self.b.ins().fmul(a, b),
            Bin::Div => self.b.ins().fdiv(a, b),
            Bin::Min => self.choose_less((b, a), b, a),
            Bin::Max => self.choose_less((a, b), b, a),
            Bin::Less => return self.compare(FloatCC::LessThan, a, b),
            Bin::LessEqual => return self.compare(FloatCC::LessThanOrEqual, a, b),
            Bin::Equal => return self.compare(FloatCC::Equal, a, b),
            Bin::NotEqual => return self.compare(FloatCC::NotEqual, a, b),
            Bin::And | Bin::Or => {
                if let (Some(p), Some(q)) = (x.truth, y.truth) {
                    let ins = self.b.ins();
                    let bits = if op == Bin::And { ins.band(p, q) } else { ins.bor(p, q) };
                    return self.truth(bits);
                }
                if op == Bin::And { self.b.ins().fmul(a, b) } else { self.choose_less((a, b), b, a) }
            }
            // `x - y * floor(x / y)`. `is_simple` lets no other operation through.
            _ => {
                let whole = self.b.ins().fdiv(a, b);
                let whole = self.b.ins().floor(whole);
                let whole = self.b.ins().fmul(b, whole);
                self.b.ins().fsub(a, whole)
            }
        })
    }
}

fn plain(number: Value) -> Held {
    Held { number, truth: None }
}
