//! Runs the steps of a shader one by one, on every processor.

use super::code::{Code, LOOK_ARGUMENTS, Lanes, Step, TRUE};
use super::frame::{Arguments, AtomicCall, Frame, Part, atomic, store};
use super::maths;

/// Registers and places of labels, which stay between two runs.
#[derive(Default)]
pub struct Machine {
    registers: Vec<Lanes>,
    /// Steps since the machine was made ready.
    pub steps: u64,
}

/// The places of the labels of a shader.
pub fn labels(code: &Code) -> Vec<usize> {
    let mut places = vec![0; code.labels as usize];
    for (i, s) in code.steps.iter().enumerate() {
        if let Step::Label(l) = s {
            places[*l as usize] = i;
        }
    }
    places
}

fn choose(mask: &Lanes, yes: &Lanes, no: &Lanes) -> Lanes {
    std::array::from_fn(|i| yes[i] & mask[i] | no[i] & !mask[i])
}

fn is_any(mask: &Lanes) -> bool {
    mask.iter().any(|m| *m != 0)
}

impl Machine {
    pub fn prepare(&mut self, code: &Code) {
        self.steps = 0;
        self.registers.clear();
        self.registers.resize(code.registers as usize, [0; 4]);
    }

    /// Runs a shader up to its end or to the next place where it waits for others. `from` is 0 at the start, and then the
    /// result of the call before.
    ///
    /// # Safety
    /// The addresses in the frame belong to memory of the sizes that the code says, and nobody else changes it meanwhile
    /// except through atomic numbers.
    pub unsafe fn run(&mut self, code: &Code, labels: &[usize], frame: &Frame, from: u32) -> u32 {
        let r = &mut self.registers;
        let get = |r: &[Lanes], i: u32| r[i as usize];
        // SAFETY: the caller has room for all inputs and outputs and for the memory of the code.
        let memory = |at: u32| unsafe { frame.memory.add(at as usize) };
        // SAFETY: a frame has a part for each number.
        let buffer = |n: u32| -> &Part { unsafe { &*frame.buffers.add(n as usize) } };
        let full = [TRUE; 4];
        let mut at = 0;
        if from != 0 {
            let here = |s: &Step| matches!(s, Step::Barrier(n) if *n == from);
            at = code.steps.iter().position(here).map_or(code.steps.len(), |i| i + 1);
        }
        while let Some(step) = code.steps.get(at) {
            at += 1;
            self.steps += 1;
            match step {
                Step::Constant { to, bits } => r[*to as usize] = [*bits; 4],
                Step::Copy { to, from } => r[*to as usize] = get(r, *from),
                Step::One { step, to, a } => r[*to as usize] = maths::one(*step, &get(r, *a)),
                Step::Two { step, to, a, b } => {
                    r[*to as usize] = maths::two(*step, &get(r, *a), &get(r, *b));
                }
                Step::Shift { step, to, a, by } => {
                    r[*to as usize] = maths::two(*step, &get(r, *a), &[u32::from(*by); 4]);
                }
                Step::Select { to, mask, yes, no } => {
                    r[*to as usize] = choose(&get(r, *mask), &get(r, *yes), &get(r, *no));
                }
                // SAFETY: the number is one of an input.
                Step::Input { to, at } => r[*to as usize] = unsafe { *frame.inputs.add(*at as usize) },
                // SAFETY: the number is one of an output.
                Step::Output { at, from } => unsafe { *frame.outputs.add(*at as usize) = get(r, *from) },
                // SAFETY: the place lies in the memory of the code.
                Step::Load { to, at } => r[*to as usize] = unsafe { *memory(*at) },
                Step::Store { at, from, mask } => {
                    let mask = mask.map_or(full, |m| get(r, m));
                    // SAFETY: as above.
                    unsafe { *memory(*at) = choose(&mask, &get(r, *from), &*memory(*at)) };
                }
                Step::LoadAt { to, first, index, count } => {
                    let index = get(r, *index);
                    // SAFETY: `count` places from `first` on lie in the memory of the code.
                    let load = |i: usize| unsafe { (*memory(first + index[i].min(count - 1)))[i] };
                    r[*to as usize] = std::array::from_fn(load);
                }
                Step::StoreAt { first, index, count, from, mask } => {
                    let (index, from) = (get(r, *index), get(r, *from));
                    let mask = mask.map_or(full, |m| get(r, m));
                    for i in (0..4).filter(|i| mask[*i] != 0) {
                        // SAFETY: as above.
                        unsafe { (*memory(first + index[i].min(count - 1)))[i] = from[i] };
                    }
                }
                Step::Uniform { to, buffer: b, at } => r[*to as usize] = [buffer(*b).load(*at); 4],
                Step::LoadBuffer { to, buffer: b, at } => {
                    r[*to as usize] = get(r, *at).map(|at| buffer(*b).load(at));
                }
                Step::StoreBuffer { buffer: b, at, from, mask } => {
                    store(buffer(*b), &get(r, *at), &get(r, *from), &get(r, *mask));
                }
                Step::BufferSize { to, buffer: b } => {
                    r[*to as usize] = [buffer(*b).len.min(u32::MAX.into()) as u32; 4];
                }
                Step::Atomic { step, to, buffer: b, at, value, compare, mask } => {
                    let call = AtomicCall {
                        at: get(r, *at),
                        value: get(r, *value),
                        compare: get(r, *compare),
                        mask: get(r, *mask),
                        step: *step as u32,
                    };
                    r[*to as usize] = atomic(buffer(*b), &call);
                }
                Step::Look(n) => {
                    let call = &code.calls[*n as usize];
                    let mut arguments: Arguments = [[0; 4]; LOOK_ARGUMENTS];
                    for (to, from) in arguments.iter_mut().zip(&call.arguments) {
                        if let Some(from) = from {
                            *to = get(r, *from);
                        }
                    }
                    let mask = call.mask.map_or(full, |m| get(r, m));
                    let mut answer = [[0; 4]; 4];
                    (frame.answer)(frame.pictures, call, &arguments, &mut answer, &mask);
                    for (to, from) in call.to.iter().zip(answer) {
                        if let Some(to) = to {
                            r[*to as usize] = from;
                        }
                    }
                }
                Step::SkipUnless { mask, to } => {
                    if !is_any(&get(r, *mask)) {
                        at = labels[*to as usize];
                    }
                }
                Step::Label(_) => {}
                Step::Repeat { mask, to } => {
                    if is_any(&get(r, *mask)) {
                        at = labels[*to as usize];
                    }
                }
                Step::Barrier(n) => return *n,
            }
        }
        0
    }
}
