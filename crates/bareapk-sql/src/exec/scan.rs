//! Finds the rows of one table.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

use super::Exec;
use super::frame::{Cache, RowIndex};
use super::plan::{Bound, Field, IndexPath, Input, KeyValue, Level, Lookup, Path, Query};
use crate::error::{Error, Result};
use crate::key::Key;
use crate::schema::Table;
use crate::store::cursor::Cursor;
use crate::store::record::{self, Encoding, Reader};
use crate::value::{Affinity, Value, compare_int_real};

type Next<'n> = dyn FnMut(&mut Exec<'_>, Option<usize>) -> Result<bool> + 'n;

/// Takes values from a record to their slots.
pub(crate) fn load(fields: &[Field], data: &[u8], slots: &mut [Value], encoding: Encoding) -> Result<()> {
    if fields.is_empty() {
        return Ok(());
    }
    let mut reader = Reader::new(data)?;
    let mut at = 0;
    for field in fields {
        while at < field.position {
            reader.skip()?;
            at += 1;
        }
        at += 1;
        let value = match reader.next()? {
            Some(raw) => raw.value(encoding),
            None => field.default.clone(),
        };
        slots[field.slot] = match value {
            Value::Int(i) if field.is_real => Value::Real(i as f64),
            other => other,
        };
    }
    Ok(())
}

fn width(fields: &[Field]) -> usize {
    fields.last().map_or(0, |f| f.position + 1)
}

impl Level {
    /// Calls `next` for each row that passes the checks, with its values in the slots. For kept rows `next` gets also
    /// their number. Gives false if `next` wants no more.
    pub fn scan(&self, x: &mut Exec<'_>, next: &mut Next<'_>) -> Result<bool> {
        match &self.input {
            Input::Table { db, table, path } => {
                let mut scan =
                    Scan { level: self, db: *db, table, root: table.root, encoding: Encoding::Utf8 };
                scan.encoding = x.core.dbs[*db].encoding;
                scan.path(x, path, &mut |_, _| Ok(true), next)
            }
            Input::Pipe(query) => {
                let mut wanted = true;
                query.run(x, &mut |x, row| {
                    for (slot, value) in self.slots.clone().zip(row.iter_mut()) {
                        x.frame.slots[slot] = std::mem::take(value);
                    }
                    wanted = !self.passes(x)? || next(x, None)?;
                    Ok(wanted)
                })?;
                Ok(wanted)
            }
            Input::Rows { query, cache, lookup } => {
                let rows = kept_rows(x, query, *cache)?;
                self.scan_rows(x, &rows, lookup.as_ref(), next)
            }
            Input::Current { cache, lookup } => {
                let rows = x.frame.caches[*cache].as_rows().unwrap_or_default();
                self.scan_rows(x, &rows, lookup.as_ref(), next)
            }
            Input::Virtual { db, table, plan, args } => {
                let crate::schema::TableKind::Virtual(module) = &table.kind else {
                    return Err(Error::corrupt());
                };
                let args = args.iter().map(|a| a.eval(x)).collect::<Result<Vec<_>>>()?;
                let mut wanted = true;
                let rowid = self.slots.end - 1;
                module.scan(x, *db, plan, &args, &mut |x, number, values| {
                    x.tick()?;
                    for (slot, value) in self.slots.clone().zip(values.drain(..)) {
                        x.frame.slots[slot] = value;
                    }
                    x.frame.slots[rowid] = Value::Int(number);
                    wanted = !self.passes(x)? || next(x, None)?;
                    Ok(wanted)
                })?;
                Ok(wanted)
            }
        }
    }

    fn passes(&self, x: &mut Exec<'_>) -> Result<bool> {
        for check in self.checks.iter().chain(&self.late_checks) {
            if check.test(x)? != Some(true) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn scan_rows(
        &self,
        x: &mut Exec<'_>,
        rows: &[Vec<Value>],
        lookup: Option<&Lookup>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        let mut one = |x: &mut Exec<'_>, number: usize| -> Result<bool> {
            x.tick()?;
            for (slot, value) in self.slots.clone().zip(&rows[number]) {
                x.frame.slots[slot] = value.clone();
            }
            Ok(!self.passes(x)? || next(x, Some(number))?)
        };
        let Some(lookup) = lookup else {
            for number in 0..rows.len() {
                if !one(x, number)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        };
        let Some(key) = lookup.key(x)? else { return Ok(true) };
        let index = match x.frame.caches[lookup.cache].as_index() {
            Some(index) => index,
            None => {
                let mut index = RowIndex::new();
                for (number, row) in rows.iter().enumerate() {
                    lookup.add(&mut index, row, number);
                }
                let index = Arc::new(index);
                x.frame.caches[lookup.cache] = Cache::Index(index.clone());
                index
            }
        };
        for number in index.get(&key).into_iter().flatten() {
            if !one(x, *number)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// The rows of a query, which runs only the first time.
fn kept_rows(x: &mut Exec<'_>, query: &Query, cache: usize) -> Result<Arc<Vec<Vec<Value>>>> {
    if let Some(rows) = x.frame.caches[cache].as_rows() {
        return Ok(rows);
    }
    let mut rows = Vec::new();
    query.run(x, &mut |_, row| {
        rows.push(std::mem::take(row));
        Ok(true)
    })?;
    let rows = Arc::new(rows);
    x.frame.caches[cache] = Cache::Rows(rows.clone());
    Ok(rows)
}

impl Lookup {
    fn key(&self, x: &mut Exec<'_>) -> Result<Option<Key>> {
        let mut values = Vec::with_capacity(self.keys.len());
        for (_, ex, how) in &self.keys {
            let value = ex.eval(x)?.apply(how.affinity);
            if value.is_null() {
                return Ok(None);
            }
            values.push(value);
        }
        Ok(Some(Key { values, parts: self.parts.clone() }))
    }

    fn add(&self, index: &mut RowIndex, row: &[Value], number: usize) {
        let values: Vec<Value> =
            self.keys.iter().map(|(c, _, how)| row[*c].clone().apply(how.affinity)).collect();
        if !values.iter().any(Value::is_null) {
            index.entry(Key { values, parts: self.parts.clone() }).or_default().push(number);
        }
    }
}

struct Scan<'l> {
    level: &'l Level,
    db: usize,
    table: &'l Arc<Table>,
    root: u32,
    encoding: Encoding,
}

/// Says if a row number is wanted. With several paths each row counts once.
type Accept<'a> = dyn FnMut(&mut Exec<'_>, i64) -> Result<bool> + 'a;

impl Scan<'_> {
    fn path(
        &self,
        x: &mut Exec<'_>,
        path: &Path,
        accept: &mut Accept<'_>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        match path {
            Path::Index(path) => self.by_index(x, path, accept, next),
            Path::Any(paths) => {
                let mut seen = HashSet::new();
                for path in paths {
                    let mut is_new = |_: &mut Exec<'_>, rowid| Ok(seen.insert(rowid));
                    if !self.path(x, path, &mut is_new, next)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Path::Lookup(lookup, cache) => {
                let Some(key) = lookup.key(x)? else { return Ok(true) };
                let (index, rows) = self.row_index(x, lookup, *cache)?;
                for number in index.get(&key).into_iter().flatten() {
                    x.tick()?;
                    for (slot, value) in self.level.slots.clone().zip(&rows[*number]) {
                        x.frame.slots[slot] = value.clone();
                    }
                    if self.level.passes(x)? && !next(x, None)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => {
                let id = self.level.cursor;
                let mut cursor = x.frame.cursors[id].take().unwrap_or_else(|| Cursor::new(self.root));
                let result = self.by_rowid(x, path, &mut cursor, accept, next);
                x.frame.cursors[id] = Some(cursor);
                result
            }
        }
    }

    /// Reads the whole table and makes an index on some columns.
    #[expect(clippy::type_complexity, reason = "an index and its rows")]
    fn row_index(
        &self,
        x: &mut Exec<'_>,
        lookup: &Lookup,
        cache: usize,
    ) -> Result<(Arc<RowIndex>, Arc<Vec<Vec<Value>>>)> {
        if let (Some(index), Some(rows)) =
            (x.frame.caches[lookup.cache].as_index(), x.frame.caches[cache].as_rows())
        {
            return Ok((index, rows));
        }
        let (mut rows, mut index) = (Vec::new(), RowIndex::new());
        let mut cursor = Cursor::new(self.root);
        let start = self.level.slots.start;
        let mut row = vec![Value::Null; self.level.slots.len()];
        let fields = self.level.first.iter().chain(&self.level.then);
        let mut fields: Vec<Field> = fields.map(|f| Field { slot: f.slot - start, ..f.clone() }).collect();
        fields.sort_by_key(|f| f.position);
        let pager = &mut x.core.dbs[self.db].pager;
        let mut valid = cursor.first(pager)?;
        while valid {
            load(&fields, cursor.payload(pager, width(&fields))?, &mut row, self.encoding)?;
            if self.table.has_rowid() {
                row[self.level.slots.len() - 1] = Value::Int(cursor.rowid());
            }
            lookup.add(&mut index, &row, rows.len());
            rows.push(row.clone());
            valid = cursor.next(pager)?;
        }
        let (index, rows) = (Arc::new(index), Arc::new(rows));
        x.frame.caches[lookup.cache] = Cache::Index(index.clone());
        x.frame.caches[cache] = Cache::Rows(rows.clone());
        Ok((index, rows))
    }

    /// Takes the values of the row at the cursor, and goes on if they pass.
    #[inline]
    fn row(
        &self,
        x: &mut Exec<'_>,
        cursor: &mut Cursor,
        accept: &mut Accept<'_>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        x.tick()?;
        let level = self.level;
        if self.table.has_rowid() {
            let rowid = cursor.rowid();
            x.frame.slots[level.slots.end - 1] = Value::Int(rowid);
            if !accept(x, rowid)? {
                return Ok(true);
            }
        }
        if !level.first_from_index {
            if !level.first.is_empty() {
                let data = cursor.payload(&mut x.core.dbs[self.db].pager, width(&level.first))?;
                load(&level.first, data, &mut x.frame.slots, self.encoding)?;
            }
            for check in &level.checks {
                if check.test(x)? != Some(true) {
                    return Ok(true);
                }
            }
        }
        if !level.then.is_empty() {
            let data = cursor.payload(&mut x.core.dbs[self.db].pager, width(&level.then))?;
            load(&level.then, data, &mut x.frame.slots, self.encoding)?;
        }
        for check in &level.late_checks {
            if check.test(x)? != Some(true) {
                return Ok(true);
            }
        }
        next(x, None)
    }

    fn by_rowid(
        &self,
        x: &mut Exec<'_>,
        path: &Path,
        cursor: &mut Cursor,
        accept: &mut Accept<'_>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        let (mut low, mut high, mut backward) = (i64::MIN, i64::MAX, false);
        match path {
            Path::Rowid(key, reverse) => {
                let mut values = key_values(x, key, Affinity::Integer)?;
                if *reverse {
                    values.reverse();
                }
                for value in values {
                    let Some(rowid) = as_rowid(&value) else { continue };
                    if cursor.seek_row(&mut x.core.dbs[self.db].pager, rowid)?
                        && !self.row(x, cursor, accept, next)?
                    {
                        return Ok(false);
                    }
                }
                return Ok(true);
            }
            Path::RowidRange { low: from, high: to, reverse } => {
                backward = *reverse;
                for (bound, is_low) in [(from, true), (to, false)] {
                    let Some(bound) = bound else { continue };
                    let value = bound.value.as_ref().map_or(Ok(Value::Null), |v| v.eval(x))?;
                    let Some(limit) = rowid_limit(&value, is_low, bound.inclusive) else { return Ok(true) };
                    *(if is_low { &mut low } else { &mut high }) = limit;
                }
            }
            Path::Scan { reverse } => backward = *reverse,
            _ => return Err(Error::corrupt()),
        }
        if low > high {
            return Ok(true);
        }
        // The pages can be other ones since the last run.
        cursor.reset();
        let pager = &mut x.core.dbs[self.db].pager;
        if !self.table.has_rowid() {
            let mut valid = if backward { cursor.last(pager)? } else { cursor.first(pager)? };
            while valid {
                if !self.row(x, cursor, accept, next)? {
                    return Ok(false);
                }
                let pager = &mut x.core.dbs[self.db].pager;
                valid = if backward { cursor.previous(pager)? } else { cursor.next(pager)? };
            }
            return Ok(true);
        }
        let mut valid = if !backward {
            if low == i64::MIN {
                cursor.first(pager)?
            } else {
                cursor.seek_row(pager, low)?;
                cursor.is_valid()
            }
        } else if high == i64::MAX {
            cursor.last(pager)?
        } else {
            cursor.seek_row(pager, high)?;
            if !cursor.is_valid() {
                cursor.last(pager)?
            } else if cursor.rowid() > high {
                cursor.previous(pager)?
            } else {
                true
            }
        };
        while valid {
            let rowid = cursor.rowid();
            if rowid > high || rowid < low {
                break;
            }
            if !self.row(x, cursor, accept, next)? {
                return Ok(false);
            }
            let pager = &mut x.core.dbs[self.db].pager;
            valid = if backward { cursor.previous(pager)? } else { cursor.next(pager)? };
        }
        Ok(true)
    }

    fn by_index(
        &self,
        x: &mut Exec<'_>,
        path: &IndexPath,
        accept: &mut Accept<'_>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        let id = self.level.cursor;
        let mut rows = x.frame.cursors[id].take().unwrap_or_else(|| Cursor::new(self.root));
        let mut entries = x.frame.cursors[id + 1].take().unwrap_or_else(|| Cursor::new(path.index.root));
        entries.root = path.index.root;
        let mut key = Vec::with_capacity(path.equal.len() + 1);
        let result = self.with_key(x, path, &mut key, &mut entries, &mut rows, accept, next);
        x.frame.cursors[id] = Some(rows);
        x.frame.cursors[id + 1] = Some(entries);
        result
    }

    /// Adds the next value of the key, for each value that it can have, and then reads the entries.
    #[expect(clippy::too_many_arguments, reason = "the state of a loop that is a recursion")]
    fn with_key(
        &self,
        x: &mut Exec<'_>,
        path: &IndexPath,
        key: &mut Vec<Value>,
        entries: &mut Cursor,
        rows: &mut Cursor,
        accept: &mut Accept<'_>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        let Some(part) = path.equal.get(key.len()) else {
            return self.entries(x, path, key, entries, rows, accept, next);
        };
        let mut values = key_values(x, part, Affinity::Blob)?;
        let descending = path.order.parts.get(key.len()).is_some_and(|p| p.descending);
        if values.len() > 1 && descending != path.reverse {
            values.reverse();
        }
        for value in values {
            key.push(value);
            let wanted = self.with_key(x, path, key, entries, rows, accept, next)?;
            key.pop();
            if !wanted {
                return Ok(false);
            }
        }
        Ok(true)
    }

    #[expect(clippy::too_many_arguments, reason = "the state of a loop that is a recursion")]
    fn entries(
        &self,
        x: &mut Exec<'_>,
        path: &IndexPath,
        key: &[Value],
        entries: &mut Cursor,
        rows: &mut Cursor,
        accept: &mut Accept<'_>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        let order = &*path.order;
        let mut ends = [(key.to_vec(), true), (key.to_vec(), true)];
        for (bound, end) in [&path.low, &path.high].into_iter().zip(&mut ends) {
            if let Some(Bound { value, inclusive }) = bound {
                end.0.push(match value {
                    None => Value::Null,
                    Some(value) => match value.eval(x)? {
                        Value::Null => return Ok(true),
                        other => other,
                    },
                });
                end.1 = *inclusive;
            }
        }
        let [(low, low_inclusive), (high, high_inclusive)] = ends;
        let pager = &mut x.core.dbs[self.db].pager;
        let mut valid = if path.reverse {
            if high.is_empty() {
                entries.last(pager)?
            } else if entries.seek_key(pager, &high, order, high_inclusive)? {
                entries.previous(pager)?
            } else {
                entries.last(pager)?
            }
        } else if low.is_empty() {
            entries.first(pager)?
        } else {
            entries.seek_key(pager, &low, order, !low_inclusive)?
        };
        let (stop, stop_inclusive, beyond) = if path.reverse {
            (&low, low_inclusive, Ordering::Less)
        } else {
            (&high, high_inclusive, Ordering::Greater)
        };
        let terms = path.index.terms.len();
        while valid {
            let pager = &mut x.core.dbs[self.db].pager;
            if !stop.is_empty() {
                let order = entries.compare(pager, stop, order)?;
                if order == beyond || order == Ordering::Equal && !stop_inclusive {
                    break;
                }
            }
            if !self.entry(x, path, terms, entries, rows, accept, next)? {
                return Ok(false);
            }
            let pager = &mut x.core.dbs[self.db].pager;
            valid = if path.reverse { entries.previous(pager)? } else { entries.next(pager)? };
        }
        Ok(true)
    }

    #[expect(clippy::too_many_arguments, reason = "the state of a loop that is a recursion")]
    #[inline]
    fn entry(
        &self,
        x: &mut Exec<'_>,
        path: &IndexPath,
        terms: usize,
        entries: &mut Cursor,
        rows: &mut Cursor,
        accept: &mut Accept<'_>,
        next: &mut Next<'_>,
    ) -> Result<bool> {
        let level = self.level;
        if path.covering && !self.table.has_rowid() {
            return self.row(x, entries, accept, next);
        }
        if let Some((places, root, order)) = &path.primary {
            if !self.check_entry(x, entries)? {
                return Ok(true);
            }
            let pager = &mut x.core.dbs[self.db].pager;
            let values = record::decode(entries.payload(pager, usize::MAX)?, self.encoding)?;
            let key: Vec<Value> =
                places.iter().map(|p| values.get(*p).cloned().unwrap_or_default()).collect();
            rows.root = *root;
            if !rows.seek_key(pager, &key, order, false)? {
                return Err(Error::corrupt());
            }
            return self.row(x, rows, accept, next);
        }
        let rowid = {
            let pager = &mut x.core.dbs[self.db].pager;
            let mut reader = Reader::new(entries.payload(pager, terms + 1)?)?;
            for _ in 0..terms {
                reader.skip()?;
            }
            match reader.next()?.map(|raw| raw.value(self.encoding)) {
                Some(Value::Int(rowid)) => rowid,
                _ => return Err(Error::corrupt()),
            }
        };
        if path.covering {
            x.tick()?;
            x.frame.slots[level.slots.end - 1] = Value::Int(rowid);
            if !accept(x, rowid)? {
                return Ok(true);
            }
            let data = entries
                .payload(&mut x.core.dbs[self.db].pager, width(&level.first).max(width(&level.then)))?;
            load(&level.first, data, &mut x.frame.slots, self.encoding)?;
            load(&level.then, data, &mut x.frame.slots, self.encoding)?;
            if !level.passes(x)? {
                return Ok(true);
            }
            return next(x, None);
        }
        x.frame.slots[level.slots.end - 1] = Value::Int(rowid);
        if !self.check_entry(x, entries)? {
            return Ok(true);
        }
        if !rows.seek_row(&mut x.core.dbs[self.db].pager, rowid)? {
            return Err(Error::corrupt());
        }
        self.row(x, rows, accept, next)
    }

    /// Checks what the index alone can say, before the row is looked up.
    fn check_entry(&self, x: &mut Exec<'_>, entries: &mut Cursor) -> Result<bool> {
        let level = self.level;
        if !level.first_from_index {
            return Ok(true);
        }
        let data = entries.payload(&mut x.core.dbs[self.db].pager, width(&level.first))?;
        load(&level.first, data, &mut x.frame.slots, self.encoding)?;
        for check in &level.checks {
            if check.test(x)? != Some(true) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// The values that a column can have, sorted and each once.
fn key_values(x: &mut Exec<'_>, key: &KeyValue, affinity: Affinity) -> Result<Vec<Value>> {
    Ok(match key {
        KeyValue::One(ex) => {
            let value = ex.eval(x)?.apply(affinity);
            if value.is_null() { Vec::new() } else { vec![value] }
        }
        KeyValue::Is(ex) => vec![ex.eval(x)?.apply(affinity)],
        KeyValue::Many(set, own) => {
            let set = set.set(x)?;
            let values = set.rows.keys().map(|k| k.values[0].clone()).filter(|v| !v.is_null());
            values.map(|v| v.apply(*own).apply(affinity)).collect()
        }
    })
}

fn as_rowid(value: &Value) -> Option<i64> {
    match value {
        Value::Int(i) => Some(*i),
        Value::Real(r) => crate::number::whole(*r),
        _ => None,
    }
}

/// The last row number that a bound allows, or None if it allows none.
fn rowid_limit(value: &Value, is_low: bool, inclusive: bool) -> Option<i64> {
    let value = value.clone().apply(Affinity::Numeric);
    match value {
        Value::Null => None,
        Value::Int(i) if inclusive => Some(i),
        Value::Int(i) => {
            if is_low {
                i.checked_add(1)
            } else {
                i.checked_sub(1)
            }
        }
        Value::Real(r) => {
            let near = crate::number::real_to_int(if is_low { r.ceil() } else { r.floor() });
            let fits = compare_int_real(near, r);
            let is_inside = if is_low { fits != Ordering::Less } else { fits != Ordering::Greater };
            match (is_inside, fits == Ordering::Equal && !inclusive) {
                (false, _) => None,
                (true, false) => Some(near),
                (true, true) => {
                    if is_low {
                        near.checked_add(1)
                    } else {
                        near.checked_sub(1)
                    }
                }
            }
        }
        // All numbers are less than a text.
        Value::Text(_) | Value::Blob(_) => (!is_low).then_some(i64::MAX),
    }
}
