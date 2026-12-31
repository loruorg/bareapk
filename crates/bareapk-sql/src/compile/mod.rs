//! Gives names in statements a meaning and makes plans.

pub(crate) mod access;
mod aggregate;
mod expr;
mod from;
mod function;
mod names;
mod plan;
mod query;
mod terms;
pub(crate) mod write;

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::exec::Core;
use crate::exec::eval::Ex;
use crate::exec::frame::FrameSize;
use crate::exec::plan::{AggregateCall, Query, WindowStep};
use crate::parse::ast::{Cte, Expr, Select, Window};
use crate::value::{Affinity, Collation, Value};

/// An expression and what comparisons need to know about it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Typed {
    pub ex: Ex,
    /// None if the value has no column type.
    pub affinity: Option<Affinity>,
    pub collation: Option<Collation>,
    /// The collation comes from `COLLATE`.
    pub is_explicit: bool,
}

impl Typed {
    pub fn plain(ex: Ex) -> Typed {
        Typed { ex, affinity: None, collation: None, is_explicit: false }
    }

    pub fn constant(value: impl Into<Value>) -> Typed {
        Typed::plain(Ex::Const(value.into()))
    }
}

/// A column that names can mean.
#[derive(Clone, Debug)]
pub(crate) struct SourceColumn {
    pub name: String,
    pub value: Typed,
    pub type_name: Option<String>,
    /// `*` leaves it out.
    pub hidden: bool,
    /// An earlier table has the same column because of `USING`.
    pub joined: bool,
}

/// A table that names can mean.
#[derive(Clone, Debug, Default)]
pub(crate) struct Source {
    pub name: String,
    pub schema: Option<String>,
    pub columns: Vec<SourceColumn>,
    pub rowid: Option<Ex>,
    /// Its columns need the name of the table, as in `new.a`.
    pub is_qualified: bool,
}

/// Whether functions over many rows can be used at a place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Allow {
    #[default]
    Nothing,
    /// In `HAVING`.
    Aggregates,
    /// In the result and in `ORDER BY`.
    Windows,
    /// Inside of such a function.
    Inside,
}

/// The names that one query knows.
#[derive(Default)]
pub(crate) struct Scope {
    pub sources: Vec<Source>,
    /// Names of result columns.
    pub aliases: Vec<(String, Typed)>,
    /// The places of the results that come from `*`.
    pub starred: Vec<usize>,
    pub use_aliases: bool,
    /// The results that have a name, for conditions after `ON`: these come before any result is compiled.
    pub early: Vec<(String, Expr)>,
    /// A condition after `ON` is being compiled.
    pub use_early: bool,
    /// A function of the result depends on the order in which the rows of the tables come.
    pub needs_order: bool,
    pub allow: Allow,
    pub calls: Vec<AggregateCall>,
    pub windows: Vec<WindowStep>,
    /// `WINDOW name AS (...)`
    pub named_windows: Vec<(String, Window)>,
    /// After this scope the search goes on in the first ones up to this number. In a view that is 0.
    pub jump: Option<usize>,
}

/// What a name of a `WITH` clause is.
#[derive(Clone)]
enum CteState {
    /// Read at its use.
    Plain,
    /// Its rows are kept.
    Kept(Arc<Query>, usize),
    /// Its own name in a recursive part: the cache with the row, and the columns.
    Current(usize, Vec<crate::exec::plan::OutColumn>),
    /// Its own name in a part that must not have it.
    Circular,
}

struct CteEntry {
    cte: Arc<Cte>,
    state: CteState,
    /// The scopes that its text sees.
    scopes: usize,
}

/// Slots around a query that is being compiled.
struct Tracker {
    scopes: usize,
    outer: BTreeSet<usize>,
}

/// Tells where a column in the text is found, for `ALTER TABLE ... RENAME COLUMN`.
pub(crate) struct Found {
    pub at: usize,
    pub slot: Option<usize>,
    pub name: String,
}

pub(crate) struct Compiler<'c> {
    pub core: &'c Core,
    pub size: FrameSize,
    pub scopes: Vec<Scope>,
    ctes: Vec<Vec<CteEntry>>,
    trackers: Vec<Tracker>,
    /// The database whose tables names mean first, inside of views and triggers.
    pub home: Option<usize>,
    /// Views around the current text, to find those that use themselves.
    views: Vec<String>,
    /// Caches that must be cleared when a query starts again.
    resets: Vec<usize>,
    /// The table of each range of slots, for messages and renames.
    pub tables: Vec<(Range<usize>, String)>,
    pub found: Option<Vec<Found>>,
    pub in_trigger: bool,
}

impl<'c> Compiler<'c> {
    pub fn new(core: &'c Core) -> Compiler<'c> {
        Compiler {
            core,
            size: FrameSize::default(),
            scopes: Vec::new(),
            ctes: Vec::new(),
            trackers: Vec::new(),
            home: None,
            views: Vec::new(),
            resets: Vec::new(),
            tables: Vec::new(),
            found: None,
            in_trigger: false,
        }
    }

    pub fn slots(&mut self, count: usize) -> Range<usize> {
        let start = self.size.slots;
        self.size.slots += count;
        start..start + count
    }

    pub fn cache(&mut self) -> usize {
        self.size.caches += 1;
        self.size.caches - 1
    }

    fn cursor(&mut self) -> usize {
        // One for the rows and one for an index.
        self.size.cursors += 2;
        self.size.cursors - 2
    }

    fn scope(&mut self) -> Result<&mut Scope> {
        self.scopes.last_mut().ok_or_else(|| Error::new(crate::code::INTERNAL, "no scope"))
    }

    /// Makes the tables of a `WITH` clause known until [`Compiler::pop_with`].
    pub fn push_with(&mut self, with: &[Cte]) {
        let scopes = self.scopes.len();
        let entry = |cte: &Cte| CteEntry { cte: Arc::new(cte.clone()), state: CteState::Plain, scopes };
        self.ctes.push(with.iter().map(entry).collect());
    }

    pub fn pop_with(&mut self) {
        self.ctes.pop();
    }

    /// Compiles a query and notes which slots around it it uses.
    fn tracked<T>(&mut self, inner: impl FnOnce(&mut Self) -> Result<T>) -> Result<(T, Vec<usize>)> {
        self.trackers.push(Tracker { scopes: self.scopes.len(), outer: BTreeSet::new() });
        let result = inner(self);
        let outer = self.trackers.pop().map(|t| t.outer).unwrap_or_default();
        Ok((result?, outer.into_iter().collect()))
    }

    /// Notes that an expression of the scope number `scope` is used here.
    fn note_use(&mut self, scope: usize, ex: &Ex) {
        for tracker in self.trackers.iter_mut().filter(|t| t.scopes > scope) {
            ex.slots(&mut |slot| {
                tracker.outer.insert(slot);
            });
        }
    }

    /// Compiles a query that sees no names around it.
    pub fn closed_query(&mut self, select: &Select) -> Result<Query> {
        self.scopes.push(Scope { jump: Some(0), ..Scope::default() });
        let ctes = std::mem::take(&mut self.ctes);
        let result = self.query(select);
        self.ctes = ctes;
        self.scopes.pop();
        result
    }
}
