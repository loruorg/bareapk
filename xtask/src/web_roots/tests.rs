//! The programs run in an interpreter. The host function `with_registers` looks at the stack in linear memory, as the collector
//! does.

use wasmi::{Caller, Engine, Extern, Linker, Module, Store};

use super::{Report, convert};

const TOP: usize = 65536;

/// What the collector has seen: for each call all words of the stack.
type Seen = Vec<Vec<u32>>;

/// Runs `test` of a program with one number, before and after the step. Gives what the collector saw after it.
fn run(functions: &str, argument: i32, wanted: i32) -> Seen {
    run_with(functions, argument, wanted, &[]).0
}

fn run_with(functions: &str, argument: i32, wanted: i32, owners: &[&str]) -> (Seen, Report) {
    let text = format!(
        r#"(module
            (import "host" "with_registers" (func $with_registers))
            (memory (export "memory") 2)
            (table 4 funcref)
            (global $__stack_pointer (export "stack") (mut i32) (i32.const {TOP}))
            {functions})"#
    );
    let before = wat::parse_str(text).unwrap();
    let (after, report) = convert(&before, "with_registers", owners).unwrap();
    wasmparser::Validator::new().validate_all(&after).unwrap();
    assert!(report.changed > 0, "{report:?}");
    assert_eq!(execute(&before, argument).0, wanted, "the program itself is wrong");
    let (result, seen) = execute(&after, argument);
    assert_eq!(result, wanted);
    assert!(!seen.is_empty(), "nobody has collected");
    (seen, report)
}

fn execute(wasm: &[u8], argument: i32) -> (i32, Seen) {
    let engine = Engine::default();
    let mut store = Store::new(&engine, Seen::new());
    let mut linker = Linker::new(&engine);
    let look = |mut caller: Caller<'_, Seen>| {
        let stack = caller.get_export("stack").and_then(Extern::into_global).unwrap();
        let from = stack.get(&caller).i32().unwrap() as usize;
        let memory = caller.get_export("memory").and_then(Extern::into_memory).unwrap();
        let bytes = &memory.data(&caller)[from..TOP];
        let words = bytes.as_chunks().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
        caller.data_mut().push(words);
    };
    linker.func_wrap("host", "with_registers", look).unwrap();
    let module = Module::new(&engine, wasm).unwrap();
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let test = instance.get_typed_func::<i32, i32>(&store, "test").unwrap();
    let result = test.call(&mut store, argument).unwrap();
    let stack = instance.get_global(&store, "stack").unwrap();
    assert_eq!(stack.get(&store).i32(), Some(TOP as i32), "the stack pointer is not back");
    (result, store.into_data())
}

fn has(words: &[u32], wanted: &[u32]) -> bool {
    wanted.iter().all(|w| words.contains(w))
}

/// The compiler reads two references that lie side by side as one number.
#[test]
fn two_references_in_one_number() {
    let seen = run(
        r#"(data (i32.const 64) "\11\11\11\11\22\22\22\22")
        (func (export "test") (param i32) (result i32) (local $two i64)
            (local.set $two (i64.load (local.get 0)))
            (call $with_registers)
            (i64.store offset=8 (local.get 0) (local.get $two))
            (i32.load offset=12 (local.get 0)))"#,
        64,
        0x2222_2222,
    );
    assert!(has(&seen[0], &[0x1111_1111, 0x2222_2222, 64]), "{seen:x?}");
}

#[test]
fn four_references_in_a_vector() {
    let seen = run(
        r#"(data (i32.const 64) "\a1\00\00\00\a2\00\00\00\a3\00\00\00\a4\00\00\00")
        (func (export "test") (param i32) (result i32) (local $four v128)
            (local.set $four (v128.load (local.get 0)))
            (call $with_registers)
            (i32x4.extract_lane 3 (local.get $four)))"#,
        64,
        0xa4,
    );
    assert!(has(&seen[0], &[0xa1, 0xa2, 0xa3, 0xa4]), "{seen:x?}");
}

/// Operands wait while the ones after them are made, also around a block. The ones that are no numbers for it stay in order.
#[test]
fn operands_that_wait() {
    let seen = run(
        r#"(func $collect (param i32) (result i32) (call $with_registers) (local.get 0))
        (func (export "test") (param $n i32) (result i32) (local $sum i32)
            (i32.mul (local.get $n) (i32.const 3))
            (block (result i32)
                (i32.add (local.get $n) (i32.const 0x500))
                (f64.const 1.5)
                (i64.extend_i32_u (i32.add (local.get $n) (i32.const 0x700)))
                (i64.extend_i32_u (call $collect (i32.const 9)))
                i64.add i32.wrap_i64 local.set $sum
                i32.trunc_f64_u i32.add local.get $sum i32.add)
            i32.add)"#,
        0x10,
        0x30 + 0x510 + 1 + 0x719,
    );
    assert!(has(&seen[0], &[0x30, 0x510, 0x710]), "{seen:x?}");
}

/// The value changes in each round, and each way out of the function brings the stack pointer back.
#[test]
fn rounds_and_ways_out() {
    let functions = r#"(data (i32.const 64) "\00\01\00\00")
        (func (export "test") (param $n i32) (result i32) (local $i i32) (local $sum i32)
            (loop $again
                (local.set $sum (i32.add (local.get $sum) (i32.load (i32.const 64))))
                (call $with_registers)
                (if (i32.eq (local.get $n) (i32.const 77)) (then (return (i32.const 1))))
                (br_if 1 (i32.const 2) (i32.eq (local.get $n) (i32.const 78)))
                (drop)
                (local.set $i (i32.add (local.get $i) (i32.const 1)))
                (br_if $again (i32.lt_u (local.get $i) (local.get $n))))
            (local.get $sum))"#;
    let seen = run(functions, 3, 0x300);
    for (round, words) in seen.iter().enumerate() {
        assert!(has(words, &[0x100 * (round as u32 + 1)]), "round {round}: {words:x?}");
    }
    assert_eq!((run(functions, 77, 1).len(), run(functions, 78, 2).len()), (1, 1));
}

#[test]
fn a_call_of_itself_and_through_a_table() {
    let seen = run(
        r#"(elem (i32.const 1) $down)
        (type $down (func (param i32) (result i32)))
        (func $down (param $n i32) (result i32) (local $own i32)
            (local.set $own (i32.add (local.get $n) (i32.const 0x4000)))
            (if (i32.eqz (local.get $n)) (then (call $with_registers) (return (i32.const 0))))
            (i32.add (local.get $own)
                (call_indirect (type $down) (i32.sub (local.get $n) (i32.const 1)) (i32.const 1))))
        (func (export "test") (param i32) (result i32) (call $down (local.get 0)))"#,
        3,
        0xc006,
    );
    assert!(has(&seen[0], &[0x4001, 0x4002, 0x4003]), "{seen:x?}");
}

/// Nobody has to find a constant, the answer to a comparison, or the function's own part of the stack.
#[test]
fn only_what_can_be_a_reference() {
    let (seen, report) = run_with(
        r#"(func (export "test") (param $n i32) (result i32)
                (local $own i32) (local $is i32) (local $seven i32) (local $sum i32) (local $byte i32)
            (local.set $own (i32.sub (global.get $__stack_pointer) (i32.const 16)))
            (global.set $__stack_pointer (local.get $own))
            (local.set $is (i32.lt_u (local.get $n) (i32.const 9)))
            (local.set $seven (i32.const 7))
            (local.set $byte (i32.load8_u (i32.const 100)))
            (local.set $sum (i32.add (local.get $n) (i32.const 0x100)))
            (call $with_registers)
            (global.set $__stack_pointer (i32.add (local.get $own) (i32.const 16)))
            (i32.add (local.get $sum)
                (i32.add (local.get $byte) (i32.add (local.get $is) (local.get $seven)))))"#,
        5,
        0x105 + 8,
        &[],
    );
    assert!(has(&seen[0], &[0x105]), "{seen:x?}");
    assert_eq!(report.stores, 1);
}

/// A function that has nothing to do with the runtime writes nothing, so its caller writes what it gives to it. One that calls
/// the runtime itself can be another function that does the same.
#[test]
fn functions_of_other_crates() {
    let functions = r#"(func $4core4hold (param $r i32) (result i32) (call $with_registers) (local.get $r))
        (func $6engine4work (param i32) (result i32) (call $4core4hold (i32.add (local.get 0) (i32.const 0x300))))
        (func $4core4same (param $r i32) (result i32)
            (i32.add (call $6engine4work (local.get $r)) (local.get $r)))
        (func (export "test") (param i32) (result i32) (call $4core4same (local.get 0)))"#;
    let (seen, report) = run_with(functions, 0x40, 0x380, &["engine"]);
    assert!(has(&seen[0], &[0x340, 0x40]), "{seen:x?}");
    assert_eq!((report.reaching, report.keeping), (5, 3), "{report:?}");
}

#[test]
fn others_stay_as_they_are() {
    let text = r#"(module (import "host" "with_registers" (func $with_registers))
        (global $__stack_pointer (mut i32) (i32.const 0))
        (func $draws (param i32) (result i32) (i32.mul (local.get 0) (local.get 0)))
        (func $collects (param i32) (result i32) (call $with_registers) (call $draws (local.get 0))))"#;
    let before = wat::parse_str(text).unwrap();
    let (_, report) = convert(&before, "with_registers", &[]).unwrap();
    assert_eq!((report.functions, report.reaching, report.changed, report.stores), (3, 2, 1, 1));
    let error = convert(&before, "another", &[]).unwrap_err().to_string();
    assert!(error.contains("no function that calls the collector"), "{error}");
}
