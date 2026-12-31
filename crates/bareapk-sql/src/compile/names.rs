//! Finds what the name of a column means.

use super::{Allow, Compiler, Found, Source, Typed};
use crate::error::{Error, Result};
use crate::exec::eval::Ex;
use crate::parse::ast::At;
use crate::schema::same;
use crate::value::{Affinity, Value};

fn is_rowid_name(name: &str) -> bool {
    ["rowid", "oid", "_rowid_"].iter().any(|n| same(n, name))
}

impl Source {
    fn fits(&self, schema: Option<&str>, table: Option<&str>) -> bool {
        table.map_or(!self.is_qualified, |t| same(t, &self.name))
            && schema.is_none_or(|s| self.schema.as_ref().is_some_and(|own| same(own, s)))
    }
}

/// A result of a search: nothing, one, or too many.
enum Match {
    Nothing,
    One(Typed),
    Many,
}

fn find(sources: &[Source], schema: Option<&str>, table: Option<&str>, name: &str) -> Match {
    let mut found: Option<Typed> = None;
    for source in sources.iter().filter(|s| s.fits(schema, table)) {
        for column in source.columns.iter().filter(|c| same(&c.name, name)) {
            if column.joined && table.is_none() && found.is_some() {
                continue;
            }
            if found.is_some() {
                return Match::Many;
            }
            found = Some(column.value.clone());
            break;
        }
    }
    if let Some(found) = found {
        return Match::One(found);
    }
    if is_rowid_name(name) {
        let mut all = sources.iter().filter(|s| s.fits(schema, table)).filter_map(|s| s.rowid.as_ref());
        if let Some(rowid) = all.next() {
            if all.next().is_some() {
                return Match::Many;
            }
            let value = Typed { affinity: Some(Affinity::Integer), ..Typed::plain(rowid.clone()) };
            return Match::One(value);
        }
    }
    Match::Nothing
}

impl Compiler<'_> {
    pub(super) fn column(
        &mut self,
        schema: Option<&str>,
        table: Option<&str>,
        name: &str,
        quoted: bool,
        at: At,
    ) -> Result<Typed> {
        let full = [schema, table, Some(name)].into_iter().flatten().collect::<Vec<_>>().join(".");
        let mut next = self.scopes.len();
        while next > 0 {
            let i = next - 1;
            let scope = &self.scopes[i];
            let (jump, use_early) = (scope.jump, scope.use_early);
            let mut found = find(&scope.sources, schema, table, name);
            if let (Match::Nothing, true, None) = (&found, scope.use_aliases, table) {
                let alias = scope.aliases.iter().find(|(alias, _)| same(alias, name));
                if let Some((_, value)) = alias {
                    self.check_alias(i, name, value)?;
                    found = Match::One(value.clone());
                }
            }
            if let (Match::Nothing, true, None) = (&found, use_early, table)
                && let Some(value) = self.early_alias(i, name)?
            {
                found = Match::One(value);
            }
            match found {
                Match::Many => return Err(Error::sql(format!("ambiguous column name: {full}"))),
                Match::One(value) => {
                    self.note_use(i, &value.ex);
                    if let Some(all) = &mut self.found {
                        let slot = if let Ex::Slot(slot) = &value.ex { Some(*slot) } else { None };
                        all.push(Found { at: at.0, slot, name: name.to_owned() });
                    }
                    return Ok(value);
                }
                Match::Nothing => {}
            }
            next = jump.unwrap_or(i);
        }
        if table.is_none() && quoted {
            // SQLite takes a name in double quotes that nobody knows as a text.
            return Ok(Typed::constant(name));
        }
        if table.is_none() && (same(name, "true") || same(name, "false")) {
            return Ok(Typed::constant(Value::Int(same(name, "true").into())));
        }
        Err(Error::sql(format!("no such column: {full}")))
    }

    /// The value of a result column whose name is in a condition after `ON`. It is compiled there once more, because the results
    /// come after the tables.
    fn early_alias(&mut self, scope: usize, name: &str) -> Result<Option<Typed>> {
        let Some(at) = self.scopes[scope].early.iter().position(|(alias, _)| same(alias, name)) else {
            return Ok(None);
        };
        let expr = self.scopes[scope].early[at].1.clone();
        // Results do not know the names of each other, and also not those of a query inside of the condition.
        self.scopes[scope].use_early = false;
        let inner = self.scopes.split_off(scope + 1);
        // The columns inside are found again when the result itself is compiled.
        let all = self.found.take();
        let value = self.allowing(Allow::Nothing, |c| c.expr(&expr));
        self.found = all;
        self.scopes.extend(inner);
        self.scopes[scope].use_early = true;
        value.map(Some)
    }

    /// A name of a result column can stand for a function over many rows only where such a function can be.
    fn check_alias(&self, scope: usize, name: &str, value: &Typed) -> Result<()> {
        let scope = &self.scopes[scope];
        if matches!(scope.allow, Allow::Aggregates | Allow::Windows) {
            return Ok(());
        }
        let slots: Vec<usize> = scope.calls.iter().map(|c| c.slot).collect();
        let windows: Vec<usize> = scope.windows.iter().flat_map(|w| w.calls.iter().map(|c| c.slot)).collect();
        let (mut aggregate, mut window) = (false, false);
        value.ex.slots(&mut |s| {
            aggregate |= slots.contains(&s);
            window |= windows.contains(&s);
        });
        if aggregate {
            return Err(Error::sql(format!("misuse of aliased aggregate {name}")));
        }
        if window {
            return Err(Error::sql(format!("misuse of aliased window function {name}")));
        }
        Ok(())
    }
}
