//! What the optimizer removes, and what it must leave.

use bareapk_vm::compiled::{helper, layout};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, AliasRegionData, Function, InstBuilder, MemFlagsData, Opcode, Signature, Value, types::*,
};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

use crate::translate::region;

fn flags(b: &mut FunctionBuilder, region: u32, is_fixed: bool) -> MemFlagsData {
    let data = AliasRegionData { user_id: region, description: "".into() };
    let r = b.func.dfg.alias_regions.insert(data);
    MemFlagsData::trusted().with_alias_region(Some(r)).with_readonly(is_fixed)
}

/// Makes a function `(env, array: i64, n: i32)` and optimizes it. The result tells how often it has an instruction.
fn optimized(make: impl FnOnce(&mut FunctionBuilder, [Value; 3])) -> impl Fn(Opcode) -> usize {
    let mut signature = Signature::new(CallConv::SystemV);
    signature.params.extend([I64, I64, I32].map(AbiParam::new));
    let mut f = Function::new();
    f.signature = signature;
    let mut context = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut f, &mut context);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let params = [0, 1, 2].map(|i| b.block_params(entry)[i]);
    make(&mut b, params);
    b.seal_all_blocks();
    let isa = crate::compile::isa(crate::compile::Quality::Best).unwrap();
    b.finalize(isa.frontend_config());
    let mut context = cranelift_codegen::Context::for_function(f);
    context.compute_cfg();
    context.compute_domtree();
    super::run(&mut context.func);
    context.compute_cfg();
    context.compute_domtree();
    context.eliminate_unreachable_code(&*isa).unwrap();
    context.verify(&*isa).unwrap();
    let f = context.func;
    move |opcode| {
        let insts = f.layout.blocks().flat_map(|b| f.layout.block_insts(b));
        insts.filter(|i| f.dfg.insts[*i].opcode() == opcode).count()
    }
}

/// `for (i = start; i < limit; i += step) use(array[i])`, with the check that each access has.
fn count_up(start: i64, step: i64, limit_is_length: bool) -> usize {
    let count = optimized(|b, [_, array, n]| {
        let (head, body, access, bad, end) =
            (b.create_block(), b.create_block(), b.create_block(), b.create_block(), b.create_block());
        let i = b.append_block_param(head, I32);
        let first = b.ins().iconst(I32, start);
        b.ins().jump(head, &[first.into()]);
        b.switch_to_block(head);
        let lengths = flags(b, region::LENGTH, true);
        let length = b.ins().load(I32, lengths, array, layout::ARRAY_LENGTH as i32);
        let limit = if limit_is_length { length } else { n };
        let stays = b.ins().icmp(IntCC::SignedLessThan, i, limit);
        b.ins().brif(stays, body, &[], end, &[]);
        b.switch_to_block(body);
        let again = b.ins().load(I32, lengths, array, layout::ARRAY_LENGTH as i32);
        let inside = b.ins().icmp(IntCC::UnsignedLessThan, i, again);
        b.ins().brif(inside, access, &[], bad, &[]);
        b.switch_to_block(access);
        let next = b.ins().iadd_imm_s(i, step);
        b.ins().jump(head, &[next.into()]);
        b.switch_to_block(bad);
        b.ins().return_(&[]);
        b.switch_to_block(end);
        b.ins().return_(&[]);
    });
    count(Opcode::Brif)
}

#[test]
fn checks_go_only_when_the_counter_proves_them() {
    assert_eq!(count_up(0, 1, true), 1, "the head of the loop is the only test");
    assert_eq!(count_up(3, 1, true), 1);
    assert_eq!(count_up(-1, 1, true), 2, "the first index is wrong");
    assert_eq!(count_up(0, 1, false), 2, "nothing is known about the limit");
    assert_eq!(count_up(0, 4, true), 1, "a step after an index of an array does not overflow");
    assert_eq!(count_up(0, 1 << 30, true), 2, "the counter can overflow");
}

/// Three rounds behind each other, below a limit that is `ahead` lower than the length of the array.
fn three_rounds(ahead: i64) -> usize {
    let count = optimized(|b, [_, array, _]| {
        let (head, bad, end) = (b.create_block(), b.create_block(), b.create_block());
        let counter = b.append_block_param(head, I32);
        let lengths = flags(b, region::LENGTH, true);
        let length = b.ins().load(I32, lengths, array, layout::ARRAY_LENGTH as i32);
        let least = i64::from(i32::MIN);
        let fits = b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, length, least + ahead);
        let (lower, least) = (b.ins().iadd_imm_s(length, -ahead), b.ins().iconst(I32, least));
        let limit = b.ins().select(fits, lower, least);
        let zero = b.ins().iconst(I32, 0);
        b.ins().jump(head, &[zero.into()]);
        b.switch_to_block(head);
        let stays = b.ins().icmp(IntCC::SignedLessThan, counter, limit);
        let mut next = b.create_block();
        b.ins().brif(stays, next, &[], end, &[]);
        let mut i = counter;
        for _ in 0..3 {
            b.switch_to_block(next);
            let inside = b.ins().icmp(IntCC::UnsignedLessThan, i, length);
            next = b.create_block();
            b.ins().brif(inside, next, &[], bad, &[]);
            b.switch_to_block(next);
            i = b.ins().iadd_imm_s(i, 1);
            let stays = b.ins().icmp(IntCC::SignedLessThanOrEqual, i, length);
            next = b.create_block();
            b.ins().brif(stays, next, &[], end, &[]);
        }
        b.switch_to_block(next);
        b.ins().jump(head, &[i.into()]);
        b.switch_to_block(bad);
        b.ins().return_(&[]);
        b.switch_to_block(end);
        b.ins().return_(&[]);
    });
    count(Opcode::Brif)
}

#[test]
fn a_lower_limit_is_enough_for_several_rounds() {
    assert_eq!(three_rounds(2), 1, "the head of the loop is the only test");
    assert_eq!(three_rounds(9), 1);
    assert_eq!(three_rounds(1), 2, "the last index can be the length");
}

/// Loads the same field twice with a call in between, whose function has a place in the table of the runtime.
fn loads_around(place: usize) -> usize {
    let count = optimized(|b, [env, object, _]| {
        let field = flags(b, region::FIELD + 12, false);
        let fixed = flags(b, region::FIXED, true);
        let one = b.ins().load(I32, field, object, 12);
        let table = b.ins().load(I64, fixed, env, layout::ENV_HELPERS);
        let function = b.ins().load(I64, fixed, table, place as i32 * 8);
        let mut signature = Signature::new(CallConv::SystemV);
        signature.params.push(AbiParam::new(I64));
        let signature = b.import_signature(signature);
        b.ins().call_indirect(signature, function, &[env]);
        let two = b.ins().load(I32, field, object, 12);
        let sum = b.ins().iadd(one, two);
        b.ins().store(field, sum, object, 12);
        let three = b.ins().load(I32, field, object, 12);
        b.ins().store(field, three, object, 16);
        b.ins().return_(&[]);
    });
    // Without the two that find the function.
    count(Opcode::Load) - 2
}

#[test]
fn only_unknown_code_changes_fields() {
    assert_eq!(loads_around(helper::STOP.number), 1, "a collection changes no field");
    assert_eq!(loads_around(helper::ENTER.number), 2, "another thread had the monitor");
    assert_eq!(loads_around(9999), 2);
}

#[test]
fn a_question_is_not_asked_twice() {
    let count = optimized(|b, [_, object, n]| {
        let (some, one, other, end) = (b.create_block(), b.create_block(), b.create_block(), b.create_block());
        b.ins().brif(object, some, &[], end, &[]);
        b.switch_to_block(some);
        let is_five = b.ins().icmp_imm_s(IntCC::Equal, n, 5);
        b.ins().brif(is_five, one, &[], other, &[]);
        b.switch_to_block(one);
        // Both answers are known here: the object is not null, and 5 is more than 4.
        let more = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, n, 4);
        let next = b.create_block();
        b.ins().brif(object, next, &[], end, &[]);
        b.switch_to_block(next);
        b.ins().brif(more, other, &[], end, &[]);
        b.switch_to_block(other);
        b.ins().jump(end, &[]);
        b.switch_to_block(end);
        b.ins().return_(&[]);
    });
    assert_eq!(count(Opcode::Brif), 2);
}
