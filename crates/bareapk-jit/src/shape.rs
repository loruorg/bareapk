//! The machine types of calls.

use bareapk_vm::Method;
use bareapk_vm::compiled::helper::Helper;
use cranelift_codegen::ir::{AbiParam, Signature, Type, types::*};
use cranelift_codegen::isa::CallConv;

use crate::operands::Bank;

/// Letters of the arguments, the object included, and of the result: `I`, `F`, `J`, `D`, and `V` for no result.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Shape {
    pub args: Vec<u8>,
    pub result: u8,
}

/// All types of one machine type have the same letter.
fn simple(letter: u8) -> u8 {
    match letter {
        b'F' | b'J' | b'D' | b'V' => letter,
        _ => b'I',
    }
}

pub fn type_of(letter: u8) -> Type {
    match Bank::of(letter) {
        Bank::Int => I32,
        Bank::Float => F32,
        Bank::Long => I64,
        Bank::Double => F64,
    }
}

impl Shape {
    pub fn new(args: impl Iterator<Item = u8>, result: u8) -> Shape {
        Shape { args: args.map(simple).collect(), result: simple(result) }
    }

    pub fn of(method: &Method) -> Shape {
        let (result, params) = method.shorty().split_first().unwrap_or((&b'V', &[]));
        let object = (!method.is_static()).then_some(b'L');
        Shape::new(object.into_iter().chain(params.iter().copied()), *result)
    }

    /// The signature of machine code: the environment, the method, then the arguments.
    pub fn signature(&self, conv: CallConv) -> Signature {
        let mut s = Signature::new(conv);
        s.params.extend([value(I64), value(I64)]);
        s.params.extend(self.args.iter().map(|l| value(type_of(*l))));
        if self.result != b'V' {
            s.returns.push(value(type_of(self.result)));
        }
        s
    }
}

/// Some processors want 32-bit integers extended in registers.
fn value(ty: Type) -> AbiParam {
    let p = AbiParam::new(ty);
    if ty == I32 && cfg!(target_arch = "riscv64") { p.sext() } else { p }
}

pub fn helper_signature(h: &Helper, conv: CallConv) -> Signature {
    let mut s = Signature::new(conv);
    s.params.push(value(I64));
    s.params.extend(h.args.iter().map(|l| value(type_of(*l))));
    if h.result != b'V' {
        s.returns.push(value(type_of(h.result)));
    }
    s
}

/// The function of a native method: `fn(data, env, method, words) -> raw`.
pub fn native_signature(conv: CallConv) -> Signature {
    let mut s = Signature::new(conv);
    s.params.extend([value(I64); 4]);
    s.returns.push(value(I64));
    s
}

/// `fn(env, registers) -> raw`.
pub fn loop_signature(conv: CallConv) -> Signature {
    let mut s = Signature::new(conv);
    s.params.extend([value(I64); 2]);
    s.returns.push(value(I64));
    s
}
