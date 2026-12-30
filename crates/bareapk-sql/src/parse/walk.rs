//! Looks at all parts of an expression.

use super::ast::{Expr, OrderTerm};

impl Expr {
    /// Calls `see` with this expression and all in it. Queries inside are not opened.
    pub fn walk(&self, see: &mut dyn FnMut(&Expr)) {
        see(self);
        match self {
            Expr::Literal(_) | Expr::Column { .. } | Expr::Param(_) | Expr::Exists(_) | Expr::Subquery(_) => {
            }
            Expr::Unary(_, a) | Expr::IsNull { expr: a, .. } | Expr::Cast(a, _) | Expr::Collate(a, _) => {
                a.walk(see)
            }
            Expr::InSelect { expr, .. } => expr.walk(see),
            Expr::Binary(_, a, b) => {
                a.walk(see);
                b.walk(see);
            }
            Expr::Between { expr, low, high, .. } => [expr, low, high].iter().for_each(|e| e.walk(see)),
            Expr::InList { expr, list, .. } => {
                expr.walk(see);
                list.iter().for_each(|e| e.walk(see));
            }
            Expr::Case { operand, whens, otherwise } => {
                operand.iter().chain(otherwise).for_each(|e| e.walk(see));
                for (when, then) in whens {
                    when.walk(see);
                    then.walk(see);
                }
            }
            Expr::Call(call) => {
                let order = |terms: &[OrderTerm], see: &mut dyn FnMut(&Expr)| {
                    terms.iter().for_each(|t| t.expr.walk(see))
                };
                call.args.iter().chain(&call.filter).for_each(|e| e.walk(see));
                order(&call.order, see);
                if let Some(over) = &call.over {
                    over.partition.iter().for_each(|e| e.walk(see));
                    order(&over.order, see);
                }
            }
            Expr::Row(all) => all.iter().for_each(|e| e.walk(see)),
            Expr::Raise(_, message) => message.iter().for_each(|e| e.walk(see)),
        }
    }
}
