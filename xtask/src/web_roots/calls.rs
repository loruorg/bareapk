//! Which functions can lead to a collection.

use wasmparser::{Operator, Parser, Payload};

use super::{Failed, Module};

pub(super) struct Calls {
    /// For each function, if it can lead to a collection.
    functions: Vec<bool>,
    /// For each type, if a call through a table with it can meet such a function.
    types: Vec<bool>,
    lowest: Vec<u32>,
}

impl Calls {
    pub fn find(module: &Module, wasm: &[u8], lowest: &str) -> Result<Calls, Failed> {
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
        Ok(Calls { functions: seen, types, lowest })
    }

    pub fn count(&self) -> usize {
        self.functions.iter().filter(|f| **f).count()
    }

    pub fn reaches(&self, function: u32) -> bool {
        self.functions[function as usize]
    }

    pub fn reaches_through(&self, ty: u32) -> bool {
        self.types[ty as usize]
    }

    pub fn is_lowest(&self, function: u32) -> bool {
        self.lowest.contains(&function)
    }
}
