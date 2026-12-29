//! Questions about the tree of a program that decide how it is compiled.

use super::ast::{Declared, Expr, Stmt, Ty, basic_type};
use super::builtin::is_builtin;
use super::compile::{Compiler, Part, Place, Variable};

/// Loops of the form `for (int i = a; i < b; i += c)` with constants: the name and each value of the counter.
/// The second part tells whether it is an integer.
type Counted = (String, Vec<(f32, bool)>);

pub(super) fn counted(
    c: &Compiler<'_>,
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
) -> Option<Counted> {
    let number = |e: &Expr| -> Option<f32> {
        match e {
            Expr::Int(v) => Some(*v as f32),
            Expr::Float(v) => Some(*v),
            Expr::Var(n) => match c.find(n)? {
                Variable { place: Place::Fixed(p), .. } => match p[..] {
                    [Part::Const(v)] => Some(v),
                    _ => None,
                },
                // A global constant.
                _ => c
                    .module
                    .globals
                    .iter()
                    .find(|g| g.0.name == *n && c.scopes[1..].iter().all(|s| !s.contains_key(n)))
                    .and_then(|g| match g.0.init {
                        Some(Expr::Int(v)) => Some(v as f32),
                        Some(Expr::Float(v)) => Some(v),
                        _ => None,
                    }),
            },
            _ => None,
        }
    };
    let Some(Stmt::Declare(list, _)) = init else { return None };
    let [Declared { ty, name, init: Some(first) }] = &list[..] else { return None };
    if !ty.is_scalar() || assigns(body, name) {
        return None;
    }
    let named = |e: &Expr| matches!(e, Expr::Var(n) if n == name);
    let Expr::Binary(op, a, b) = cond? else { return None };
    let (op, limit) = if named(a) {
        (*op, number(b)?)
    } else if named(b) {
        let op = match *op {
            "<" => ">",
            ">" => "<",
            "<=" => ">=",
            ">=" => "<=",
            o => o,
        };
        (op, number(a)?)
    } else {
        return None;
    };
    let by = match step? {
        Expr::Step { by, target, .. } if named(target) => *by as f32,
        Expr::Assign(Some("+"), t, v) if named(t) => number(v)?,
        Expr::Assign(Some("-"), t, v) if named(t) => -number(v)?,
        Expr::Assign(None, t, v) if named(t) => match &**v {
            Expr::Binary("+", a, b) if named(a) => number(b)?,
            Expr::Binary("-", a, b) if named(a) => -number(b)?,
            _ => return None,
        },
        _ => return None,
    };
    let mut v = number(first)?;
    let mut values = Vec::new();
    let goes = |v: f32| match op {
        "<" => v < limit,
        "<=" => v <= limit,
        ">" => v > limit,
        ">=" => v >= limit,
        "!=" => v != limit,
        _ => false,
    };
    while goes(v) {
        values.push((v, matches!(ty, Ty::Int(_))));
        v += by;
        if values.len() > 4096 {
            return None;
        }
    }
    Some((name.clone(), values))
}

/// Calls `f` with each expression in a statement.
fn walk(s: &Stmt, f: &mut dyn FnMut(&Expr)) {
    match s {
        Stmt::Expr(e, _) => walk_expr(e, f),
        Stmt::Declare(list, _) => list.iter().filter_map(|d| d.init.as_ref()).for_each(|e| walk_expr(e, f)),
        Stmt::If(c, a, b, _) => {
            walk_expr(c, f);
            walk(a, f);
            if let Some(b) = b {
                walk(b, f);
            }
        }
        Stmt::Loop { init, cond, step, body, .. } => {
            if let Some(s) = init {
                walk(s, f);
            }
            cond.iter().chain(step).for_each(|e| walk_expr(e, f));
            walk(body, f);
        }
        Stmt::Return(e, _) => e.iter().for_each(|e| walk_expr(e, f)),
        Stmt::Break | Stmt::Continue => {}
        Stmt::Block(list) => list.iter().for_each(|s| walk(s, f)),
    }
}

fn walk_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match e {
        Expr::Float(_) | Expr::Int(_) | Expr::Bool(_) | Expr::Var(_) => {}
        Expr::Unary(_, a) | Expr::Step { target: a, .. } | Expr::Field(a, _) => walk_expr(a, f),
        Expr::Binary(_, a, b) | Expr::Assign(_, a, b) | Expr::Index(a, b) => {
            walk_expr(a, f);
            walk_expr(b, f);
        }
        Expr::Choose(a, b, c) => [a, b, c].into_iter().for_each(|e| walk_expr(e, f)),
        Expr::Call(_, args) | Expr::ArrayOf(_, args) => args.iter().for_each(|e| walk_expr(e, f)),
        Expr::Method(o, _, args) => {
            walk_expr(o, f);
            args.iter().for_each(|e| walk_expr(e, f));
        }
    }
}

/// The variable at the root of `a.b[c].d`.
fn root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(n) => Some(n),
        Expr::Field(a, _) | Expr::Index(a, _) => root(a),
        _ => None,
    }
}

/// Whether a variable may change. A call may have it as an out argument.
pub(super) fn assigns(s: &Stmt, name: &str) -> bool {
    let mut found = false;
    walk(s, &mut |e| match e {
        Expr::Assign(_, t, _) | Expr::Step { target: t, .. } => found |= root(t) == Some(name),
        Expr::Call(f, args) if basic_type(f).is_none() && !is_builtin(f) => {
            found |= args.iter().any(|a| root(a) == Some(name));
        }
        _ => {}
    });
    found
}

/// Whether an index depends on the variable.
pub(super) fn indexes(s: &Stmt, name: &str) -> bool {
    let mut found = false;
    walk(s, &mut |e| {
        if let Expr::Index(_, i) = e {
            walk_expr(i, &mut |e| found |= matches!(e, Expr::Var(n) if n == name));
        }
    });
    found
}

/// Whether an expression can change a variable.
pub(super) fn changes(e: &Expr) -> bool {
    let mut found = false;
    walk_expr(e, &mut |e| match e {
        Expr::Assign(..) | Expr::Step { .. } => found = true,
        Expr::Call(f, _) => found |= basic_type(f).is_none() && !is_builtin(f),
        _ => {}
    });
    found
}

pub(super) fn contains_return(s: &Stmt) -> bool {
    match s {
        Stmt::Return(..) => true,
        Stmt::If(_, a, b, _) => contains_return(a) || b.as_ref().is_some_and(|b| contains_return(b)),
        Stmt::Loop { body, .. } => contains_return(body),
        Stmt::Block(list) => list.iter().any(contains_return),
        _ => false,
    }
}

/// Whether the body of a loop has a `break` and a `continue` of its own.
pub(super) fn leaves_loop(s: &Stmt) -> (bool, bool) {
    let or = |a: (bool, bool), b: (bool, bool)| (a.0 | b.0, a.1 | b.1);
    match s {
        Stmt::Break => (true, false),
        Stmt::Continue => (false, true),
        Stmt::If(_, a, b, _) => or(leaves_loop(a), b.as_ref().map_or((false, false), |b| leaves_loop(b))),
        Stmt::Block(list) => list.iter().fold((false, false), |a, s| or(a, leaves_loop(s))),
        _ => (false, false),
    }
}

/// Whether some pixels may skip what follows the statement.
pub(super) fn leaves(s: &Stmt) -> bool {
    contains_return(s) || leaves_loop(s) != (false, false)
}
