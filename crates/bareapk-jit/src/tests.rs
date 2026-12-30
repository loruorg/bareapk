//! Tests that need no platform image. The programs of `tests/fixtures/java` compare all of the compiler with the JVM and
//! with the interpreter, in the tests of `bareapk-vm`.

#[path = "../../bareapk-dex/tests/support/mod.rs"]
#[allow(dead_code)]
mod support;

use bareapk_dex::Dex;
use support::{Aligned, Class, Handler, Method, write};

use crate::Refused;
use crate::facts::Facts;
use crate::flow::Flow;
use crate::operands::Bank;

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
        assert!(flow.blocks.iter().all(|b| !b.is_cold));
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
fn ways_to_an_exception_are_cold() {
    // 0: if-eqz v7,+3  2: return v7  3: if-eqz v6,+3  5: nop  6: throw v6
    let code = vec![0x0738, 3, 0x070f, 0x0638, 3, 0x0000, 0x0627];
    with(&file(&["I"], 1, code, Vec::new()), |_, code| {
        let flow = Flow::new(code, 0, 100).unwrap();
        let cold: Vec<_> = flow.blocks.iter().map(|b| (flow.insns[b.insns.start].pc, b.is_cold)).collect();
        assert_eq!(cold, [(0, false), (2, false), (3, true), (5, true), (6, true)]);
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
