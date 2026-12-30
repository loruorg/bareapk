//! Lists as tables, such as `pragma_table_info('t')`.

use super::lists;
use crate::error::Result;
use crate::exec::Exec;
use crate::schema::Column;
use crate::value::Value;
use crate::virt::{Each, Offer, OfferKind, VirtualPlan, VirtualTable};

pub(crate) struct PragmaTable {
    name: String,
    width: usize,
}

impl PragmaTable {
    /// None if there is no such list.
    pub fn new(name: &str) -> Option<PragmaTable> {
        lists::columns(name).map(|c| PragmaTable { name: name.to_owned(), width: c.len() })
    }
}

impl VirtualTable for PragmaTable {
    fn columns(&self) -> Vec<Column> {
        let names = lists::columns(&self.name).unwrap_or_default();
        let hidden = |name| Column { hidden: true, ..Column::plain(name, "HIDDEN") };
        names.iter().map(|n| Column::plain(n, "")).chain([hidden("arg"), hidden("schema")]).collect()
    }

    fn plan(&self, offers: &[Offer]) -> Option<VirtualPlan> {
        let find = |c: usize| offers.iter().position(|o| o.column == Some(c) && o.kind == OfferKind::Equal);
        let (arg, schema) = (find(self.width), find(self.width + 1));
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
        let rows = lists::rows(x.core, schema.as_deref(), &self.name, arg.as_deref())?;
        for (i, mut row) in rows.into_iter().enumerate() {
            row.extend([arg.clone().into(), schema.clone().into()]);
            if !each(x, i as i64 + 1, &mut row)? {
                break;
            }
        }
        Ok(())
    }
}
