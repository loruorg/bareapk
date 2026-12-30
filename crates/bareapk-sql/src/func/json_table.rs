//! `json_each` and `json_tree`.

use super::json::{Json, malformed, path, unescape};
use crate::error::Result;
use crate::exec::Exec;
use crate::schema::Column;
use crate::value::Value;
use crate::virt::{Each, Offer, OfferKind, VirtualPlan, VirtualTable};

pub(crate) struct JsonTable {
    pub is_tree: bool,
}

const JSON: usize = 8;
const ROOT: usize = 9;

struct Walk<'w, 'e> {
    is_tree: bool,
    source: &'w Value,
    root: &'w Value,
    next: i64,
    each: &'w mut Each<'e>,
}

impl VirtualTable for JsonTable {
    fn columns(&self) -> Vec<Column> {
        let names = ["key", "value", "type", "atom", "id", "parent", "fullkey", "path", "json", "root"];
        let column = |(i, name): (usize, &&str)| Column { hidden: i >= JSON, ..Column::plain(name, "") };
        names.iter().enumerate().map(column).collect()
    }

    fn plan(&self, offers: &[Offer]) -> Option<VirtualPlan> {
        let find = |column: usize| {
            offers.iter().position(|o| o.column == Some(column) && o.kind == OfferKind::Equal)
        };
        let (json, root) = (find(JSON), find(ROOT));
        // Without its text the table has no rows, and a text that comes later must be waited for.
        if json.or(root).is_none() {
            return Some(VirtualPlan { rows: 1.0, cost: 1.0, ..VirtualPlan::default() });
        }
        let args: Vec<usize> = json.into_iter().chain(root).collect();
        if args.iter().any(|a| !offers[*a].is_usable) || json.is_none() {
            return None;
        }
        Some(VirtualPlan { number: args.len() as i32, args, is_exact: true, cost: 50.0, rows: 25.0 })
    }

    fn scan(
        &self,
        x: &mut Exec<'_>,
        _db: usize,
        plan: &VirtualPlan,
        args: &[Value],
        each: &mut Each<'_>,
    ) -> Result<()> {
        if plan.number == 0 || args.iter().any(Value::is_null) {
            return Ok(());
        }
        let json = Json::parse(&args[0].to_text().text()).map_err(|_| malformed())?;
        let root_path = args.get(1).map_or("$".to_owned(), |r| r.to_text().text().into_owned());
        let Some(start) = json.get(&path(&root_path)?) else { return Ok(()) };
        let null = Value::Null;
        let root = args.get(1).unwrap_or(&null);
        let mut walk = Walk { is_tree: self.is_tree, source: &args[0], root, next: 0, each };
        if self.is_tree || start.is_simple() {
            // The value itself has the last part of the path as its key.
            let cut = root_path.rfind(['.', '[']).filter(|_| root_path.len() > 1);
            let (parent, key) = match cut {
                Some(i) if root_path[i..].starts_with('[') => (
                    root_path[..i].to_owned(),
                    root_path[i + 1..root_path.len() - 1].parse().map_or(Value::Null, Value::Int),
                ),
                Some(i) => (root_path[..i].to_owned(), root_path[i + 1..].trim_matches('"').into()),
                None => (root_path.clone(), Value::Null),
            };
            walk.one(x, key, start, None, &root_path, &parent)?;
        } else {
            walk.children(x, start, None, &root_path)?;
        }
        Ok(())
    }
}

impl Walk<'_, '_> {
    fn one(
        &mut self,
        x: &mut Exec<'_>,
        key: Value,
        value: &Json,
        parent: Option<i64>,
        full: &str,
        container: &str,
    ) -> Result<bool> {
        let id = self.next;
        self.next += 1;
        let own = value.to_value();
        let mut row = vec![
            key,
            own.clone(),
            value.type_name().into(),
            if value.is_simple() { own } else { Value::Null },
            Value::Int(id),
            parent.filter(|_| self.is_tree).into(),
            full.into(),
            container.into(),
            self.source.clone(),
            self.root.clone(),
        ];
        if !(self.each)(x, id, &mut row)? {
            return Ok(false);
        }
        if self.is_tree && !value.is_simple() {
            return self.children(x, value, Some(id), full);
        }
        // Rows that are not shown still have a number.
        self.next += if self.is_tree { 0 } else { count(value) };
        Ok(true)
    }

    fn children(&mut self, x: &mut Exec<'_>, value: &Json, parent: Option<i64>, full: &str) -> Result<bool> {
        if parent.is_none() && self.next == 0 {
            self.next = 1;
        }
        match value {
            Json::Array(all) => {
                for (i, child) in all.iter().enumerate() {
                    if !self.one(x, Value::Int(i as i64), child, parent, &format!("{full}[{i}]"), full)? {
                        return Ok(false);
                    }
                }
            }
            Json::Object(all) => {
                for (raw, child) in all {
                    // The key has a number of its own.
                    self.next += 1;
                    let key = unescape(raw);
                    let is_plain = key.starts_with(|c: char| c.is_ascii_alphabetic())
                        && key.chars().all(|c| c.is_ascii_alphanumeric());
                    let own = if is_plain { format!("{full}.{key}") } else { format!("{full}.\"{raw}\"") };
                    if !self.one(x, key.into(), child, parent, &own, full)? {
                        return Ok(false);
                    }
                }
            }
            _ => {}
        }
        Ok(true)
    }
}

/// Values inside of a value.
fn count(value: &Json) -> i64 {
    match value {
        Json::Array(all) => all.iter().map(|v| 1 + count(v)).sum(),
        Json::Object(all) => all.iter().map(|(_, v)| 2 + count(v)).sum(),
        _ => 0,
    }
}
