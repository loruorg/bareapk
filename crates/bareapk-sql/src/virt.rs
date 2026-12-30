//! Tables whose rows come from code: full-text search, JSON and lists of the schema.

use std::sync::Arc;

use crate::error::{Error, OnConflict, Result};
use crate::exec::{Core, Exec};
use crate::parse::ast::CreateVirtual;
use crate::schema::{Column, Table, TableKind};
use crate::value::Value;

/// What a condition says about a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OfferKind {
    Equal,
    /// The value says if the bound itself is in the range.
    Low(bool),
    High(bool),
    /// `MATCH`
    Match,
}

/// A condition that a table can use to find its rows.
#[derive(Clone, Debug)]
pub(crate) struct Offer {
    /// None is the row number.
    pub column: Option<usize>,
    pub kind: OfferKind,
    /// Whether its value is known when the table is read.
    pub is_usable: bool,
}

/// How a table finds its rows.
#[derive(Clone, Debug, Default)]
pub(crate) struct VirtualPlan {
    /// A number that means something only to the table.
    pub number: i32,
    /// The offers whose values the table gets, in this order.
    pub args: Vec<usize>,
    /// The conditions need no check.
    pub is_exact: bool,
    pub cost: f64,
    pub rows: f64,
}

/// Takes a row: its number and its values. Gives false when no more are wanted.
pub(crate) type Each<'e> = dyn FnMut(&mut Exec<'_>, i64, &mut Vec<Value>) -> Result<bool> + 'e;

/// Changes that a table writes to the file at the end of a transaction.
pub(crate) trait Pending: Send + std::any::Any {
    fn write(&mut self, core: &mut Core) -> Result<()>;

    fn any(&mut self) -> &mut dyn std::any::Any;
}

/// A row that `INSERT` or `UPDATE` gives to a table.
pub(crate) struct NewRow {
    /// None if the table chooses it.
    pub rowid: Option<i64>,
    pub values: Vec<Value>,
}

pub(crate) trait VirtualTable: Send + Sync {
    fn columns(&self) -> Vec<Column>;

    /// Chooses a way to the rows. None if a value that the table needs is not known yet.
    fn plan(&self, offers: &[Offer]) -> Option<VirtualPlan>;

    fn scan(
        &self,
        x: &mut Exec<'_>,
        db: usize,
        plan: &VirtualPlan,
        args: &[Value],
        each: &mut Each<'_>,
    ) -> Result<()>;

    /// Makes the tables that hold the content.
    fn create(&self, core: &mut Core, db: usize) -> Result<()> {
        let _ = (core, db);
        Ok(())
    }

    /// The ends of the names of these tables.
    fn shadows(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// Removes the row `old` and adds the row `new`. Gives the number of the new one.
    fn change(
        &self,
        x: &mut Exec<'_>,
        db: usize,
        old: Option<i64>,
        new: Option<NewRow>,
        action: Option<OnConflict>,
    ) -> Result<i64> {
        let _ = (x, db, old, new, action);
        Err(Error::sql("table may not be modified"))
    }
}

/// Makes the module for a `CREATE VIRTUAL TABLE`.
pub(crate) fn connect(core: &Core, create: &CreateVirtual, db: usize) -> Result<Arc<dyn VirtualTable>> {
    match create.module.as_str() {
        "fts1" | "fts2" | "fts3" | "fts4" => {
            Ok(Arc::new(crate::fts::Fts::connect(create)?.with_columns(core, db, create)))
        }
        other => Err(Error::sql(format!("no such module: {other}"))),
    }
}

/// Tables that exist without a `CREATE`.
pub(crate) fn built_in(core: &Core, name: &str) -> Option<Table> {
    let _ = core;
    let name = name.to_ascii_lowercase();
    let module: Arc<dyn VirtualTable> = match name.as_str() {
        "json_each" => Arc::new(crate::func::json_table::JsonTable { is_tree: false }),
        "json_tree" => Arc::new(crate::func::json_table::JsonTable { is_tree: true }),
        other => Arc::new(crate::pragma::table::PragmaTable::new(other.strip_prefix("pragma_")?)?),
    };
    let columns = module.columns();
    Some(Table::new(&name, TableKind::Virtual(module), columns))
}
