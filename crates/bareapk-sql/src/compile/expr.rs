//! Gives the names in expressions a place.

use std::sync::Arc;

use super::{Compiler, Typed};
use crate::error::{Error, Result};
use crate::exec::eval::{Between, Case, Compare, Ex, In, Set};
use crate::exec::select::SubPlan;
use crate::key::{Comparison, parts};
use crate::parse::ast::{Binary, Expr, Select, Unary};
use crate::value::{Affinity, Value};

/// How two expressions are compared.
pub(crate) fn comparison(left: &Typed, right: &Typed) -> Comparison {
    let collation = if left.is_explicit || !right.is_explicit && left.collation.is_some() {
        left.collation.clone()
    } else {
        right.collation.clone()
    };
    Comparison {
        affinity: common_affinity(left.affinity, right.affinity),
        collation: collation.unwrap_or_default(),
    }
}

pub(crate) fn common_affinity(left: Option<Affinity>, right: Option<Affinity>) -> Affinity {
    let affinity = match (left, right) {
        (Some(a), Some(b)) if a.is_numeric() || b.is_numeric() => Affinity::Numeric,
        (Some(_), Some(_)) | (None, None) => Affinity::Blob,
        (Some(a), None) | (None, Some(a)) => a,
    };
    if affinity.is_numeric() { Affinity::Numeric } else { affinity }
}

fn both(kind: fn(Box<(Ex, Ex)>) -> Ex, left: Ex, right: Ex) -> Ex {
    kind(Box::new((left, right)))
}

fn misused_row() -> Error {
    Error::sql("row value misused")
}

impl Compiler<'_> {
    pub fn expr(&mut self, expr: &Expr) -> Result<Typed> {
        Ok(match expr {
            Expr::Literal(value) => Typed::constant(value.clone()),
            Expr::Param(number) => Typed::plain(Ex::Param(*number)),
            Expr::Column { schema, table, name, quoted, at } => {
                self.column(schema.as_deref(), table.as_deref(), name, *quoted, *at)?
            }
            Expr::Unary(Unary::Plus, inner) => {
                let inner = self.expr(inner)?;
                // Something that is no column keeps `+x` from the use of an index.
                Typed { ex: Ex::Coalesce(vec![inner.ex]), affinity: None, ..inner }
            }
            Expr::Unary(operator, inner) => {
                let inner = self.expr(inner)?.ex;
                if let (Unary::Minus, Ex::Const(value)) = (operator, &inner) {
                    let negative = match value {
                        Value::Int(i) => i.checked_neg().map_or(Value::Real(-(*i as f64)), Value::Int),
                        Value::Real(r) => Value::Real(-r),
                        _ => return Ok(Typed::plain(Ex::Unary(*operator, Box::new(inner)))),
                    };
                    return Ok(Typed::constant(negative));
                }
                Typed::plain(Ex::Unary(*operator, Box::new(inner)))
            }
            Expr::Binary(operator, left, right) => self.binary(*operator, left, right)?,
            Expr::IsNull { expr, not } => Typed::plain(Ex::IsNull(Box::new(self.expr(expr)?.ex), *not)),
            Expr::Between { expr, low, high, not } => {
                if matches!(**expr, Expr::Row(_)) {
                    let from = self.binary(Binary::Ge, expr, low)?.ex;
                    let to = self.binary(Binary::Le, expr, high)?.ex;
                    let all = both(Ex::And, from, to);
                    return Ok(Typed::plain(if *not { Ex::Unary(Unary::Not, Box::new(all)) } else { all }));
                }
                let (value, low, high) = (self.expr(expr)?, self.expr(low)?, self.expr(high)?);
                let how = (comparison(&value, &low), comparison(&value, &high));
                Typed::plain(Ex::Between(Box::new(Between {
                    value: value.ex,
                    low: low.ex,
                    high: high.ex,
                    how,
                    not: *not,
                })))
            }
            Expr::InList { expr, list, not } => self.in_list(expr, list, *not)?,
            Expr::InSelect { expr, select, not } => self.in_select(expr, select, *not)?,
            Expr::Exists(select) => Typed::plain(Ex::Exists(self.sub_plan(select)?)),
            Expr::Subquery(select) => {
                let plan = self.sub_plan(select)?;
                if plan.query.columns.len() != 1 {
                    return Err(wrong_columns(plan.query.columns.len(), 1));
                }
                let affinity = plan.query.columns[0].affinity;
                Typed { affinity, ..Typed::plain(Ex::Scalar(plan, 0)) }
            }
            Expr::Case { operand, whens, otherwise } => {
                let operand = operand.as_ref().map(|o| self.expr(o)).transpose()?;
                let mut branches = Vec::with_capacity(whens.len());
                let mut how = Vec::with_capacity(whens.len());
                for (when, then) in whens {
                    let when = self.expr(when)?;
                    if let Some(operand) = &operand {
                        how.push(comparison(operand, &when));
                    }
                    branches.push((when.ex, self.expr(then)?.ex));
                }
                let otherwise = otherwise.as_ref().map(|o| self.expr(o)).transpose()?.map(|t| t.ex);
                let operand = operand.map(|o| (o.ex, how));
                Typed::plain(Ex::Case(Box::new(Case { operand, whens: branches, otherwise })))
            }
            Expr::Cast(inner, name) => {
                let affinity = Affinity::of_type(name);
                let inner = self.expr(inner)?;
                Typed { ex: Ex::Cast(Box::new(inner.ex), affinity), affinity: Some(affinity), ..inner }
            }
            Expr::Collate(inner, name) => {
                let collation = Some(self.core.functions.collation(name)?);
                Typed { collation, is_explicit: true, ..self.expr(inner)? }
            }
            Expr::Call(call) => self.call(call)?,
            Expr::Row(_) => return Err(misused_row()),
            Expr::Raise(action, message) => {
                if !self.in_trigger {
                    return Err(Error::sql("RAISE() may only be used within a trigger-program"));
                }
                let message = message.as_ref().map(|m| self.expr(m)).transpose()?;
                Typed::plain(Ex::Raise(*action, message.map(|m| Box::new(m.ex))))
            }
        })
    }

    pub fn exprs(&mut self, all: &[Expr]) -> Result<Vec<Typed>> {
        all.iter().map(|e| self.expr(e)).collect()
    }

    /// The columns of a row value, or the one expression.
    pub fn row(&mut self, expr: &Expr) -> Result<Vec<Typed>> {
        match expr {
            Expr::Row(all) => self.exprs(all),
            Expr::Subquery(select) => {
                let plan = self.sub_plan(select)?;
                let columns = plan.query.columns.iter().enumerate();
                Ok(columns
                    .map(|(i, c)| Typed {
                        ex: Ex::Scalar(plan.clone(), i),
                        affinity: c.affinity,
                        collation: c.collation.clone(),
                        is_explicit: false,
                    })
                    .collect())
            }
            other => Ok(vec![self.expr(other)?]),
        }
    }

    fn binary(&mut self, operator: Binary, left: &Expr, right: &Expr) -> Result<Typed> {
        Ok(Typed::plain(match operator {
            Binary::And => both(Ex::And, self.expr(left)?.ex, self.expr(right)?.ex),
            Binary::Or => both(Ex::Or, self.expr(left)?.ex, self.expr(right)?.ex),
            Binary::Arrow | Binary::LongArrow => {
                let name = if operator == Binary::Arrow { "->" } else { "->>" };
                let args = vec![self.expr(left)?, self.expr(right)?];
                return self.scalar_call(name, args);
            }
            Binary::Is | Binary::IsNot => {
                if let Expr::Column { table: None, name, quoted: false, .. } = right
                    && let Some(want) = ["false", "true"].iter().position(|n| n.eq_ignore_ascii_case(name))
                {
                    let is_constant = matches!(self.expr(right)?.ex, Ex::Const(_));
                    if is_constant {
                        let inner = Box::new(self.expr(left)?.ex);
                        return Ok(Typed::plain(Ex::IsTruth(inner, want == 1, operator == Binary::IsNot)));
                    }
                }
                return self.compare(operator, left, right);
            }
            Binary::Eq | Binary::Ne | Binary::Lt | Binary::Le | Binary::Gt | Binary::Ge => {
                return self.compare(operator, left, right);
            }
            _ => {
                let (left, right) = (self.expr(left)?, self.expr(right)?);
                // Only `COLLATE` reaches through an operator.
                let explicit =
                    [&left, &right].into_iter().find(|t| t.is_explicit).and_then(|t| t.collation.clone());
                let ex = Ex::Math(operator, Box::new((left.ex, right.ex)));
                return Ok(Typed {
                    ex,
                    affinity: None,
                    is_explicit: explicit.is_some(),
                    collation: explicit,
                });
            }
        }))
    }

    fn compare(&mut self, operator: Binary, left: &Expr, right: &Expr) -> Result<Typed> {
        let is_row = |e: &Expr| matches!(e, Expr::Row(_));
        if !is_row(left) && !is_row(right) {
            let (left, right) = (self.expr(left)?, self.expr(right)?);
            return Ok(Typed::plain(one_compare(operator, &left, &right)));
        }
        let (left, right) = (self.row(left)?, self.row(right)?);
        if left.len() != right.len() {
            return Err(misused_row());
        }
        let pairs: Vec<(&Typed, &Typed)> = left.iter().zip(&right).collect();
        let join = |kind: fn(Box<(Ex, Ex)>) -> Ex, all: Vec<Ex>| {
            all.into_iter().reduce(|a, b| both(kind, a, b)).unwrap_or(Ex::Const(Value::Null))
        };
        let each = |operator| pairs.iter().map(|(a, b)| one_compare(operator, a, b)).collect::<Vec<_>>();
        Ok(Typed::plain(match operator {
            Binary::Eq | Binary::Is => join(Ex::And, each(operator)),
            Binary::Ne | Binary::IsNot => join(Ex::Or, each(operator)),
            _ => {
                // (a, b) < (c, d) is a < c OR a = c AND b < d.
                let strict = match operator {
                    Binary::Le => Binary::Lt,
                    Binary::Ge => Binary::Gt,
                    other => other,
                };
                let last = pairs.len() - 1;
                let mut result = one_compare(operator, pairs[last].0, pairs[last].1);
                for (a, b) in pairs[..last].iter().rev() {
                    let equal = both(Ex::And, one_compare(Binary::Eq, a, b), result);
                    result = both(Ex::Or, one_compare(strict, a, b), equal);
                }
                result
            }
        }))
    }

    fn in_list(&mut self, expr: &Expr, list: &[Expr], not: bool) -> Result<Typed> {
        if let Expr::Row(all) = expr {
            // SQLite has rows only on the left of a query.
            if list.iter().any(|e| !matches!(e, Expr::Row(r) if r.len() == all.len())) {
                return Err(misused_row());
            }
            let each = list
                .iter()
                .map(|e| self.compare(Binary::Eq, expr, e).map(|t| t.ex))
                .collect::<Result<Vec<_>>>()?;
            let any = each.into_iter().reduce(|a, b| both(Ex::Or, a, b)).unwrap_or(Ex::Const(Value::Int(0)));
            return Ok(Typed::plain(if not { Ex::Unary(Unary::Not, Box::new(any)) } else { any }));
        }
        let value = self.expr(expr)?;
        let list = self.exprs(list)?;
        if let [one] = &list[..]
            && matches!(one.ex, Ex::Const(_) | Ex::Param(_))
        {
            // A list with one value is an equality, for which there are more ways to an index.
            let one = Typed::plain(one.ex.clone());
            return Ok(Typed::plain(one_compare(if not { Binary::Ne } else { Binary::Eq }, &value, &one)));
        }
        let affinity = common_affinity(value.affinity, None);
        let list: Vec<Ex> = list.into_iter().map(|t| t.ex).collect();
        // A few values are compared one after the other. A set needs more time until it is made.
        let is_stable = list.iter().all(|e| matches!(e, Ex::Const(_) | Ex::Param(_)));
        let cache = if is_stable && list.len() > 1 { Some(self.cache()) } else { None };
        Ok(Typed::plain(Ex::In(Box::new(In {
            values: vec![value.ex],
            affinities: vec![affinity],
            parts: parts([value.collation.unwrap_or_default()]),
            set: Set::List(list),
            cache,
            not,
        }))))
    }

    fn in_select(&mut self, expr: &Expr, select: &Select, not: bool) -> Result<Typed> {
        let values = self.row(expr)?;
        let plan = self.sub_plan(select)?;
        let columns = &plan.query.columns;
        if columns.len() != values.len() {
            return Err(wrong_columns(columns.len(), values.len()));
        }
        let affinities =
            values.iter().zip(columns).map(|(v, c)| common_affinity(v.affinity, c.affinity)).collect();
        let collations = values.iter().map(|v| v.collation.clone().unwrap_or_default());
        let cache = if plan.outer.is_empty() { Some(self.cache()) } else { None };
        Ok(Typed::plain(Ex::In(Box::new(In {
            parts: parts(collations),
            values: values.into_iter().map(|v| v.ex).collect(),
            affinities,
            set: Set::Plan(plan),
            cache,
            not,
        }))))
    }

    fn sub_plan(&mut self, select: &Select) -> Result<Arc<SubPlan>> {
        let (query, outer) = self.tracked(|c| c.query(select))?;
        let cache = if outer.is_empty() { Some(self.cache()) } else { None };
        Ok(Arc::new(SubPlan { query, outer, cache }))
    }
}

pub(super) fn one_compare(operator: Binary, left: &Typed, right: &Typed) -> Ex {
    let how = comparison(left, right);
    Ex::Compare(Box::new(Compare { operator, left: left.ex.clone(), right: right.ex.clone(), how }))
}

fn wrong_columns(found: usize, expected: usize) -> Error {
    let s = if found == 1 { "" } else { "s" };
    Error::sql(format!("sub-select returns {found} column{s} - expected {expected}"))
}
