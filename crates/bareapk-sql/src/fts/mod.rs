//! Full-text search.

use crate::error::{Error, Result};
use crate::exec::Exec;
use crate::parse::ast::CreateVirtual;
use crate::schema::Column;
use crate::value::Value;
use crate::virt::{Each, Offer, VirtualPlan, VirtualTable};

pub(crate) struct Fts;

impl Fts {
    pub fn connect(create: &CreateVirtual) -> Result<Fts> {
        Err(Error::sql(format!("no such module: {}", create.module)))
    }
}

impl VirtualTable for Fts {
    fn columns(&self) -> Vec<Column> {
        Vec::new()
    }

    fn plan(&self, _offers: &[Offer]) -> Option<VirtualPlan> {
        None
    }

    fn scan(&self, _: &mut Exec<'_>, _: usize, _: &VirtualPlan, _: &[Value], _: &mut Each<'_>) -> Result<()> {
        Ok(())
    }
}
