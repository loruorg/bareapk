//! Which functions can lead to a collection.

use wasmparser::{Operator, Parser, Payload};

use super::{Failed, Module};

pub(super) struct Calls {
    /// For each function, if it can lead to a collection.
    functions: Vec<bool>,
    /// For each function, if it can have references that nobody else has. Such a one writes them itself.
    keeps: Vec<bool>,
    /// For each type, if a call through a table with it can meet such a function.
    types: Vec<bool>,
    lowest: Vec<u32>,
}

impl Calls {
    pub fn find(module: &Module, wasm: &[u8], lowest: &str, owners: &[&str]) -> Result<Calls, Failed> {
        let count = module.functions.len();
        // Types that look the same are the same for a call through a table.
        let first = |ty: u32| module.types.iter().position(|t| *t == module.types[ty as usize]).unwrap_or(0);
        let same: Vec<usize> = (0..module.types.len() as u32).map(first).collect();
        // Who calls a function, and who calls through a table with a type. The types come behind the functions.
        let mut callers: Vec<Vec<u32>> = vec![Vec::new(); count + module.types.len()];
        let mut index = module.imported as u32;
        for payload in Parser::new(0).parse_all(wasm) {
            let Payload::CodeSectionEntry(body) = payload? else { continue };
            for op in body.get_operators_reader()? {
                match op? {
                    Operator::Call { function_index: f } | Operator::ReturnCall { function_index: f } => {
                        callers[f as usize].push(index);
                    }
                    Operator::CallIndirect { type_index: t, .. }
                    | Operator::ReturnCallIndirect { type_index: t, .. } => {
                        callers[count + same[t as usize]].push(index);
                    }
                    _ => {}
                }
            }
            index += 1;
        }
        let mut in_table = vec![false; count];
        module.in_tables.iter().for_each(|f| in_table[*f as usize] = true);
        let is_lowest = |name: &String| name == lowest || name.contains(&format!("{}{lowest}", lowest.len()));
        let mut lowest: Vec<u32> =
            module.names.iter().filter(|(_, name)| is_lowest(name)).map(|(f, _)| *f).collect();
        lowest.sort_unstable();
        if lowest.is_empty() {
            return Err("it has no function that calls the collector, or no names".into());
        }
        let mut seen = vec![false; callers.len()];
        let mut work: Vec<usize> = lowest.iter().map(|f| *f as usize).collect();
        while let Some(n) = work.pop() {
            if std::mem::replace(&mut seen[n], true) {
                continue;
            }
            work.extend(callers[n].iter().map(|f| *f as usize));
            if n < count && in_table[n] {
                work.push(count + same[module.functions[n] as usize]);
            }
        }
        let types = same.iter().map(|t| seen[count + t]).collect();
        seen.truncate(count);
        // A type or a closure of these crates is in the name of each function that has to do with it. The compiler can give one
        // function to two that do the same, and then the name can be that of the other. So one that calls a function of these
        // crates counts too.
        let is_own = |f: usize| match module.names.get(&(f as u32)) {
            Some(name) => {
                owners.is_empty() || owners.iter().any(|o| name.contains(&format!("{}{o}", o.len())))
            }
            None => true,
        };
        let mut keeps: Vec<bool> = (0..count).map(is_own).collect();
        for f in (0..count).filter(|f| seen[*f] && keeps[*f]).collect::<Vec<_>>() {
            callers[f].iter().for_each(|caller| keeps[*caller as usize] = true);
        }
        Ok(Calls { functions: seen, keeps, types, lowest })
    }

    pub fn count(&self) -> usize {
        self.functions.iter().filter(|f| **f).count()
    }

    pub fn reaches(&self, function: u32) -> bool {
        self.functions[function as usize]
    }

    pub fn keeps(&self, function: u32) -> bool {
        self.keeps[function as usize]
    }

    pub fn reaches_through(&self, ty: u32) -> bool {
        self.types[ty as usize]
    }

    pub fn is_lowest(&self, function: u32) -> bool {
        self.lowest.contains(&function)
    }
}
