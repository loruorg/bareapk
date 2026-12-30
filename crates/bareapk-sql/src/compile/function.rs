//! Calls of functions.

use super::{Allow, Compiler, Typed};
use crate::error::{Error, Result};
use crate::exec::eval::{CallEx, Case, Ex};
use crate::func::Body;
use crate::parse::ast::Call;
use crate::value::Value;

fn wrong_count(name: &str) -> Error {
    Error::sql(format!("wrong number of arguments to function {name}()"))
}

impl Compiler<'_> {
    pub(super) fn call(&mut self, call: &Call) -> Result<Typed> {
        let name = call.name.as_str();
        let count = if call.star { 0 } else { call.args.len() };
        let own = self.core.functions.find(name, count);
        let is_scalar = own.as_ref().is_ok_and(|f| matches!(f.body, Body::Scalar(_)));
        if !is_scalar && own.is_ok() {
            return self.many_rows_call(call);
        }
        if own.is_err()
            && !matches!(name, "coalesce" | "ifnull" | "iif" | "if" | "likely" | "unlikely" | "likelihood")
        {
            own?;
        }
        if call.over.is_some() {
            return Err(Error::sql(format!("{name}() may not be used as a window function")));
        }
        if call.distinct {
            return Err(Error::sql(format!("DISTINCT is not allowed in {name}()")));
        }
        if call.filter.is_some() {
            return Err(Error::sql(format!("FILTER may not be used with non-aggregate {name}()")));
        }
        if !call.order.is_empty() {
            return Err(Error::sql(format!("ORDER BY may not be used with non-aggregate {name}()")));
        }
        if call.star && name != "count" {
            return Err(wrong_count(name));
        }
        let args = self.exprs(&call.args)?;
        self.scalar_call(name, args)
    }

    /// Whether a value is JSON that a function has made.
    pub(super) fn is_json(&self, ex: &Ex) -> bool {
        if let Ex::Slot(slot) = ex {
            let calls = self.scopes.last().map(|s| &s.calls);
            return calls.is_some_and(|c| c.iter().any(|c| c.slot == *slot && c.function.gives_json));
        }
        ex.is_json()
    }

    pub(super) fn scalar_call(&mut self, name: &str, mut args: Vec<Typed>) -> Result<Typed> {
        match name {
            "coalesce" | "ifnull" => {
                if args.len() < 2 || name == "ifnull" && args.len() != 2 {
                    return Err(wrong_count(name));
                }
                let collation = args.iter().find_map(|a| a.collation.clone());
                let all = args.into_iter().map(|a| a.ex).collect();
                return Ok(Typed { collation, ..Typed::plain(Ex::Coalesce(all)) });
            }
            "iif" | "if" => {
                if args.len() < 2 {
                    return Err(wrong_count(name));
                }
                let otherwise = if args.len() % 2 == 1 { args.pop().map(|t| t.ex) } else { None };
                let mut args = args.into_iter().map(|a| a.ex);
                let mut whens = Vec::new();
                while let (Some(when), Some(then)) = (args.next(), args.next()) {
                    whens.push((when, then));
                }
                return Ok(Typed::plain(Ex::Case(Box::new(Case { operand: None, whens, otherwise }))));
            }
            "likely" | "unlikely" | "likelihood" => {
                let expected = if name == "likelihood" { 2 } else { 1 };
                if args.len() != expected {
                    return Err(wrong_count(name));
                }
                if let Some(chance) = args.get(1)
                    && !matches!(&chance.ex, Ex::Const(Value::Real(r)) if (0.0..=1.0).contains(r))
                {
                    return Err(Error::sql(
                        "second argument to likelihood() must be a constant between 0.0 and 1.0",
                    ));
                }
                return Ok(args.swap_remove(0));
            }
            _ => {}
        }
        let function = self.core.functions.find(name, args.len())?.clone();
        let explicit = args.iter().find(|a| a.is_explicit).and_then(|a| a.collation.clone());
        let collation =
            explicit.or_else(|| args.iter().find_map(|a| a.collation.clone())).unwrap_or_default();
        let json =
            args.iter().take(32).enumerate().fold(0, |m, (i, a)| m | u32::from(self.is_json(&a.ex)) << i);
        let args = args.into_iter().map(|a| a.ex).collect();
        Ok(Typed::plain(Ex::Call(Box::new(CallEx { function, args, collation, json }))))
    }

    fn many_rows_call(&mut self, call: &Call) -> Result<Typed> {
        let allow = self.scopes.last().map_or(Allow::Nothing, |s| s.allow);
        let name = &call.name;
        let is_window =
            self.core.functions.find(name, call.args.len()).is_ok_and(|f| matches!(f.body, Body::Window(_)));
        if call.over.is_some() {
            if allow != Allow::Windows {
                return Err(Error::sql(format!("misuse of window function {name}()")));
            }
            return self.window_call(call);
        }
        if is_window {
            return Err(Error::sql(format!("misuse of window function {name}()")));
        }
        self.aggregate_call(call, allow)
    }
}
