//! The tables that `JNIEnv *` and `JavaVM *` lead to.

use std::sync::Arc;

use bareapk_os::abi::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_READ, PROT_WRITE};

use super::call::Source;
use super::members::{self, Target};
use super::{Answer, Call, Runtime, data, enter, invocation};
use crate::process::{NativeError, Process};
use crate::user;

pub(super) type Function = Box<dyn Fn(&mut Call<'_>) -> Answer + Send + Sync>;

type Plain = fn(&mut Call<'_>) -> Answer;

/// Entries of `JNINativeInterface`, the first four of which are reserved.
const FUNCTIONS: usize = 233;
const INVOCATIONS: usize = 8;

/// Types in the order that the groups of the table have.
const TYPES: &[u8] = b"LZBCSIJFDV";
const PRIMITIVES: &[u8] = b"ZBCSIJFD";

fn all() -> Vec<(usize, Function)> {
    let mut out: Vec<(usize, Function)> = vec![];
    let plain: &[(usize, Plain)] = &[
        (4, |_| Ok(super::VERSION as u64)),
        (5, members::define_class),
        (6, members::find_class),
        (7, members::from_reflected_method),
        (8, members::from_reflected_field),
        (9, members::to_reflected_method),
        (10, members::superclass),
        (11, members::is_assignable),
        (12, members::to_reflected_field),
        (13, members::throw),
        (14, members::throw_new),
        (15, members::exception_occurred),
        (16, members::exception_describe),
        (17, members::exception_clear),
        (18, members::fatal_error),
        (19, members::push_frame),
        (20, members::pop_frame),
        (21, members::new_global),
        (22, members::delete_global),
        (23, members::delete_local),
        (24, members::is_same),
        (25, members::new_local),
        (26, |_| Ok(0)),
        (27, members::alloc_object),
        (31, members::object_class),
        (32, members::is_instance),
        (33, |c| members::method_id(c, false)),
        (94, |c| members::field_id(c, false)),
        (113, |c| members::method_id(c, true)),
        (144, |c| members::field_id(c, true)),
        (163, data::new_string),
        (164, data::string_length),
        (165, data::string_chars),
        (166, data::release_chars),
        (167, data::new_string_utf),
        (168, data::string_utf_length),
        (169, data::string_utf_chars),
        (170, data::release_chars),
        (171, data::array_length),
        (172, data::new_object_array),
        (173, data::object_element),
        (174, data::set_object_element),
        (215, members::register_natives),
        (216, members::unregister_natives),
        (217, members::monitor_enter),
        (218, members::monitor_exit),
        (219, members::java_vm),
        (220, data::string_region),
        (221, data::string_utf_region),
        (222, data::array_elements),
        (223, |_| Ok(0)),
        (224, data::string_critical),
        (225, data::release_chars),
        (226, members::new_weak),
        (227, members::delete_weak),
        (228, |c| Ok(!c.env.exception().is_null() as u64)),
        (229, data::new_direct_buffer),
        (230, data::direct_buffer_address),
        (231, data::direct_buffer_capacity),
        (232, members::reference_kind),
    ];
    for (i, f) in plain {
        out.push((*i, Box::new(f)));
    }
    let source = |form: usize, at: usize| {
        move |c: &Call<'_>| match form {
            0 => Source::Direct(at),
            1 => Source::List(c.arg(at)),
            _ => Source::Values(c.arg(at)),
        }
    };
    for form in 0..3 {
        let list = source(form, 3);
        out.push((28 + form, Box::new(move |c| members::new_object(c, list(c)))));
        for t in 0..TYPES.len() {
            let list = source(form, 3);
            out.push((34 + 3 * t + form, Box::new(move |c| members::call(c, Target::Virtual, list(c)))));
            out.push((114 + 3 * t + form, Box::new(move |c| members::call(c, Target::Static, list(c)))));
            // The class is one more argument.
            let list = source(form, 4);
            out.push((64 + 3 * t + form, Box::new(move |c| members::call(c, Target::Exact, list(c)))));
        }
    }
    for (i, &letter) in TYPES[..9].iter().enumerate() {
        out.push((95 + i, Box::new(move |c| members::get_field(c, false))));
        out.push((104 + i, Box::new(move |c| members::set_field(c, letter, false))));
        out.push((145 + i, Box::new(move |c| members::get_field(c, true))));
        out.push((154 + i, Box::new(move |c| members::set_field(c, letter, true))));
    }
    for (i, &letter) in PRIMITIVES.iter().enumerate() {
        out.push((175 + i, Box::new(move |c| data::new_array(c, letter))));
        out.push((183 + i, Box::new(data::array_elements)));
        out.push((191 + i, Box::new(|_| Ok(0))));
        out.push((199 + i, Box::new(|c| data::array_region(c, false))));
        out.push((207 + i, Box::new(|c| data::array_region(c, true))));
    }
    out
}

/// Functions that run Java code, or wait for another thread: calls, new objects, the first use of a class, and locks.
pub(super) fn can_wait(index: usize) -> bool {
    matches!(index, 5 | 6 | 14 | 28..=30 | 33..=94 | 113..=144 | 217 | 229)
}

/// Functions that clean up, or look at the exception.
pub(super) fn is_allowed_with_exception(index: usize) -> bool {
    matches!(index, 4 | 15..=20 | 22 | 23 | 166 | 170 | 191..=198 | 218 | 219 | 223 | 225 | 227 | 228)
}

/// Writes the tables into the memory of the guest.
pub(super) fn install(rt: &Arc<Runtime>, process: &Process) -> Result<(), NativeError> {
    let mut functions = [0u64; FUNCTIONS];
    for (i, f) in all() {
        debug_assert_eq!(functions[i], 0, "two functions for entry {i}");
        let rt = rt.clone();
        functions[i] = process.add_function(Box::new(move |t| enter(&rt, t, i, &f)))?;
    }
    let mut invocations = [0u64; INVOCATIONS];
    for (i, f) in invocations.iter_mut().enumerate().skip(3) {
        let rt = rt.clone();
        *f = process.add_function(Box::new(move |t| invocation(&rt, t, i)))?;
    }
    let word = process.abi().word() as usize;
    let size = word * (FUNCTIONS + INVOCATIONS + 4);
    // SAFETY: a new mapping, which lives as long as the session.
    let at = unsafe {
        process.os().mmap(0, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)? as u64
    };
    process.os().memory().set_name(at as usize, size, "[anon:JNI]");
    // Both values are pointers to a structure that begins with the address of its table.
    let word = word as u64;
    let (table, vm_table) = (at + 4 * word, at + (4 + FUNCTIONS as u64) * word);
    let all: Vec<u64> = [table, 0, vm_table, 0].into_iter().chain(functions).chain(invocations).collect();
    let bytes: Vec<u8> = all.iter().flat_map(|a| a.to_le_bytes().into_iter().take(word as usize)).collect();
    user::write_bytes(at, &bytes)?;
    let _ = rt.env.set(at);
    let _ = rt.java_vm.set(at + 2 * word);
    Ok(())
}
