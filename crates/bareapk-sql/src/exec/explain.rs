//! `EXPLAIN QUERY PLAN`

use super::plan::{Body, IndexPath, Input, KeyValue, Level, Path, Query, Select};
use crate::parse::ast::Compound;
use crate::schema::{IndexKey, Origin, Table};
use crate::value::Value;
use crate::write::Action;

struct Lines {
    rows: Vec<Vec<Value>>,
    next: i64,
}

/// The lines for a statement: number, parent, 0 and text.
pub(crate) fn lines(action: &Action) -> Vec<Vec<Value>> {
    let mut out = Lines { rows: Vec::new(), next: 2 };
    match action {
        Action::Query(query) => out.query(query, 0),
        Action::Insert(insert) => insert.source.iter().for_each(|q| out.query(q, 0)),
        Action::Update(update) => out.query(&update.find, 0),
        Action::Delete(delete) => out.query(&delete.find, 0),
    }
    out.rows
}

impl Lines {
    fn add(&mut self, parent: i64, text: String) -> i64 {
        let id = self.next;
        self.next += 1;
        self.rows.push(vec![Value::Int(id), Value::Int(parent), Value::Int(0), text.into()]);
        id
    }

    fn query(&mut self, query: &Query, parent: i64) {
        match &query.body {
            Body::Select(select) => self.select(select, parent),
            Body::Compound(compound) => {
                let id = self.add(parent, "COMPOUND QUERY".to_owned());
                let first = self.add(id, "LEFT-MOST SUBQUERY".to_owned());
                self.query(&compound.first, first);
                for (kind, query) in &compound.rest {
                    let name = match kind {
                        Compound::Union => "UNION USING TEMP B-TREE",
                        Compound::UnionAll => "UNION ALL",
                        Compound::Intersect => "INTERSECT USING TEMP B-TREE",
                        Compound::Except => "EXCEPT USING TEMP B-TREE",
                    };
                    let own = self.add(id, name.to_owned());
                    self.query(query, own);
                }
                if !compound.tail.order.is_empty() {
                    self.add(parent, "USE TEMP B-TREE FOR ORDER BY".to_owned());
                }
            }
            Body::Recursive(recursive) => {
                let setup = self.add(parent, "SETUP".to_owned());
                self.query(&recursive.first, setup);
                let step = self.add(parent, "RECURSIVE STEP".to_owned());
                recursive.steps.iter().for_each(|q| self.query(q, step));
            }
        }
    }

    fn select(&mut self, select: &Select, parent: i64) {
        if select.levels.is_empty() {
            let count = select.values.len();
            let text = if count > 1 {
                format!("SCAN {count} CONSTANT ROWS")
            } else {
                "SCAN CONSTANT ROW".to_owned()
            };
            self.add(parent, text);
        }
        for level in &select.levels {
            self.level(level, parent);
        }
        let needs_sort = [
            (select.group.as_ref().is_some_and(|g| !g.keys.is_empty() && !g.is_sorted), "GROUP BY"),
            (select.distinct.is_some(), "DISTINCT"),
            (!select.tail.order.is_empty(), "ORDER BY"),
        ];
        for (_, name) in needs_sort.iter().filter(|(needs, _)| *needs) {
            self.add(parent, format!("USE TEMP B-TREE FOR {name}"));
        }
    }

    fn level(&mut self, level: &Level, parent: i64) {
        let join = if level.join == crate::parse::ast::Join::Left { " LEFT-JOIN" } else { "" };
        let label = &level.label;
        match &level.input {
            Input::Table { table, path, .. } => {
                if let Path::Any(paths) = path {
                    let id = self.add(parent, "MULTI-INDEX OR".to_owned());
                    for (i, path) in paths.iter().enumerate() {
                        let own = self.add(id, format!("INDEX {}", i + 1));
                        self.add(own, path_text(path, label, table));
                    }
                } else {
                    self.add(parent, path_text(path, label, table) + join);
                }
            }
            Input::Pipe(query) => {
                let id = self.add(parent, format!("CO-ROUTINE {label}"));
                self.query(query, id);
                self.add(parent, format!("SCAN {label}{join}"));
            }
            Input::Rows { query, lookup, .. } => {
                let id = self.add(parent, format!("MATERIALIZE {label}"));
                self.query(query, id);
                let text = match lookup {
                    Some(lookup) => format!(
                        "SEARCH {label} USING AUTOMATIC COVERING INDEX ({} columns)",
                        lookup.keys.len()
                    ),
                    None => format!("SCAN {label}"),
                };
                self.add(parent, text + join);
            }
            Input::Current { .. } => {
                self.add(parent, format!("SCAN {label}"));
            }
            Input::Virtual { plan, .. } => {
                self.add(parent, format!("SCAN {label} VIRTUAL TABLE INDEX {}:{join}", plan.number));
            }
        }
    }
}

fn path_text(path: &Path, label: &str, table: &Table) -> String {
    match path {
        Path::Scan { .. } | Path::Any(_) => format!("SCAN {label}"),
        Path::Rowid(..) => format!("SEARCH {label} USING INTEGER PRIMARY KEY (rowid=?)"),
        Path::RowidRange { low, high, .. } => {
            let range = [low.as_ref().map(|_| "rowid>?"), high.as_ref().map(|_| "rowid<?")];
            let range: Vec<&str> = range.into_iter().flatten().collect();
            format!("SEARCH {label} USING INTEGER PRIMARY KEY ({})", range.join(" AND "))
        }
        Path::Lookup(lookup, _) => {
            let names: Vec<String> =
                lookup.keys.iter().map(|(c, ..)| format!("{}=?", table.columns[*c].name)).collect();
            format!("SEARCH {label} USING AUTOMATIC COVERING INDEX ({})", names.join(" AND "))
        }
        Path::Index(index) => index_text(index, label, table),
    }
}

fn index_text(path: &IndexPath, label: &str, table: &Table) -> String {
    let name = |place: usize| match &path.index.terms[place].key {
        IndexKey::Column(c) => table.columns[*c].name.clone(),
        IndexKey::Expr(_) => "<expr>".to_owned(),
    };
    let mut parts: Vec<String> = path
        .equal
        .iter()
        .enumerate()
        .map(|(i, key)| {
            if matches!(key, KeyValue::Is(_)) {
                format!("{} IS ?", name(i))
            } else {
                format!("{}=?", name(i))
            }
        })
        .collect();
    let next = path.equal.len();
    let real = |b: &Option<super::plan::Bound>| b.as_ref().is_some_and(|b| b.value.is_some());
    let descending = path.order.parts.get(next).is_some_and(|p| p.descending);
    let (low, high) = if descending { (&path.high, &path.low) } else { (&path.low, &path.high) };
    if real(low) {
        parts.push(format!("{}>?", name(next)));
    }
    if real(high) {
        parts.push(format!("{}<?", name(next)));
    }
    let is_primary = table.without_rowid && path.index.origin == Origin::PrimaryKey;
    if is_primary && parts.is_empty() {
        return format!("SCAN {label}");
    }
    let how = if is_primary {
        "PRIMARY KEY".to_owned()
    } else {
        format!("{}INDEX {}", if path.covering { "COVERING " } else { "" }, path.index.name)
    };
    if parts.is_empty() {
        format!("SCAN {label} USING {how}")
    } else {
        format!("SEARCH {label} USING {how} ({})", parts.join(" AND "))
    }
}
