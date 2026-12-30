//! Foreign keys.

use std::sync::Arc;

use super::row::RowKey;
use super::writer::{Row, Writer};
use super::{delete, update};
use crate::error::{Error, Result, code};
use crate::exec::frame::Frame;
use crate::exec::plan::{Program, Query};
use crate::exec::{Core, Exec};
use crate::parse::ast::{ForeignKey, KeyAction};
use crate::schema::{IndexKey, Table, same};
use crate::value::Value;

/// A foreign key with both of its tables.
pub(crate) struct Link {
    pub key: ForeignKey,
    pub child: Arc<Table>,
    pub child_columns: Vec<usize>,
    pub parent: Arc<Table>,
    /// The number after the last column is the row number.
    pub parent_columns: Vec<usize>,
    /// Finds the parent for the values of a child.
    pub find_parent: Program<Query>,
    /// Finds the keys of the children for the values of a parent.
    pub find_children: Program<Query>,
}

/// The foreign keys that a table has, and those of other tables that point to it.
#[derive(Default)]
pub(crate) struct Links {
    pub up: Vec<Result<Arc<Link>>>,
    pub down: Vec<Result<Arc<Link>>>,
}

fn failed() -> Error {
    Error::new(code::CONSTRAINT_FOREIGNKEY, "FOREIGN KEY constraint failed")
}

impl Core {
    /// The foreign keys around a table.
    pub fn links(&mut self, db: usize, table: &Arc<Table>) -> Arc<Links> {
        let name = (db, crate::schema::lower(&table.name));
        if let Some(known) = self.links.get(&name) {
            return known.clone();
        }
        let schema = self.dbs[db].schema.clone();
        let mut links = Links::default();
        for key in &table.foreign_keys {
            links.up.push(self.link(db, table, key).map(Arc::new));
        }
        let mut children: Vec<&Arc<Table>> = schema.tables.values().collect();
        children.sort_by(|a, b| a.name.cmp(&b.name));
        for child in children {
            for key in child.foreign_keys.iter().filter(|k| same(&k.table, &table.name)) {
                links.down.push(self.link(db, child, key).map(Arc::new));
            }
        }
        let links = Arc::new(links);
        self.links.insert(name, links.clone());
        links
    }

    fn link(&self, db: usize, child: &Arc<Table>, key: &ForeignKey) -> Result<Link> {
        let database = &self.dbs[db];
        let parent = database.schema.table(&key.table).cloned();
        let parent =
            parent.ok_or_else(|| Error::sql(format!("no such table: {}.{}", database.name, key.table)))?;
        let mismatch =
            || Error::sql(format!("foreign key mismatch - \"{}\" referencing \"{}\"", child.name, key.table));
        let child_columns: Vec<usize> = key.columns.iter().filter_map(|c| child.column(c)).collect();
        let parent_columns = if key.parent_columns.is_empty() {
            let mut own: Vec<usize> =
                (0..parent.columns.len()).filter(|i| parent.columns[*i].key > 0).collect();
            own.sort_by_key(|i| parent.columns[*i].key);
            own
        } else {
            let find = |c: &String| parent.column(c).ok_or_else(mismatch);
            key.parent_columns.iter().map(find).collect::<Result<Vec<_>>>()?
        };
        if parent_columns.len() != child_columns.len() {
            return Err(mismatch());
        }
        // The parent columns must be unique, else a child could have several parents.
        let is_rowid =
            parent.rowid_column.is_some() && parent.rowid_column == parent_columns.first().copied();
        let is_unique = parent_columns.len() == 1 && is_rowid
            || parent.indexes.iter().any(|i| {
                i.unique
                    && i.filter.is_none()
                    && i.terms.len() == parent_columns.len()
                    && i.terms.iter().all(|t| match t.key {
                        IndexKey::Column(c) => {
                            parent_columns.contains(&c) && same(&t.collation, &parent.columns[c].collation)
                        }
                        IndexKey::Expr(_) => false,
                    })
            });
        if !is_unique {
            return Err(mismatch());
        }
        let find_parent = crate::compile::write::find_by_columns(self, db, &parent, &parent_columns, None)?;
        let find_children = crate::compile::write::find_by_columns(
            self,
            db,
            child,
            &child_columns,
            Some((&parent, &parent_columns)),
        )?;
        Ok(Link {
            key: key.clone(),
            child: child.clone(),
            child_columns,
            parent,
            parent_columns,
            find_parent,
            find_children,
        })
    }
}

/// Runs a small query with its own memory.
fn run(
    x: &mut Exec<'_>,
    program: &Program<Query>,
    params: &[Value],
    each: &mut dyn FnMut(&mut Vec<Value>) -> bool,
) -> Result<()> {
    let mut inner = Exec::new(x.core, params, Frame::new(program.size));
    inner.depth = x.depth;
    program.plan.run(&mut inner, &mut |_, row| Ok(each(row)))
}

impl Link {
    /// The values that point to a parent, or None if one is `NULL`.
    fn child_values(&self, row: &Row) -> Option<Vec<Value>> {
        let values: Vec<Value> = self.child_columns.iter().map(|c| value(&self.child, row, *c)).collect();
        (!values.iter().any(Value::is_null)).then_some(values)
    }

    fn parent_values(&self, row: &Row) -> Option<Vec<Value>> {
        let values: Vec<Value> = self.parent_columns.iter().map(|c| value(&self.parent, row, *c)).collect();
        (!values.iter().any(Value::is_null)).then_some(values)
    }

    fn has_parent(&self, x: &mut Exec<'_>, values: &[Value]) -> Result<bool> {
        let mut found = false;
        run(x, &self.find_parent, values, &mut |_| {
            found = true;
            false
        })?;
        Ok(found)
    }

    fn children(&self, x: &mut Exec<'_>, values: &[Value]) -> Result<Vec<RowKey>> {
        let mut out = Vec::new();
        let has_rowid = self.child.has_rowid();
        run(x, &self.find_children, values, &mut |row| {
            out.push(if has_rowid {
                RowKey::Rowid(row[0].to_int())
            } else {
                RowKey::Key(std::mem::take(row))
            });
            true
        })?;
        Ok(out)
    }

    fn add(&self, x: &mut Exec<'_>, count: i64) {
        let is_deferred = self.key.deferred || x.core.settings.defer_foreign_keys;
        let violations = &mut x.core.violations;
        let counter = if is_deferred { &mut violations.deferred } else { &mut violations.immediate };
        // Violations from before the check was on are not counted, so there can be fewer than are solved.
        *counter = (*counter + count).max(0);
    }

    fn is_open(&self, x: &Exec<'_>) -> bool {
        x.core.violations.deferred > 0 || x.core.violations.immediate > 0
    }
}

fn value(table: &Table, row: &Row, column: usize) -> Value {
    if table.rowid_column == Some(column) { row[row.len() - 1].clone() } else { row[column].clone() }
}

fn links(x: &mut Exec<'_>, writer: &Writer) -> Option<Arc<Links>> {
    if !x.core.settings.foreign_keys {
        return None;
    }
    let links = x.core.links(writer.db, &writer.table);
    (!links.up.is_empty() || !links.down.is_empty()).then_some(links)
}

/// Whether other rows can depend on the rows of a table.
pub(crate) fn is_used(x: &mut Exec<'_>, writer: &Writer) -> bool {
    links(x, writer).is_some()
}

fn each<'l>(all: &'l [Result<Arc<Link>>]) -> impl Iterator<Item = Result<&'l Arc<Link>>> {
    all.iter().map(|l| l.as_ref().map_err(Clone::clone))
}

/// Before a row goes: `RESTRICT`, and rows without a parent that go also.
pub(crate) fn before_delete(x: &mut Exec<'_>, writer: &Writer, row: &mut Row) -> Result<()> {
    let Some(links) = links(x, writer) else { return Ok(()) };
    for link in each(&links.up).filter_map(Result::ok) {
        if link.is_open(x)
            && let Some(values) = link.child_values(row)
            && !link.has_parent(x, &values)?
        {
            link.add(x, -1);
        }
    }
    for link in each(&links.down) {
        let link = link?;
        if link.key.on_delete == KeyAction::Restrict
            && let Some(values) = link.parent_values(row)
        {
            let own = writer.key_of(row);
            let is_self = same(&link.child.name, &writer.table.name);
            if link.children(x, &values)?.iter().any(|c| !is_self || *c != own) {
                return Err(failed());
            }
        }
    }
    Ok(())
}

/// After a row is gone: what happens to its children.
pub(crate) fn after_delete(x: &mut Exec<'_>, writer: &Writer, row: &Row) -> Result<()> {
    let Some(links) = links(x, writer) else { return Ok(()) };
    for link in each(&links.down) {
        let link = link?;
        let Some(values) = link.parent_values(row) else { continue };
        let children = link.children(x, &values)?;
        if children.is_empty() {
            continue;
        }
        let child = x.core.writer(writer.db, &link.child)?;
        match link.key.on_delete {
            KeyAction::Nothing | KeyAction::Restrict => link.add(x, children.len() as i64),
            KeyAction::Cascade => {
                for key in children {
                    if let Some(old) = child.read(x, &key)? {
                        deeper(x, |x| delete::delete_with_triggers(x, &child, old, false).map(|_| ()))?;
                    }
                }
            }
            action => set_children(x, link, &child, children, action, None)?,
        }
    }
    Ok(())
}

fn deeper(x: &mut Exec<'_>, inner: impl FnOnce(&mut Exec<'_>) -> Result<()>) -> Result<()> {
    if x.depth >= 1000 {
        return Err(Error::sql("too many levels of trigger recursion"));
    }
    x.depth += 1;
    let (changes, rowid) = (x.core.changes, x.core.last_rowid);
    let result = inner(x);
    (x.core.changes, x.core.last_rowid) = (changes, rowid);
    x.depth -= 1;
    result
}

/// Changes the columns of children that point to a parent.
fn set_children(
    x: &mut Exec<'_>,
    link: &Link,
    child: &Arc<Writer>,
    keys: Vec<RowKey>,
    action: KeyAction,
    new: Option<&[Value]>,
) -> Result<()> {
    for key in keys {
        let Some(old) = child.read(x, &key)? else { continue };
        let mut row = old.clone();
        for (i, column) in link.child_columns.iter().enumerate() {
            let value = match (action, new) {
                (KeyAction::Cascade, Some(new)) => new[i].clone(),
                (KeyAction::SetDefault, _) => child
                    .fields
                    .iter()
                    .find(|f| f.slot == *column)
                    .map(|f| f.default.clone())
                    .unwrap_or_default(),
                _ => Value::Null,
            };
            if child.table.rowid_column == Some(*column) {
                let last = row.len() - 1;
                row[last] = value.clone();
            }
            row[*column] = value;
        }
        let columns = link.child_columns.clone();
        deeper(x, |x| update::change_row(x, child, old, row, &columns, None).map(|_| ()))?;
        x.core.total_changes += 1;
    }
    Ok(())
}

/// After a new row is there: does it have its parents, and is it a parent that others wait for.
pub(crate) fn after_insert(x: &mut Exec<'_>, writer: &Writer, row: &Row) -> Result<()> {
    let Some(links) = links(x, writer) else { return Ok(()) };
    for link in each(&links.up) {
        let link = link?;
        if let Some(values) = link.child_values(row)
            && !link.has_parent(x, &values)?
        {
            link.add(x, 1);
        }
    }
    for link in each(&links.down).filter_map(Result::ok) {
        if link.is_open(x)
            && let Some(values) = link.parent_values(row)
        {
            let count = link.children(x, &values)?.len() as i64;
            link.add(x, -count);
        }
    }
    Ok(())
}

/// Before a row changes: `RESTRICT`, and children that had no parent.
pub(crate) fn before_update(x: &mut Exec<'_>, writer: &Writer, old: &Row, new: &Row) -> Result<()> {
    let Some(links) = links(x, writer) else { return Ok(()) };
    for link in each(&links.up).filter_map(Result::ok) {
        if link.is_open(x)
            && link.child_values(old) != link.child_values(new)
            && let Some(values) = link.child_values(old)
            && !link.has_parent(x, &values)?
        {
            link.add(x, -1);
        }
    }
    for link in each(&links.down) {
        let link = link?;
        if link.key.on_update == KeyAction::Restrict
            && link.parent_values(old) != link.parent_values(new)
            && let Some(values) = link.parent_values(old)
            && !link.children(x, &values)?.is_empty()
        {
            return Err(failed());
        }
    }
    Ok(())
}

/// After a row has changed: its new parents, and what happens to its children.
pub(crate) fn after_update(x: &mut Exec<'_>, writer: &Writer, old: &Row, new: &Row) -> Result<()> {
    let Some(links) = links(x, writer) else { return Ok(()) };
    for link in each(&links.up) {
        let link = link?;
        if link.child_values(old) != link.child_values(new)
            && let Some(values) = link.child_values(new)
            && !link.has_parent(x, &values)?
        {
            link.add(x, 1);
        }
    }
    for link in each(&links.down) {
        let link = link?;
        let (before, after) = (link.parent_values(old), link.parent_values(new));
        if before == after {
            continue;
        }
        if link.is_open(x)
            && let Some(values) = &after
        {
            let count = link.children(x, values)?.len() as i64;
            link.add(x, -count);
        }
        let Some(values) = before else { continue };
        let children = link.children(x, &values)?;
        if children.is_empty() {
            continue;
        }
        let child = x.core.writer(writer.db, &link.child)?;
        match link.key.on_update {
            KeyAction::Nothing | KeyAction::Restrict => link.add(x, children.len() as i64),
            action => set_children(x, link, &child, children, action, after.as_deref())?,
        }
    }
    Ok(())
}

/// The error at the end of a statement that leaves children without parents.
pub(crate) fn check_statement(core: &mut Core) -> Result<()> {
    if std::mem::take(&mut core.violations.immediate) > 0 { Err(failed()) } else { Ok(()) }
}

/// The error of a `COMMIT` with such children.
pub(crate) fn check_commit(core: &Core) -> Result<()> {
    if core.violations.deferred > 0 { Err(failed()) } else { Ok(()) }
}

/// Finds the rows of a table whose parents are missing: the number of the row, the parent table and the key.
pub(crate) fn orphans(
    core: &mut Core,
    db: usize,
    table: &Arc<Table>,
    found: &mut dyn FnMut(Value, &str, i64),
) -> Result<()> {
    let links = core.links(db, table);
    let writer = core.writer(db, table)?;
    let mut x = Exec::new(core, &[], Frame::default());
    for (place, link) in links.up.iter().enumerate().rev() {
        let id = (links.up.len() - 1 - place) as i64;
        // Without the parent table each row with a value is wrong.
        let link = match link {
            Ok(link) => Some(link),
            Err(e) if e.message.starts_with("no such table") => None,
            Err(e) => return Err(e.clone()),
        };
        let key = &table.foreign_keys[place];
        let columns: Vec<usize> = key.columns.iter().filter_map(|c| table.column(c)).collect();
        writer.each_row(&mut x, &mut |x, row| {
            let values: Vec<Value> = columns.iter().map(|c| value(table, row, *c)).collect();
            if values.iter().any(Value::is_null) {
                return Ok(true);
            }
            let has_parent = match link {
                Some(link) => link.has_parent(x, &values)?,
                None => false,
            };
            if !has_parent {
                let rowid = if table.has_rowid() { row[row.len() - 1].clone() } else { Value::Null };
                found(rowid, &key.table, id);
            }
            Ok(true)
        })?;
    }
    Ok(())
}
