//! Which values are certainly no references: constants, results of comparisons, small numbers from memory, and places on the
//! stack. Nearly each function keeps the place of its own part of the stack, so this saves much.

use wasmparser::{FuncValidator, Operator, ValidatorResources};

/// What a value is made of: nothing that can be a reference, but for these local variables. None if nobody knows.
pub(super) type Origin = Option<Vec<u32>>;

pub(super) struct Values {
    stack_pointer: u32,
    /// For each operand.
    operands: Vec<Origin>,
    /// For each local variable, all that it gets. None if something in there can be a reference.
    locals: Vec<Origin>,
}

impl Values {
    pub fn new(stack_pointer: u32, parameters: usize, locals: usize) -> Values {
        // Whoever calls a function can give it a reference. All others are zero at the start.
        let start = |x| if x < parameters { None } else { Some(Vec::new()) };
        Values { stack_pointer, operands: Vec::new(), locals: (0..locals).map(start).collect() }
    }

    /// The origin of the operand at this height.
    pub fn operand(&self, height: usize) -> Origin {
        self.operands.get(height).cloned().flatten()
    }

    /// Follows an instruction. `checker` has not seen it yet.
    pub fn follow(&mut self, checker: &FuncValidator<ValidatorResources>, op: &Operator<'_>) {
        use Operator::*;
        self.operands.resize(checker.operand_stack_height() as usize, None);
        let Some((takes, gives)) = op.operator_arity(checker) else { return self.operands.clear() };
        let from = self.operands.len().saturating_sub(takes as usize);
        let taken = self.operands.split_off(from);
        let made = match op {
            _ if gives != 1 => {
                if let LocalSet { local_index: x } = op {
                    self.set(*x, taken.into_iter().next().flatten());
                }
                // What a block gives can come from several places.
                return self.operands.resize(from + gives as usize, None);
            }
            LocalGet { local_index: x } => Some(vec![*x]),
            LocalTee { local_index: x } => {
                self.set(*x, taken.into_iter().next().flatten());
                Some(vec![*x])
            }
            GlobalGet { global_index: g } if *g == self.stack_pointer => Some(Vec::new()),
            I32Const { .. } | I64Const { .. } | V128Const { .. } => Some(Vec::new()),
            // Results of one bit, and numbers that are smaller than each reference.
            I32Eqz
            | I32Eq
            | I32Ne
            | I32LtS
            | I32LtU
            | I32GtS
            | I32GtU
            | I32LeS
            | I32LeU
            | I32GeS
            | I32GeU
            | I64Eqz
            | I64Eq
            | I64Ne
            | I64LtS
            | I64LtU
            | I64GtS
            | I64GtU
            | I64LeS
            | I64LeU
            | I64GeS
            | I64GeU
            | F32Eq
            | F32Ne
            | F32Lt
            | F32Gt
            | F32Le
            | F32Ge
            | F64Eq
            | F64Ne
            | F64Lt
            | F64Gt
            | F64Le
            | F64Ge
            | I32Clz
            | I32Ctz
            | I32Popcnt
            | I64Clz
            | I64Ctz
            | I64Popcnt
            | I32Load8S { .. }
            | I32Load8U { .. }
            | I32Load16S { .. }
            | I32Load16U { .. }
            | I64Load8S { .. }
            | I64Load8U { .. }
            | I64Load16S { .. }
            | I64Load16U { .. }
            | I32AtomicLoad8U { .. }
            | I32AtomicLoad16U { .. }
            | MemorySize { .. } => Some(Vec::new()),
            // Made of such numbers, or the same number in another form.
            I32Add | I32Sub | I32Mul | I32And | I32Or | I32Xor | I32Shl | I32ShrS | I32ShrU | I64Add
            | I64Sub | I64Mul | I64And | I64Or | I64Xor | I64Shl | I64ShrS | I64ShrU | I32WrapI64
            | I64ExtendI32S | I64ExtendI32U | I32Extend8S | I32Extend16S => join(&taken),
            // The last one is the condition.
            Select | TypedSelect { .. } => join(&taken[..taken.len().saturating_sub(1)]),
            _ => None,
        };
        self.operands.push(made);
    }

    fn set(&mut self, local: u32, origin: Origin) {
        let known = &mut self.locals[local as usize];
        match (known.as_mut(), origin) {
            (Some(all), Some(more)) => {
                for x in more {
                    if x != local && !all.contains(&x) {
                        all.push(x);
                    }
                }
            }
            _ => *known = None,
        }
    }

    /// For each local variable, whether it can have a reference.
    pub fn finish(self) -> Vec<bool> {
        let mut can: Vec<bool> = self.locals.iter().map(Option::is_none).collect();
        loop {
            let new = |x: usize| !can[x] && self.locals[x].iter().flatten().any(|from| can[*from as usize]);
            let more: Vec<usize> = (0..can.len()).filter(|x| new(*x)).collect();
            if more.is_empty() {
                return can;
            }
            more.into_iter().for_each(|x| can[x] = true);
        }
    }
}

fn join(all: &[Origin]) -> Origin {
    let mut out = Vec::new();
    for x in all.iter().map(Option::as_ref).collect::<Option<Vec<_>>>()?.into_iter().flatten() {
        if !out.contains(x) {
            out.push(*x);
        }
    }
    Some(out)
}
