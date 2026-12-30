//! Functions of SQL.

pub(crate) mod aggregate;
pub(crate) mod date;
pub(crate) mod json;
pub(crate) mod json_functions;
pub(crate) mod json_table;
pub(crate) mod math;
pub(crate) mod printf;
pub(crate) mod scalar;
pub(crate) mod text;
pub(crate) mod unicode;

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::exec::Core;
use crate::value::{Collation, Value};

/// What a function can use besides its arguments.
pub(crate) struct Context<'a> {
    pub core: &'a mut Core,
    pub collation: &'a Collation,
    /// One bit for each argument that is the result of a JSON function.
    pub json: u32,
}

/// Collects values for one group.
pub trait Aggregate: Send {
    /// Takes the arguments for a row.
    fn step(&mut self, args: &[Value]) -> Result<()>;

    /// Takes a row away again. Gives false if this cannot be done.
    fn undo(&mut self, args: &[Value]) -> Result<bool> {
        let _ = args;
        Ok(false)
    }

    /// The result for the rows until now.
    fn value(&self) -> Result<Value>;
}

/// The names of the functions that work on a window only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowFunction {
    RowNumber,
    Rank,
    DenseRank,
    PercentRank,
    CumeDist,
    Ntile,
    Lag,
    Lead,
    FirstValue,
    LastValue,
    NthValue,
}

type Scalar = dyn Fn(&mut Context<'_>, &[Value]) -> Result<Value> + Send + Sync;
type Make = dyn Fn(&Collation) -> Box<dyn Aggregate> + Send + Sync;

#[derive(Clone)]
pub(crate) enum Body {
    Scalar(Arc<Scalar>),
    Aggregate(Arc<Make>),
    Window(WindowFunction),
}

pub(crate) struct Function {
    pub name: String,
    pub least: usize,
    /// None is no limit.
    pub most: Option<usize>,
    /// The same arguments always give the same result.
    pub deterministic: bool,
    /// `LIKE` and `GLOB` of this crate, whose patterns can use an index with this order.
    pub pattern: Option<Collation>,
    /// The result is JSON, so other JSON functions do not put it in quotes.
    pub gives_json: bool,
    pub body: Body,
}

impl std::fmt::Debug for Function {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

impl PartialEq for Function {
    fn eq(&self, other: &Function) -> bool {
        self.name == other.name && std::ptr::eq(self, other)
    }
}

/// All functions and orders of texts that a connection knows.
pub(crate) struct Functions {
    all: HashMap<String, Vec<Arc<Function>>>,
    pub collations: HashMap<String, Collation>,
}

impl Functions {
    pub fn new() -> Functions {
        let mut own = Functions { all: HashMap::new(), collations: HashMap::new() };
        scalar::register(&mut own);
        text::register(&mut own);
        math::register(&mut own);
        date::register(&mut own);
        json_functions::register(&mut own);
        aggregate::register(&mut own);
        crate::fts::register(&mut own);
        for (name, function) in [
            ("row_number", WindowFunction::RowNumber),
            ("rank", WindowFunction::Rank),
            ("dense_rank", WindowFunction::DenseRank),
            ("percent_rank", WindowFunction::PercentRank),
            ("cume_dist", WindowFunction::CumeDist),
            ("ntile", WindowFunction::Ntile),
            ("lag", WindowFunction::Lag),
            ("lead", WindowFunction::Lead),
            ("first_value", WindowFunction::FirstValue),
            ("last_value", WindowFunction::LastValue),
            ("nth_value", WindowFunction::NthValue),
        ] {
            let (least, most) = match function {
                WindowFunction::Ntile | WindowFunction::FirstValue | WindowFunction::LastValue => (1, 1),
                WindowFunction::NthValue => (2, 2),
                WindowFunction::Lag | WindowFunction::Lead => (1, 3),
                _ => (0, 0),
            };
            own.add(Function {
                name: name.to_owned(),
                least,
                most: Some(most),
                deterministic: true,
                pattern: None,
                gives_json: false,
                body: Body::Window(function),
            });
        }
        own
    }

    /// Adds a function. One with the same name and the same counts of arguments goes.
    pub fn add(&mut self, function: Function) {
        let same_name = self.all.entry(function.name.to_ascii_lowercase()).or_default();
        same_name.retain(|f| (f.least, f.most) != (function.least, function.most));
        same_name.push(Arc::new(function));
    }

    pub(crate) fn scalar(
        &mut self,
        name: &str,
        (least, most): (usize, usize),
        body: impl Fn(&mut Context<'_>, &[Value]) -> Result<Value> + Send + Sync + 'static,
    ) {
        self.add(Function {
            name: name.to_owned(),
            least,
            most: Some(most).filter(|m| *m != usize::MAX),
            deterministic: true,
            pattern: match name {
                "like" => Some(Collation::NoCase),
                "glob" => Some(Collation::Binary),
                _ => None,
            },
            gives_json: false,
            body: Body::Scalar(Arc::new(body)),
        });
    }

    /// Says that the patterns of a function are not in the order of any index.
    pub(crate) fn without_index(&mut self, name: &str) {
        self.mark(&[name], |f| f.pattern = None);
    }

    /// Marks functions whose results change without their arguments.
    pub(crate) fn make_volatile(&mut self, names: &[&str]) {
        self.mark(names, |f| f.deterministic = false);
    }

    /// Marks functions whose results are JSON.
    pub(crate) fn make_json(&mut self, names: &[&str]) {
        self.mark(names, |f| f.gives_json = true);
    }

    fn mark(&mut self, names: &[&str], change: impl Fn(&mut Function)) {
        for name in names {
            for function in self.all.get_mut(*name).into_iter().flatten() {
                if let Some(own) = Arc::get_mut(function) {
                    change(own);
                }
            }
        }
    }

    /// Finds a function for a count of arguments. The one that was added last wins.
    pub fn find(&self, name: &str, args: usize) -> Result<&Arc<Function>> {
        let Some(all) = self.all.get(&name.to_ascii_lowercase()) else {
            return Err(Error::sql(format!("no such function: {name}")));
        };
        let fits = |f: &&Arc<Function>| args >= f.least && f.most.is_none_or(|m| args <= m);
        let exact = all.iter().rev().find(|f| f.most == Some(args) && f.least == args);
        exact
            .or_else(|| all.iter().rev().find(fits))
            .ok_or_else(|| Error::sql(format!("wrong number of arguments to function {name}()")))
    }

    pub fn all(&self) -> impl Iterator<Item = &Arc<Function>> {
        self.all.values().flatten()
    }

    /// Finds an order of texts by its name.
    pub fn collation(&self, name: &str) -> Result<Collation> {
        if let Some(own) = self.collations.get(&name.to_ascii_uppercase()) {
            return Ok(own.clone());
        }
        Ok(match name.to_ascii_uppercase().as_str() {
            "BINARY" => Collation::Binary,
            "NOCASE" => Collation::NoCase,
            "RTRIM" => Collation::RTrim,
            _ => return Err(Error::sql(format!("no such collation sequence: {name}"))),
        })
    }
}
