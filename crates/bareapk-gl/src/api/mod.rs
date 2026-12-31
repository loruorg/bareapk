//! All functions of OpenGL ES by their names, for callers that have only addresses and numbers.

mod args;
mod es1;
mod es2;
mod es3;
mod es31;

use std::collections::HashMap;
use std::sync::OnceLock;

pub use args::{Args, Gl, Lent, Memory, Stop};

use crate::context::Context;

/// A function. The result has 64 bits.
type Run = fn(&mut Context, &Args<'_>) -> Gl<u64>;

/// What a caller must know about a function.
pub struct Function {
    pub name: &'static str,
    /// One letter for each argument: `i` 32 bits, `q` 64 bits, `l` as many as an address has, `f` a float, `p` an address.
    pub args: &'static str,
    /// The same for the result, and `v` for none.
    pub result: char,
    pub(crate) run: Run,
}

impl Function {
    /// Calls the function. An error of the program is noted in the context. A bad address is the only other failure.
    pub fn call(&self, context: &mut Context, args: &Args<'_>) -> Result<u64, Stop> {
        match (self.run)(context, args) {
            Ok(v) => Ok(v),
            Err(Stop::Error(error)) => {
                context.note(error);
                context.explain(self.name, error);
                Ok(0)
            }
            Err(fault) => Err(fault),
        }
    }
}

const fn function(name: &'static str, args: &'static str, result: char, run: Run) -> Function {
    Function { name, args, result, run }
}

/// Endings of functions that did the same in extensions before they were a part of the language.
const ENDINGS: [&str; 6] = ["OES", "EXT", "KHR", "ANGLE", "NV", "ANDROID"];

/// Finds a function by its name, also with the ending of an extension.
pub fn find(name: &str) -> Option<&'static Function> {
    static ALL: OnceLock<HashMap<&'static str, &'static Function>> = OnceLock::new();
    let all = ALL.get_or_init(|| functions().map(|f| (f.name, f)).collect());
    if let Some(f) = all.get(name) {
        return Some(f);
    }
    ENDINGS.iter().find_map(|e| all.get(name.strip_suffix(e)?)).copied()
}

/// All functions, each once.
pub fn functions() -> impl Iterator<Item = &'static Function> {
    es2::FUNCTIONS.iter().chain(es3::FUNCTIONS).chain(es31::FUNCTIONS).chain(es1::FUNCTIONS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_there_once() {
        let mut names: Vec<_> = functions().map(|f| f.name).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
        assert!(
            functions().all(|f| f.args.chars().all(|c| "ilqfp".contains(c)) && "vilp".contains(f.result))
        );
        assert!(find("glBindVertexArrayOES").is_some() && find("glDrawArrays").is_some());
        assert!(find("glNothing").is_none());
    }
}
