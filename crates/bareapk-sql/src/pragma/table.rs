//! Pragmas as tables, such as `pragma_table_info('t')` and `pragma_user_version`.

use super::{check, lists, values};
use crate::error::Result;
use crate::exec::Exec;
use crate::schema::Column;
use crate::value::Value;
use crate::virt::{Each, Offer, OfferKind, VirtualPlan, VirtualTable};

pub(crate) struct PragmaTable {
    name: String,
    columns: Vec<&'static str>,
    /// Whether the pragma takes a value without changing something, such as the name of a table.
    takes_value: bool,
}

impl PragmaTable {
    /// None if there is no such pragma, or if it only does something.
    pub fn new(name: &str) -> Option<PragmaTable> {
        let takes_value = matches!(
            name,
            "table_info"
                | "table_xinfo"
                | "table_list"
                | "index_list"
                | "index_info"
                | "index_xinfo"
                | "foreign_key_list"
                | "foreign_key_check"
                | "integrity_check"
                | "quick_check"
                | "optimize"
        );
        let is_known = takes_value || lists::columns(name).is_some() || values::is_table(name);
        is_known.then(|| PragmaTable {
            name: name.to_owned(),
            columns: super::columns(name, false),
            takes_value,
        })
    }
}

impl VirtualTable for PragmaTable {
    fn columns(&self) -> Vec<Column> {
        let hidden = |name| Column { hidden: true, ..Column::plain(name, "HIDDEN") };
        let mut columns: Vec<_> = self.columns.iter().map(|n| Column::plain(n, "")).collect();
        columns.extend(self.takes_value.then(|| hidden("arg")));
        columns.push(hidden("schema"));
        columns
    }

    fn plan(&self, offers: &[Offer]) -> Option<VirtualPlan> {
        let find = |c: usize| offers.iter().position(|o| o.column == Some(c) && o.kind == OfferKind::Equal);
        let width = self.columns.len();
        let arg = if self.takes_value { find(width) } else { None };
        let schema = find(width + usize::from(self.takes_value));
        let args: Vec<usize> = arg.into_iter().chain(schema).collect();
        if args.iter().any(|a| !offers[*a].is_usable) {
            return None;
        }
        let number = i32::from(arg.is_some()) + 2 * i32::from(schema.is_some());
        Some(VirtualPlan { number, args, is_exact: true, cost: 20.0, rows: 20.0 })
    }

    fn scan(
        &self,
        x: &mut Exec<'_>,
        _db: usize,
        plan: &VirtualPlan,
        args: &[Value],
        each: &mut Each<'_>,
    ) -> Result<()> {
        let text = |v: &Value| v.to_text().text().into_owned();
        let mut args = args.iter();
        let arg = if plan.number & 1 != 0 { args.next().map(text) } else { None };
        let schema = if plan.number & 2 != 0 { args.next().map(text) } else { None };
        let (place, name) = (schema.as_deref(), self.name.as_str());
        let rows = match name {
            "integrity_check" | "quick_check" => {
                check::integrity(x.core, place, arg.as_deref(), name == "quick_check")?
            }
            "foreign_key_check" => check::foreign_keys(x.core, place, arg.as_deref())?,
            _ if lists::columns(name).is_some() => lists::rows(x.core, place, name, arg.as_deref())?,
            _ => values::read(x.core, place, name)?.map(|value| vec![value]).into_iter().collect(),
        };
        for (i, mut row) in rows.into_iter().enumerate() {
            row.extend(self.takes_value.then(|| arg.clone().into()));
            row.push(schema.clone().into());
            if !each(x, i as i64 + 1, &mut row)? {
                break;
            }
        }
        Ok(())
    }
}
