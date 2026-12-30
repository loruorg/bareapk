//! Machine code gives the numbers of the interpreter.

use super::*;
use crate::raster::lanes::N;
use crate::shader::runtime::vm::{BANK, Bin, Insn, Un, run};

/// Numbers on both sides of all borders.
const NUMBERS: [f32; 16] = [
    0.0,
    -0.0,
    1.0,
    -1.0,
    0.5,
    -0.5,
    1.5,
    -2.5,
    0.3,
    1e-20,
    -1e20,
    8_388_609.0,
    2_147_483_648.0,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::NAN,
];

/// The outputs of some code for each pair of numbers in the first two registers.
fn outputs(code: &Code, bank: &[Lanes]) -> Vec<Vec<f32>> {
    let mut all = Vec::new();
    for block in 0..NUMBERS.len() * NUMBERS.len() / N {
        let pair = |i: usize| (block * N + i) % (NUMBERS.len() * NUMBERS.len());
        let a = Lanes(std::array::from_fn(|i| NUMBERS[pair(i) % NUMBERS.len()]));
        let b = Lanes(std::array::from_fn(|i| NUMBERS[pair(i) / NUMBERS.len()]));
        let mut out = vec![Lanes::default(); code.output.len()];
        let mut to: Vec<_> = out.iter_mut().collect();
        run(code, bank, N, &[&a, &b], &mut to, &mut |_, _, _, _| {});
        all.extend(out.iter().map(|l| l.0.to_vec()));
    }
    all
}

fn same(a: &[Vec<f32>], b: &[Vec<f32>]) -> bool {
    let near = |(x, y): (&f32, &f32)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan());
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.iter().zip(b).all(near))
}

#[test]
fn each_step_gives_the_same_numbers() {
    use Bin::*;
    use Un::{Abs, Ceil, Floor, InvSqrt, Move, Neg, Not, Sign, Sqrt, Trunc};
    let bank = [Lanes([1.0; N]), Lanes([0.25; N])];
    let mut steps = Vec::new();
    for op in [Move, Neg, Not, Abs, Sign, Floor, Ceil, Trunc, Sqrt, InvSqrt] {
        steps.push((format!("{op:?}"), vec![Insn::Un(op, 2, 0)]));
    }
    for op in [Add, Sub, Mul, Div, Min, Max, Less, LessEqual, Equal, NotEqual, And, Or, Mod] {
        steps.push((format!("{op:?}"), vec![Insn::Bin(op, 2, 0, 1)]));
    }
    // Truth values take another way when they come from a comparison.
    let less = Insn::Bin(Less, 2, 0, 1);
    let equal = Insn::Bin(Equal, 3, 0, 1);
    steps.extend([
        ("both".to_owned(), vec![less, equal, Insn::Bin(And, 2, 2, 3)]),
        ("either".to_owned(), vec![less, equal, Insn::Bin(Or, 2, 2, 3)]),
        ("neither".to_owned(), vec![less, Insn::Un(Not, 2, 2), Insn::Select(2, 2, 0, 1)]),
        ("product".to_owned(), vec![Insn::MulAdd(2, 0, 1, BANK | 1)]),
        ("choice".to_owned(), vec![Insn::Select(2, 0, 1, BANK)]),
        ("mask".to_owned(), vec![Insn::Un(Move, 2, 1), Insn::Masked { to: 2, from: BANK | 1, mask: 0 }]),
        ("old mask".to_owned(), vec![less, Insn::Masked { to: 0, from: 1, mask: 2 }, Insn::Un(Neg, 2, 0)]),
    ]);
    for (name, insns) in steps {
        // One step more, because a part has at least two.
        let insns = [&insns[..], &[Insn::Bin(Add, 4, 2, BANK)]].concat();
        let code = Code { insns, registers: 5, output: vec![2, 4], ..Code::default() };
        let fast = compile(&code, bank.len()).expect("this processor can do it");
        assert!(fast.insns.iter().all(|i| matches!(i, Insn::Native(_))), "{name}");
        assert!(same(&outputs(&code, &bank), &outputs(&fast, &bank)), "{name}");
    }
}

#[test]
fn numbers_go_from_part_to_part() {
    let bank = [Lanes([1.0; N]), Lanes([3.0; N])];
    // Adds the second number three times, and once more where the sum is below one.
    let code = Code {
        insns: vec![
            Insn::Un(Un::Move, 2, 0),
            Insn::Un(Un::Move, 3, 0),
            Insn::SetCounter(0, 3),
            Insn::Bin(Bin::Add, 2, 2, 1),
            Insn::Bin(Bin::Mul, 5, 2, 1),
            Insn::Repeat(0, 3),
            Insn::Bin(Bin::Less, 4, 2, BANK),
            Insn::Bin(Bin::Mul, 5, 5, BANK | 1),
            Insn::JumpIfNone(4, 11),
            Insn::Bin(Bin::Add, 3, 2, 1),
            Insn::Masked { to: 2, from: 3, mask: 4 },
            Insn::Bin(Bin::Sub, 3, 2, 5),
            Insn::Un(Un::Sin, 4, 2),
        ],
        registers: 6,
        counters: 1,
        output: vec![2, 3, 4, 5],
        ..Code::default()
    };
    let fast = compile(&code, bank.len()).unwrap();
    let parts = |code: &Code| code.insns.iter().filter(|i| matches!(i, Insn::Native(_))).count();
    // Before the loop, in it, and all after it with the short branch.
    assert_eq!((parts(&fast), fast.insns.len()), (3, 6));
    assert!(same(&outputs(&code, &bank), &outputs(&fast, &bank)));
}
