//! What a function still needs when a call that can lead to a collection comes back.

use wasmparser::{
    BlockType, FuncValidator, FunctionBody, Operator, OperatorsReader, ValType, ValidatorResources,
};

use super::calls::Calls;
use super::values::{Origin, Values};
use super::{Failed, Module, can_refer};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Other,
    Get(u32),
    /// Gives a local variable a new value, also when the value stays an operand.
    Set(u32),
    /// A call that can lead to a collection.
    Call,
    /// The end of the function in the middle of it.
    Leave,
}

pub(super) struct Op {
    /// Where it begins in the body.
    pub at: usize,
    pub kind: Kind,
    /// How many loops are around it.
    pub loops: u32,
    /// The next instruction can come after it.
    falls: bool,
}

/// Operands that stay while an instruction runs, although it may lead to a collection.
pub(super) struct Save {
    pub op: usize,
    /// What the instruction takes itself, the last one on top.
    pub taken: Vec<ValType>,
    /// The others, the last one on top.
    pub rest: Vec<Waiting>,
}

/// An operand that waits.
pub(super) struct Waiting {
    /// Its height on the stack of operands.
    pub at: u32,
    pub ty: ValType,
    origin: Origin,
    /// It can have a reference.
    pub can_refer: bool,
}

pub(super) struct Flow {
    pub locals: Vec<ValType>,
    pub ops: Vec<Op>,
    pub saves: Vec<Save>,
    /// For each call that can lead to a collection, the local variables that something reads later.
    pub needs: Vec<(usize, Vec<u32>)>,
    /// Instructions that others jump to, or that come after a jump.
    pub starts: Vec<bool>,
}

/// A block, a loop or an `if` that is not at its end.
struct Open {
    op: usize,
    is_loop: bool,
    can_collect: bool,
    /// Its place in the list of [`Save`].
    save: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Loop,
    If,
    Other,
}

/// Where a jump goes: to the end of a block that began there, or of the function.
const FUNCTION: usize = usize::MAX;

pub(super) fn read(
    module: &Module,
    calls: &Calls,
    body: &FunctionBody<'_>,
    checker: &mut FuncValidator<ValidatorResources>,
    (parameters, stack_pointer): (usize, u32),
) -> Result<Flow, Failed> {
    let begin = body.range().start;
    let mut reader = body.get_binary_reader();
    checker.read_locals(&mut reader)?;
    let mut reader = OperatorsReader::new(reader);
    let mut values = Values::new(stack_pointer, parameters, checker.len_locals() as usize);
    let (mut ops, mut jumps): (Vec<Op>, Vec<(usize, usize)>) = (Vec::new(), Vec::new());
    let mut saves: Vec<(Save, bool)> = Vec::new();
    let mut open = vec![Open { op: FUNCTION, is_loop: false, can_collect: false, save: None }];
    // For each block its end, and for an `if` the start of its other part.
    let (mut ends, mut others, mut shapes) = (Vec::new(), Vec::new(), Vec::new());
    while !reader.eof() {
        let (op, at) = reader.read_with_offset()?;
        let i = ops.len();
        ends.push(0);
        others.push(None);
        shapes.push(match op {
            Operator::Loop { .. } => Shape::Loop,
            Operator::If { .. } => Shape::If,
            _ => Shape::Other,
        });
        let loops = open.iter().filter(|o| o.is_loop).count() as u32;
        let is_dead = checker.get_control_frame(0).is_none_or(|f| f.unreachable);
        let mut label = |depth: u32| jumps.push((i, open[open.len() - 1 - depth as usize].op));
        let (mut kind, mut falls) = (Kind::Other, true);
        // The arguments of a call that can lead to a collection.
        let mut takes = None;
        match &op {
            Operator::LocalGet { local_index: x } => kind = Kind::Get(*x),
            Operator::LocalSet { local_index: x } | Operator::LocalTee { local_index: x } => {
                kind = Kind::Set(*x);
            }
            Operator::Call { function_index: f } if calls.reaches(*f) => {
                // A function that does not write what it needs leaves that to its caller.
                takes = Some(if calls.keeps(*f) { module.type_of(*f).params().len() } else { 0 });
            }
            Operator::CallIndirect { type_index: t, .. } if calls.reaches_through(*t) => {
                takes = Some(module.types[*t as usize].params().len() + 1);
            }
            Operator::Block { blockty } | Operator::Loop { blockty } | Operator::If { blockty } => {
                let taken = usize::from(shapes[i] == Shape::If)
                    + match blockty {
                        BlockType::FuncType(t) => module.types[*t as usize].params().len(),
                        _ => 0,
                    };
                let save = (!is_dead).then(|| rest(checker, &values, i, taken)).flatten().map(|s| {
                    saves.push((s, false));
                    saves.len() - 1
                });
                open.push(Open { op: i, is_loop: shapes[i] == Shape::Loop, can_collect: false, save });
            }
            Operator::Else => {
                let of = open.last().ok_or("an `else` without its `if`")?.op;
                others[of] = Some(i + 1);
                jumps.push((i, of));
                falls = false;
            }
            Operator::End => {
                let done = open.pop().ok_or("an `end` too much")?;
                if done.op != FUNCTION {
                    ends[done.op] = i;
                }
                if done.can_collect {
                    done.save.into_iter().for_each(|s| saves[s].1 = true);
                    open.last_mut().into_iter().for_each(|o| o.can_collect = true);
                }
            }
            Operator::Br { relative_depth: d } => {
                label(*d);
                falls = false;
            }
            Operator::BrIf { relative_depth: d } => label(*d),
            Operator::BrTable { targets } => {
                label(targets.default());
                for d in targets.targets() {
                    label(d?);
                }
                falls = false;
            }
            Operator::Return | Operator::ReturnCall { .. } | Operator::ReturnCallIndirect { .. } => {
                (kind, falls) = (Kind::Leave, false);
            }
            Operator::Unreachable => falls = false,
            other if is_strange(other) => return Err(format!("this step does not know {other:?}").into()),
            _ => {}
        }
        if let Some(taken) = takes.filter(|_| !is_dead) {
            kind = Kind::Call;
            open.last_mut().into_iter().for_each(|o| o.can_collect = true);
            saves.extend(rest(checker, &values, i, taken).map(|s| (s, true)));
        }
        values.follow(checker, &op);
        checker.op(at, &op)?;
        ops.push(Op { at: (at - begin) as usize, kind, loops, falls });
    }
    reader.finish()?;
    let locals: Vec<ValType> = (0..checker.len_locals()).filter_map(|x| checker.get_local_type(x)).collect();
    let mut to: Vec<Vec<usize>> = vec![Vec::new(); ops.len()];
    for (from, block) in jumps {
        to[from].push(match block {
            FUNCTION => ops.len() - 1,
            block if shapes[block] == Shape::Loop => block,
            block => ends[block],
        });
    }
    // An `if` can go to its other part, or behind it when there is none.
    for i in (0..ops.len()).filter(|i| shapes[*i] == Shape::If) {
        to[i].push(others[i].unwrap_or(ends[i]));
    }
    let can = values.finish();
    let counts: Vec<bool> = locals.iter().zip(&can).map(|(ty, can)| can_refer(*ty) && *can).collect();
    let (starts, needs) = needs(&ops, &to, &counts);
    let saves = saves.into_iter().filter(|(_, is_used)| *is_used).filter_map(|(mut s, _)| {
        for w in &mut s.rest {
            let can_be = w.origin.as_ref().is_none_or(|all| all.iter().any(|x| can[*x as usize]));
            w.can_refer = can_refer(w.ty) && can_be;
        }
        // Those below the first one that counts can stay where they are.
        s.rest.drain(..s.rest.iter().position(|w| w.can_refer)?);
        Some(s)
    });
    let saves = saves.collect();
    Ok(Flow { locals, ops, saves, needs, starts })
}

/// Instructions that change the flow in a way that Rust programs for the web do not have.
fn is_strange(op: &Operator<'_>) -> bool {
    use Operator::*;
    matches!(
        op,
        TryTable { .. }
            | Throw { .. }
            | ThrowRef
            | Try { .. }
            | Catch { .. }
            | CatchAll
            | Delegate { .. }
            | Rethrow { .. }
            | CallRef { .. }
            | ReturnCallRef { .. }
            | BrOnNull { .. }
            | BrOnNonNull { .. }
            | BrOnCast { .. }
            | BrOnCastFail { .. }
    )
}

/// The operands of this block that an instruction leaves where they are. None if there are none.
fn rest(
    checker: &FuncValidator<ValidatorResources>,
    values: &Values,
    op: usize,
    taken: usize,
) -> Option<Save> {
    let low = checker.get_control_frame(0)?.height;
    let height = checker.operand_stack_height() as usize;
    let ty = |at: usize| checker.get_operand_type(height - 1 - at).flatten();
    let wait = |at: usize| {
        Some(Waiting { at: at as u32, ty: ty(at)?, origin: values.operand(at), can_refer: false })
    };
    let rest: Vec<Waiting> = (low..height.checked_sub(taken)?).map(wait).collect::<Option<_>>()?;
    let taken = (height - taken..height).map(ty).collect::<Option<_>>()?;
    (!rest.is_empty()).then_some(Save { op, taken, rest })
}

/// A set of local variables for each part of the function.
struct Sets {
    words: usize,
    bits: Vec<u64>,
}

impl Sets {
    fn new(count: usize, locals: usize) -> Sets {
        let words = locals.div_ceil(64);
        Sets { words, bits: vec![0; count * words] }
    }

    fn get(&self, n: usize) -> &[u64] {
        &self.bits[n * self.words..][..self.words]
    }

    fn get_mut(&mut self, n: usize) -> &mut [u64] {
        &mut self.bits[n * self.words..][..self.words]
    }
}

/// Finds the starts of the parts that run from one end to the other, and the local variables that each call needs later. `counts`
/// tells for each local variable if it can have a reference.
fn needs(ops: &[Op], to: &[Vec<usize>], counts: &[bool]) -> (Vec<bool>, Vec<(usize, Vec<u32>)>) {
    let mut starts = vec![false; ops.len() + 1];
    starts[0] = true;
    for (i, op) in ops.iter().enumerate() {
        to[i].iter().for_each(|t| starts[*t] = true);
        starts[i + 1] |= !to[i].is_empty() || !op.falls;
    }
    let begins: Vec<usize> = (0..ops.len()).filter(|i| starts[*i]).collect();
    let end_of = |p: usize| begins.get(p + 1).copied().unwrap_or(ops.len());
    let mut part_of = vec![0; ops.len()];
    for p in 0..begins.len() {
        part_of[begins[p]..end_of(p)].fill(p);
    }
    let (mut reads, mut writes) =
        (Sets::new(begins.len(), counts.len()), Sets::new(begins.len(), counts.len()));
    for (p, begin) in begins.iter().enumerate() {
        for op in ops[*begin..end_of(p)].iter().rev() {
            match op.kind {
                Kind::Get(x) => reads.get_mut(p)[x as usize / 64] |= 1 << (x % 64),
                Kind::Set(x) => {
                    reads.get_mut(p)[x as usize / 64] &= !(1 << (x % 64));
                    writes.get_mut(p)[x as usize / 64] |= 1 << (x % 64);
                }
                _ => {}
            }
        }
    }
    // What is needed at the start of each part.
    let mut live = Sets::new(begins.len(), counts.len());
    let after = |live: &Sets, p: usize| {
        let last = end_of(p) - 1;
        let mut out = vec![0; live.words];
        let next = (ops[last].falls && last + 1 < ops.len()).then_some(last + 1);
        for t in to[last].iter().copied().chain(next) {
            out.iter_mut().zip(live.get(part_of[t])).for_each(|(a, b)| *a |= b);
        }
        out
    };
    loop {
        let mut is_done = true;
        for p in (0..begins.len()).rev() {
            let out = after(&live, p);
            for (w, out) in out.into_iter().enumerate() {
                let new = reads.get(p)[w] | out & !writes.get(p)[w];
                is_done &= live.get(p)[w] == new;
                live.get_mut(p)[w] = new;
            }
        }
        if is_done {
            break;
        }
    }
    let mut found = Vec::new();
    for (p, begin) in begins.iter().enumerate() {
        let mut now = after(&live, p);
        for i in (*begin..end_of(p)).rev() {
            match ops[i].kind {
                Kind::Get(x) => now[x as usize / 64] |= 1 << (x % 64),
                Kind::Set(x) => now[x as usize / 64] &= !(1 << (x % 64)),
                Kind::Call => {
                    let is_needed = |x: &u32| now[*x as usize / 64] >> (x % 64) & 1 != 0;
                    let all = (0..counts.len() as u32).filter(is_needed);
                    found.push((i, all.filter(|x| counts[*x as usize]).collect()));
                }
                _ => {}
            }
        }
    }
    found.sort_unstable_by_key(|(i, _)| *i);
    (starts, found)
}
