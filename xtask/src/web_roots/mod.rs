//! Lets the collector see the references of a program for the web.
//!
//! The collector looks for references on the stacks. WebAssembly keeps local variables and operands in places that have no
//! address, so there it would free objects that Rust code still works with. This step puts code into the finished program:
//! before each call that can lead to a collection, a function writes what it needs afterwards to the stack in linear memory.
//!
//! It takes all whole numbers and vectors, not only those of 32 bits, because the compiler keeps two references that lie side by
//! side as one of 64 bits. Functions that cannot lead to a collection stay as they are, such as those that draw or unpack.

mod body;
mod calls;
mod flow;
mod values;

use std::collections::HashMap;

use wasmparser::{
    CustomSectionReader, ElementItems, FuncType, FuncValidatorAllocations, KnownCustom, Name, Operator,
    Parser, Payload, TypeRef, ValType, ValidPayload, Validator, WasmFeatures,
};

use calls::Calls;

/// The function that calls the collector with the place where the stacks begin.
const LOWEST: &str = "with_registers";
const STACK_POINTER: &str = "__stack_pointer";
/// The crates whose code has references to Java objects.
const OWNERS: [&str; 5] =
    ["bareapk_framework", "bareapk_jit", "bareapk_native", "bareapk_vm", "bareapk_wasm"];

pub fn run(arguments: &[String]) -> Result<(), String> {
    let (from, to, lowest) = match arguments {
        [from, to] => (from, to, LOWEST),
        [from, to, lowest] => (from, to, lowest.as_str()),
        _ => return Err("usage: web-roots FROM.wasm TO.wasm [FUNCTION]".into()),
    };
    let before = std::fs::read(from).map_err(|e| format!("cannot read {from}: {e}"))?;
    let (after, report) = convert(&before, lowest, &OWNERS).map_err(|e| format!("{from}: {e}"))?;
    std::fs::write(to, &after).map_err(|e| format!("cannot write {to}: {e}"))?;
    println!(
        "{} of {} functions can lead to a collection, {} of them have references, {} write {} values. {} KB became {} KB",
        report.reaching,
        report.functions,
        report.keeping,
        report.changed,
        report.stores,
        before.len() >> 10,
        after.len() >> 10
    );
    Ok(())
}

#[derive(Default, Debug)]
pub(crate) struct Report {
    pub functions: usize,
    /// How many of them can lead to a collection.
    pub reaching: usize,
    /// How many of those can have references that nobody else has.
    pub keeping: usize,
    pub changed: usize,
    /// Places in the code that write one value.
    pub stores: usize,
}

/// What the parts of this step know about the program.
#[derive(Default)]
struct Module {
    types: Vec<FuncType>,
    /// The type of each function, first of the imported ones.
    functions: Vec<u32>,
    imported: usize,
    names: HashMap<u32, String>,
    /// Functions that a call through a table can meet.
    in_tables: Vec<u32>,
    stack_pointer: Option<u32>,
}

impl Module {
    fn type_of(&self, function: u32) -> &FuncType {
        &self.types[self.functions[function as usize] as usize]
    }
}

type Failed = Box<dyn std::error::Error>;

/// Gives the program with the added code. `lowest` is a part of the name of the function that the collector starts from. Only
/// functions that have to do with the crates `owners` have references. Without any, all can.
pub(crate) fn convert(wasm: &[u8], lowest: &str, owners: &[&str]) -> Result<(Vec<u8>, Report), Failed> {
    let module = read(wasm)?;
    let stack_pointer = module.stack_pointer.ok_or("it has no name for the stack pointer")?;
    let calls = Calls::find(&module, wasm, lowest, owners)?;
    let mut report =
        Report { functions: module.functions.len(), reaching: calls.count(), ..Report::default() };
    let (mut index, mut bodies) = (module.imported as u32, Vec::new());
    let mut validator = Validator::new_with_features(WasmFeatures::all());
    let mut allocations = FuncValidatorAllocations::default();
    for payload in Parser::new(0).parse_all(wasm) {
        let ValidPayload::Func(function, body) = validator.payload(&payload?)? else { continue };
        let raw = body.as_bytes();
        let changes = calls.reaches(index) && calls.keeps(index) && !calls.is_lowest(index);
        report.keeping += usize::from(changes);
        let mut checker = function.into_validator(allocations);
        let new = if changes {
            let flow = flow::read(
                &module,
                &calls,
                &body,
                &mut checker,
                (module.type_of(index).params().len(), stack_pointer),
            )?;
            body::write(raw, &flow, module.type_of(index), &module.types, stack_pointer)?
        } else {
            None
        };
        allocations = checker.into_allocations();
        report.changed += usize::from(new.is_some());
        report.stores += new.as_ref().map_or(0, |n| n.stores);
        bodies.push(new.map_or_else(|| raw.to_vec(), |n| n.code));
        index += 1;
    }
    Ok((put_together(wasm, &bodies)?, report))
}

fn read(wasm: &[u8]) -> Result<Module, Failed> {
    let mut m = Module::default();
    for payload in Parser::new(0).parse_all(wasm) {
        match payload? {
            Payload::TypeSection(types) => {
                m.types = types.into_iter_err_on_gc_types().collect::<Result<_, _>>()?;
            }
            Payload::ImportSection(imports) => {
                for import in imports.into_imports() {
                    if let TypeRef::Func(ty) = import?.ty {
                        m.functions.push(ty);
                    }
                }
                m.imported = m.functions.len();
            }
            Payload::FunctionSection(functions) => {
                m.functions.extend(functions.into_iter().collect::<Result<Vec<u32>, _>>()?);
            }
            Payload::ElementSection(elements) => {
                for element in elements {
                    match element?.items {
                        ElementItems::Functions(all) => {
                            m.in_tables.extend(all.into_iter().collect::<Result<Vec<u32>, _>>()?);
                        }
                        ElementItems::Expressions(_, all) => {
                            for e in all {
                                for op in e?.get_operators_reader() {
                                    if let Operator::RefFunc { function_index } = op? {
                                        m.in_tables.push(function_index);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Payload::CustomSection(custom) => read_names(&mut m, &custom)?,
            _ => {}
        }
    }
    Ok(m)
}

fn read_names(m: &mut Module, custom: &CustomSectionReader<'_>) -> Result<(), Failed> {
    let KnownCustom::Name(names) = custom.as_known() else { return Ok(()) };
    for part in names {
        match part? {
            Name::Function(all) => {
                for n in all {
                    let n = n?;
                    m.names.insert(n.index, n.name.to_owned());
                }
            }
            Name::Global(all) => {
                for n in all {
                    let n = n?;
                    if n.name == STACK_POINTER {
                        m.stack_pointer = Some(n.index);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether a value of this type can have a reference in it.
fn can_refer(ty: ValType) -> bool {
    matches!(ty, ValType::I32 | ValType::I64 | ValType::V128)
}

/// The program with other code. What tells about places in the old code goes.
fn put_together(wasm: &[u8], bodies: &[Vec<u8>]) -> Result<Vec<u8>, Failed> {
    const CODE: u8 = 10;
    let short = || "it ends in the middle of a section";
    let mut out = wasm.get(..8).ok_or_else(short)?.to_vec();
    let mut at = 8;
    while at < wasm.len() {
        let (kind, start) = (wasm[at], at);
        let (size, begin) = number(wasm, at + 1).ok_or_else(short)?;
        at = begin + size;
        let content = wasm.get(begin..at).ok_or_else(short)?;
        if kind == CODE {
            let mut code = Vec::new();
            body::unsigned(&mut code, bodies.len() as u64);
            for body in bodies {
                body::unsigned(&mut code, body.len() as u64);
                code.extend_from_slice(body);
            }
            out.push(CODE);
            body::unsigned(&mut out, code.len() as u64);
            out.append(&mut code);
        } else if kind != 0 || !has_places(content) {
            out.extend_from_slice(&wasm[start..at]);
        }
    }
    Ok(out)
}

/// True for a section with debug data or with hints for single instructions.
fn has_places(custom: &[u8]) -> bool {
    let name = number(custom, 0).and_then(|(len, at)| custom.get(at..at + len)).unwrap_or_default();
    name.starts_with(b".debug_") || name.starts_with(b"metadata.code.")
}

/// A number in the form of WebAssembly, and the place behind it.
fn number(bytes: &[u8], mut at: usize) -> Option<(usize, usize)> {
    let (mut value, mut shift) = (0usize, 0);
    loop {
        let byte = *bytes.get(at)?;
        at += 1;
        value |= usize::from(byte & 127).checked_shl(shift)?;
        shift += 7;
        if byte & 128 == 0 {
            return Some((value, at));
        }
    }
}

#[cfg(test)]
mod tests;
