//! Tests that need no platform image. The programs of `tests/fixtures/java` compare all of the compiler with the JVM and
//! with the interpreter, in the tests of `bareapk-vm`.

#[path = "../../bareapk-dex/tests/support/mod.rs"]
#[allow(dead_code)]
mod support;

use std::sync::Arc;

use bareapk_dex::Dex;
use bareapk_vm::compiled::CodeMemory;
use support::{Aligned, Class, Handler, Method, write};

use crate::Refused;
use crate::compile::Shared;
use crate::facts::Facts;
use crate::flow::Flow;
use crate::operands::Bank;
use crate::shape::Shape;

/// A file with one method that has eight registers, of which the last ones are its arguments.
fn file(
    params: &'static [&'static str],
    ins: u16,
    code: Vec<u16>,
    tries: Vec<(u32, u16, Vec<Handler>)>,
) -> Aligned {
    let method = Method {
        name: "work",
        ret: "I",
        params,
        access: 0x9,
        registers: 8,
        ins,
        code,
        tries,
        debug: vec![1, 0, 0],
    };
    let class = Class {
        name: "Lexample/Work;",
        parent: "Ljava/lang/Object;",
        interfaces: &[],
        static_fields: Vec::new(),
        fields: Vec::new(),
        methods: vec![method],
        static_values: Vec::new(),
        annotation: None,
    };
    Aligned::new(&write(&[class], &["Ljava/lang/ArithmeticException;"]).0)
}

fn with<R>(file: &Aligned, f: impl FnOnce(&Dex, &bareapk_dex::Code) -> R) -> R {
    let dex = Dex::parse(file.bytes()).unwrap();
    let data = dex.class_data(&dex.class_def(0).unwrap()).unwrap();
    let code = dex.code(data.methods().unwrap().next().unwrap().unwrap().code_off).unwrap();
    f(&dex, &code)
}

#[test]
fn blocks_loops_and_handlers() {
    // 0: const/4 v0,#0  1: if-lez v7,+7  3: div-int v0,v0,v7  5: add-int/lit8 v7,v7,#-1  7: goto -6  8: return v0
    // 9: const/4 v0,#-1  10: return v0
    let code = vec![0x0012, 0x073d, 7, 0x0093, 0x0700, 0x07d8, 0xff07, 0xfa28, 0x000f, 0xf012, 0x000f];
    let tries = vec![(3, 2, vec![(Some("Ljava/lang/ArithmeticException;"), 9)])];
    with(&file(&["I"], 1, code, tries), |_, code| {
        let flow = Flow::new(code, 0, 100).unwrap();
        let starts: Vec<u32> = flow.blocks.iter().map(|b| flow.insns[b.insns.start].pc).collect();
        assert_eq!(starts, [0, 1, 3, 8, 9]);
        let loops: Vec<bool> = flow.blocks.iter().map(|b| b.is_loop).collect();
        assert_eq!(loops, [false, true, false, false, false]);
        assert_eq!(flow.blocks[1].next, [3, 2], "the jump comes first, then the next instruction");
        let division = flow.insns.iter().find(|s| s.pc == 3).unwrap();
        assert_eq!(flow.catches[division.catches.unwrap()], [4]);
        assert!(flow.insns.iter().filter(|s| s.pc != 3).all(|s| s.catches.is_none()));
        // From the loop on, its head comes first, and nothing in front of it is left.
        let part = Flow::new(code, 1, 100).unwrap();
        assert_eq!(part.insns[part.blocks[0].insns.start].pc, 1);
        assert!(part.insns.iter().all(|s| s.pc != 0));
        assert_eq!(part.order()[0], 0);
        assert_eq!(Flow::new(code, 0, 3).err(), Some(Refused::Large));
        assert_eq!(Flow::new(code, 99, 100).err(), Some(Refused::Damaged));
    });
}

#[test]
fn readers_choose_the_kind_of_a_value() {
    // The arguments: v5 = double[], v6 = int[], v7 = int.
    // 0: aget-wide v0,v5,v7  2: const-wide/16 v2,#0  4: add-double v0,v0,v2  6: aput-wide v0,v5,v7
    // 8: aget v4,v6,v7  10: return v4
    let code = vec![0x0045, 0x0705, 0x0216, 0, 0x00ab, 0x0200, 0x004c, 0x0705, 0x0444, 0x0706, 0x040f];
    with(&file(&["[D", "[I", "I"], 3, code, Vec::new()), |dex, code| {
        let flow = Flow::new(code, 0, 100).unwrap();
        let args = [(5, b'L'), (6, b'L'), (7, b'I')];
        let facts = Facts::new(dex, &flow, 8, b'I', &args, None).unwrap();
        let double = Bank::Double.bit();
        assert_eq!(facts.wanted[..3], [double, double, double]);
        assert_eq!(facts.stored[3], Bank::Double, "the element gets what the addition made");
        assert_eq!(facts.wanted[4], Bank::Int.bit());
        // The second access to the same array needs no check for null, the first one to another array does.
        assert_eq!([0, 3, 4].map(|n| facts.not_null[n]), [false, true, false]);
        assert_eq!(facts.at_entry, [(5, Bank::Int), (6, Bank::Int), (7, Bank::Int)]);
    });
}

#[test]
fn a_reference_is_not_null_only_if_all_ways_say_so() {
    // 0: if-eqz v6,+4  2: array-length v0,v6  3: goto +2  4: nop  5: array-length v1,v6  6: return v1
    let code = vec![0x0638, 4, 0x6021, 0x0228, 0x0000, 0x6121, 0x010f];
    with(&file(&["[I", "I"], 2, code, Vec::new()), |dex, code| {
        let flow = Flow::new(code, 0, 100).unwrap();
        let facts = Facts::new(dex, &flow, 8, b'I', &[(6, b'L'), (7, b'I')], None).unwrap();
        let lengths: Vec<bool> = (0..flow.insns.len())
            .filter(|n| flow.insns[*n].insn.code == 0x21)
            .map(|n| facts.not_null[n])
            .collect();
        assert_eq!(lengths, [true, false]);
    });
}

#[test]
fn damaged_code_is_refused() {
    // Registers that the method does not have, a jump out of it, and a result without a call.
    for code in [vec![0x0090, 0xffff, 0x000f], vec![0x7f28], vec![0x000a, 0x000f]] {
        with(&file(&["I"], 1, code, Vec::new()), |dex, code| {
            let made = Flow::new(code, 0, 100)
                .and_then(|flow| Facts::new(dex, &flow, 8, b'I', &[(7, b'I')], None).map(|_| ()));
            assert_eq!(made, Err(Refused::Damaged));
        });
    }
}

/// More arguments of each kind than any system passes in registers.
#[allow(clippy::too_many_arguments)]
extern "C" fn mix(
    env: usize,
    method: usize,
    a: i32,
    b: i64,
    c: f32,
    d: f64,
    e: i32,
    f: i32,
    g: i64,
    h: i32,
    i: i32,
    j: i64,
    k: f64,
    l: f32,
    m: f64,
    n: f64,
    o: f64,
    p: f64,
    q: f64,
    r: f32,
    s: i32,
) -> f64 {
    assert_eq!((env, method), (0x1234, 0x5678));
    assert_eq!((a, b, e, f, g, h, i, j, s), (-1, i64::MIN, 5, -6, 7 << 40, 8, -9, -10, -19));
    assert_eq!((c, l, r), (1.5, -2.5, 18.25));
    assert_eq!((d, k, m, n, o, p, q), (2.5, -11.0, 13.0, 14.0, 15.0, 16.0, 17.0));
    -0.125
}

#[test]
fn arguments_reach_machine_code_from_memory() {
    let shared = Shared::new(Arc::new(CodeMemory::alone().unwrap()), 0, 0).unwrap();
    let words = |values: &[u64], letters: &[u8]| {
        let mut out = Vec::new();
        for (v, l) in values.iter().zip(letters) {
            out.push(*v as u32);
            if Bank::of(*l).is_wide() {
                out.push((v >> 32) as u32);
            }
        }
        out
    };
    let letters = b"IJFDIIJIIJDFDDDDDFI";
    let (float, double) = (|v: f32| u64::from(v.to_bits()), f64::to_bits);
    let values = [
        -1i32 as u32 as u64,
        i64::MIN as u64,
        float(1.5),
        double(2.5),
        5,
        -6i32 as u32 as u64,
        7 << 40,
        8,
        -9i32 as u32 as u64,
        -10i64 as u64,
        double(-11.0),
        float(-2.5),
        double(13.0),
        double(14.0),
        double(15.0),
        double(16.0),
        double(17.0),
        float(18.25),
        -19i32 as u32 as u64,
    ];
    let shape = Shape::new(letters.iter().copied(), b'D');
    let enter = shared.memory.address(shared.stubs(&shape).unwrap().enter);
    let data = words(&values, letters);
    // SAFETY: the stub has this signature, and calls a function of the shape that it was made for.
    let raw = unsafe {
        let enter =
            std::mem::transmute::<usize, extern "C" fn(usize, usize, *const u32, usize) -> u64>(enter);
        enter(0x1234, 0x5678, data.as_ptr(), mix as *const () as usize)
    };
    assert_eq!(f64::from_bits(raw), -0.125);
    // The same shape has the same stub, and another one its own.
    let enter = shared.stubs(&shape).unwrap().enter;
    assert_eq!(shared.stubs(&shape).unwrap().enter, enter);
    assert_ne!(shared.stubs(&Shape::new(b"I".iter().copied(), b'V')).unwrap().enter, enter);
}

#[test]
fn code_runs_while_more_is_added() {
    let shared = Shared::new(Arc::new(CodeMemory::alone().unwrap()), 0, 0).unwrap();
    let shape = Shape::new(b"I".iter().copied(), b'I');
    let enter = shared.memory.address(shared.stubs(&shape).unwrap().enter);
    extern "C" fn twice(_: usize, _: usize, v: i32) -> i32 {
        v * 2
    }
    std::thread::scope(|s| {
        s.spawn(|| {
            for n in 0..60 {
                let args = (0..n % 8).map(|i| b"IJFD"[(n >> i) % 4]);
                shared.stubs(&Shape::new(args, b"IJFDV"[n % 5])).unwrap();
            }
        });
        for i in 0..20_000 {
            // SAFETY: as above.
            let raw = unsafe {
                let enter = std::mem::transmute::<usize, extern "C" fn(usize, usize, *const u32, usize) -> u64>(
                    enter,
                );
                enter(0, 0, &i, twice as *const () as usize)
            };
            assert_eq!(raw, u64::from(i * 2));
        }
    });
}
