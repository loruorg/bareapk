//! The memory of a running statement.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::key::{Key, ValueSet};
use crate::store::cursor::Cursor;
use crate::value::Value;

/// The code of the error that stands for `RAISE(IGNORE)`. It never leaves the crate.
pub(crate) const IGNORE_ROW: i32 = -1;

/// Rows that a statement keeps, found by some of their values.
pub(crate) type RowIndex = BTreeMap<Key, Vec<usize>>;

/// Something that is computed once.
#[derive(Clone, Default)]
pub(crate) enum Cache {
    #[default]
    Empty,
    Set(Arc<ValueSet>),
    Rows(Arc<Vec<Vec<Value>>>),
    Index(Arc<RowIndex>),
    /// The first row of a query, if it has one.
    Row(Arc<Option<Vec<Value>>>),
}

impl Cache {
    pub fn as_set(&self) -> Option<Arc<ValueSet>> {
        if let Cache::Set(set) = self { Some(set.clone()) } else { None }
    }

    pub fn as_rows(&self) -> Option<Arc<Vec<Vec<Value>>>> {
        if let Cache::Rows(rows) = self { Some(rows.clone()) } else { None }
    }

    pub fn as_index(&self) -> Option<Arc<RowIndex>> {
        if let Cache::Index(index) = self { Some(index.clone()) } else { None }
    }

    pub fn as_row(&self) -> Option<Arc<Option<Vec<Value>>>> {
        if let Cache::Row(row) = self { Some(row.clone()) } else { None }
    }
}

/// How much memory a program needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FrameSize {
    pub slots: usize,
    pub caches: usize,
    pub cursors: usize,
}

#[derive(Default)]
pub(crate) struct Frame {
    pub slots: Vec<Value>,
    pub caches: Vec<Cache>,
    /// A cursor for each table of the program. It is away while its loop runs.
    pub cursors: Vec<Option<Cursor>>,
}

impl Frame {
    pub fn new(size: FrameSize) -> Frame {
        Frame {
            slots: vec![Value::Null; size.slots],
            caches: vec![Cache::Empty; size.caches],
            cursors: (0..size.cursors).map(|_| None).collect(),
        }
    }
}
