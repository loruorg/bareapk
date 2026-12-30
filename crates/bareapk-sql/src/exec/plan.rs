//! What a compiled query does.

use std::ops::Range;
use std::sync::Arc;

use super::eval::{Ex, In};
use super::frame::FrameSize;
use crate::func::Function;
use crate::key::{Comparison, Parts, SortPart};
use crate::parse::ast::{Compound, Exclude, FrameUnit, Join};
use crate::schema::{Index, Table};
use crate::store::record::KeyOrder;
use crate::value::{Affinity, Collation, Value};
use crate::virt::VirtualPlan;

/// A column of a result.
#[derive(Clone, Debug, Default)]
pub(crate) struct OutColumn {
    pub name: String,
    /// None for an expression.
    pub affinity: Option<Affinity>,
    pub collation: Option<Collation>,
    pub type_name: Option<String>,
    /// Which kinds of values are possible: numbers are 1, texts 2 and bytes 4.
    pub kinds: u8,
}

pub(crate) struct Query {
    pub columns: Vec<OutColumn>,
    pub body: Body,
}

pub(crate) enum Body {
    Select(Box<Select>),
    Compound(Box<CompoundQuery>),
    Recursive(Box<Recursive>),
}

/// What rows are sorted by.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OrderKey {
    /// A column of the result.
    Output(usize),
    Ex(Ex),
}

/// What comes after all rows are there.
#[derive(Default)]
pub(crate) struct Tail {
    pub order: Vec<(OrderKey, SortPart)>,
    pub limit: Option<Ex>,
    pub offset: Option<Ex>,
}

#[derive(Default)]
pub(crate) struct Select {
    /// Conditions that need no table.
    pub before: Vec<Ex>,
    pub levels: Vec<Level>,
    /// `VALUES`
    pub values: Vec<Vec<Ex>>,
    pub group: Option<Group>,
    pub windows: Vec<WindowStep>,
    /// Slots that are used after the windows are computed, and by them.
    pub window_keep: Vec<usize>,
    /// Conditions on groups.
    pub having: Option<Ex>,
    pub outputs: Vec<Ex>,
    pub distinct: Option<Parts>,
    pub tail: Tail,
    /// Caches that depend on what is around the query.
    pub resets: Vec<usize>,
    /// How many rows the planner expects.
    pub estimate: f64,
}

pub(crate) struct CompoundQuery {
    pub first: Query,
    pub rest: Vec<(Compound, Query)>,
    pub collations: Parts,
    pub tail: Tail,
}

/// `WITH RECURSIVE`
pub(crate) struct Recursive {
    pub first: Query,
    pub steps: Vec<Query>,
    /// `UNION` leaves out rows that were there before.
    pub distinct: Option<Parts>,
    /// The cache with the row that the steps see.
    pub row: usize,
    pub tail: Tail,
    pub resets: Vec<usize>,
}

/// A value to take from a record.
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub position: usize,
    pub slot: usize,
    /// Whole numbers in the file are numbers with a fraction in the column.
    pub is_real: bool,
    /// For rows that are older than the column.
    pub default: Value,
}

/// One table of a join.
pub(crate) struct Level {
    /// The name in `EXPLAIN QUERY PLAN`.
    pub label: String,
    pub input: Input,
    pub join: Join,
    /// All slots of the table.
    pub slots: Range<usize>,
    /// The cursor for the rows. The next one is for an index.
    pub cursor: usize,
    /// Loaded first, for `checks`.
    pub first: Vec<Field>,
    /// Whether `first` comes from the index, before the row is looked up.
    pub first_from_index: bool,
    pub checks: Vec<Ex>,
    /// Loaded for rows that passed.
    pub then: Vec<Field>,
    pub late_checks: Vec<Ex>,
    /// Conditions after an outer join.
    pub filter: Vec<Ex>,
    /// Where to note the rows that had a match, for `RIGHT JOIN` and `FULL JOIN`.
    pub matched: Option<usize>,
}

pub(crate) enum Input {
    Table {
        db: usize,
        table: Arc<Table>,
        path: Path,
    },
    /// Rows go on as they come. Only for the first table.
    Pipe(Arc<Query>),
    /// Rows are kept in a cache.
    Rows {
        query: Arc<Query>,
        cache: usize,
        lookup: Option<Lookup>,
    },
    /// The current row of a recursive query.
    Current {
        cache: usize,
        lookup: Option<Lookup>,
    },
    Virtual {
        db: usize,
        table: Arc<Table>,
        plan: VirtualPlan,
        args: Vec<Ex>,
    },
}

/// Finds kept rows by an index that is made at run time.
pub(crate) struct Lookup {
    pub cache: usize,
    /// The columns, and what they must be equal to.
    pub keys: Vec<(usize, Ex, Comparison)>,
    pub parts: Parts,
}

/// One bound of a range.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Bound {
    /// None is the place after all `NULL`, for a range without a low bound.
    pub value: Option<Ex>,
    pub inclusive: bool,
}

/// One value or several for a column of an index.
#[derive(Clone, Debug)]
pub(crate) enum KeyValue {
    One(Ex),
    /// `IS`, where `NULL` is a value as others.
    Is(Ex),
    /// The values of `IN`, and the affinity of the column.
    Many(Arc<In>, Affinity),
}

pub(crate) enum Path {
    /// All rows in the order of their numbers.
    Scan {
        reverse: bool,
    },
    /// The value says if a list is read backward.
    Rowid(KeyValue, bool),
    RowidRange {
        low: Option<Bound>,
        high: Option<Bound>,
        reverse: bool,
    },
    Index(Box<IndexPath>),
    /// Rows that one of several paths finds.
    Any(Vec<Path>),
    /// Rows by an index that is made at run time.
    Lookup(Lookup, usize),
}

pub(crate) struct IndexPath {
    pub index: Arc<Index>,
    pub order: Arc<KeyOrder>,
    /// The index has all columns, so the row is not looked up.
    pub covering: bool,
    pub equal: Vec<KeyValue>,
    /// Bounds in the order of the index, for the term after `equal`.
    pub low: Option<Bound>,
    pub high: Option<Bound>,
    pub reverse: bool,
    /// For a table without row numbers: where the entries have its key, and the index with the rows.
    pub primary: Option<(Vec<usize>, u32, Arc<KeyOrder>)>,
}

pub(crate) struct Group {
    /// No keys are one group, also without rows.
    pub keys: Vec<Ex>,
    pub parts: Parts,
    pub calls: Vec<AggregateCall>,
    /// Slots that are used after the groups are made.
    pub keep: Vec<usize>,
    /// Rows come group by group.
    pub is_sorted: bool,
    /// The first row with a value decides, because rows come in order.
    pub first_only: bool,
    /// `count(*)` of a table without conditions.
    pub count_of: Option<(usize, u32)>,
}

pub(crate) struct AggregateCall {
    pub function: Arc<Function>,
    pub args: Vec<Ex>,
    pub collation: Collation,
    pub distinct: Option<Parts>,
    pub order: Vec<(Ex, SortPart)>,
    pub filter: Option<Ex>,
    pub slot: usize,
    /// `min` and `max` choose the row for columns that are in no group.
    pub chooses_row: bool,
}

impl PartialEq for AggregateCall {
    fn eq(&self, o: &AggregateCall) -> bool {
        self.function == o.function
            && self.args == o.args
            && self.distinct == o.distinct
            && self.order == o.order
            && self.filter == o.filter
    }
}

/// Where a frame of a window starts or ends.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Edge {
    First,
    Before(Ex),
    Current,
    After(Ex),
    Last,
}

/// All functions that have the same window.
pub(crate) struct WindowStep {
    pub partition: Vec<Ex>,
    pub partition_parts: Parts,
    pub order: Vec<Ex>,
    pub order_parts: Parts,
    pub unit: FrameUnit,
    pub start: Edge,
    pub end: Edge,
    pub exclude: Exclude,
    pub calls: Vec<WindowCall>,
}

pub(crate) struct WindowCall {
    pub function: Arc<Function>,
    pub args: Vec<Ex>,
    pub collation: Collation,
    pub filter: Option<Ex>,
    pub slot: usize,
}

/// A program and the memory that it needs.
pub(crate) struct Program<T> {
    pub plan: T,
    pub size: FrameSize,
}
