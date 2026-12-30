//! What the conditions of a query say about each table.

use std::cmp::Ordering;

use super::from::Draft;
use crate::exec::eval::{Between, Compare, Ex, In, Set};
use crate::exec::plan::{Bound, KeyValue};
use crate::func::Body;
use crate::key::{Comparison, parts};
use crate::parse::ast::{Binary, Unary};
use crate::value::{Affinity, Collation, Value};

/// A set of tables, one bit for each.
pub(super) type Mask = u64;

/// A condition that must be true.
pub(super) struct Term {
    pub ex: Ex,
    /// The tables that it needs.
    pub mask: Mask,
    /// The outer join that it belongs to.
    pub join: Option<usize>,
    /// It comes from an inner join, so it counts before a `RIGHT JOIN` after it.
    pub is_on: bool,
}

/// One side of a condition that an index can use.
pub(super) struct Constraint {
    pub term: usize,
    /// What the index must have: a column or an expression.
    pub target: Ex,
    pub kind: ConstraintKind,
    /// The tables that the other side needs.
    pub needs: Mask,
    pub how: Comparison,
    /// The rows of the index are exactly those of the condition, so it needs no check.
    pub is_exact: bool,
}

pub(super) enum ConstraintKind {
    Equal(KeyValue),
    /// How many values a list has.
    Many(KeyValue, f64),
    Low(Bound),
    High(Bound),
    /// `MATCH`, only for virtual tables.
    Match(Ex),
}

/// The tables that an expression needs.
pub(super) fn mask(ex: &Ex, drafts: &[Draft]) -> Mask {
    let mut out = 0;
    ex.slots(&mut |slot| {
        if let Some(i) = drafts.iter().position(|d| d.slots.contains(&slot)) {
            out |= 1 << i;
        }
    });
    out
}

fn flat_or<'e>(ex: &'e Ex, out: &mut Vec<&'e Ex>) {
    if let Ex::Or(sides) = ex {
        flat_or(&sides.0, out);
        flat_or(&sides.1, out);
    } else {
        out.push(ex);
    }
}

/// Makes `a = 1 OR a = 2` a list, for which an index can be used.
pub(super) fn or_to_list(ex: Ex, caches: &mut impl FnMut() -> usize) -> Ex {
    let mut all = Vec::new();
    flat_or(&ex, &mut all);
    if all.len() < 2 {
        return ex;
    }
    let mut found: Option<(&Ex, &Comparison)> = None;
    let mut values = Vec::with_capacity(all.len());
    for one in all {
        let Ex::Compare(compare) = one else { return ex };
        let Compare { operator: Binary::Eq, left, right, how } = &**compare else { return ex };
        let (slot, value) = match (left, right) {
            (Ex::Slot(_), Ex::Const(_) | Ex::Param(_)) => (left, right),
            (Ex::Const(_) | Ex::Param(_), Ex::Slot(_)) => (right, left),
            _ => return ex,
        };
        if found.is_some_and(|(s, h)| s != slot || h != how) {
            return ex;
        }
        found = Some((slot, how));
        values.push(value.clone());
    }
    let Some((slot, how)) = found else { return ex };
    let list = In {
        values: vec![slot.clone()],
        affinities: vec![how.affinity],
        parts: parts([how.collation.clone()]),
        set: Set::List(values),
        cache: Some(caches()),
        not: false,
    };
    Ex::In(Box::new(list))
}

/// Whether a condition cannot be true if all slots of a table are `NULL`.
pub(super) fn rejects_null(ex: &Ex, draft: &Draft) -> bool {
    let strict = |e: &Ex| is_null_with(e, draft);
    match ex {
        Ex::Compare(c) => {
            !matches!(c.operator, Binary::Is | Binary::IsNot) && (strict(&c.left) || strict(&c.right))
        }
        Ex::Between(b) => strict(&b.value) || !b.not && (strict(&b.low) || strict(&b.high)),
        Ex::In(i) => i.values.iter().any(strict) && !i.not,
        Ex::IsNull(inner, true) => strict(inner),
        Ex::And(sides) => rejects_null(&sides.0, draft) || rejects_null(&sides.1, draft),
        Ex::Or(sides) => rejects_null(&sides.0, draft) && rejects_null(&sides.1, draft),
        Ex::IsTruth(inner, true, false) => rejects_null(inner, draft),
        Ex::Call(call) if matches!(call.function.name.as_str(), "like" | "glob" | "match") => {
            call.args.iter().any(strict)
        }
        other => strict(other),
    }
}

fn is_null_with(ex: &Ex, draft: &Draft) -> bool {
    match ex {
        Ex::Slot(slot) => draft.slots.contains(slot),
        Ex::Unary(_, inner) | Ex::Cast(inner, _) | Ex::Apply(inner, _) => is_null_with(inner, draft),
        Ex::Math(_, sides) => is_null_with(&sides.0, draft) || is_null_with(&sides.1, draft),
        Ex::Coalesce(all) => all.iter().all(|e| is_null_with(e, draft)),
        _ => false,
    }
}

fn applied(value: &Ex, affinity: Affinity) -> Ex {
    match value {
        Ex::Const(v) => Ex::Const(v.clone().apply(affinity)),
        other if affinity == Affinity::Blob => other.clone(),
        other => Ex::Apply(Box::new(other.clone()), affinity),
    }
}

/// Finds what a condition says about the table number `source`.
pub(super) fn constraints(
    number: usize,
    term: &Term,
    source: usize,
    drafts: &[Draft],
    out: &mut Vec<Constraint>,
) {
    if term.mask & 1 << source == 0 {
        return;
    }
    let own: Mask = 1 << source;
    let mut add = |target: &Ex, kind, needs: Mask, how: &Comparison, is_exact| {
        out.push(Constraint {
            term: number,
            target: target.clone(),
            kind,
            needs,
            how: how.clone(),
            is_exact,
        });
    };
    match &term.ex {
        Ex::Compare(compare) => {
            for (target, value, flipped) in
                [(&compare.left, &compare.right, false), (&compare.right, &compare.left, true)]
            {
                let needs = mask(value, drafts);
                if mask(target, drafts) != own || needs & own != 0 || value.is_volatile() {
                    continue;
                }
                let key = applied(value, compare.how.affinity);
                let bound = |inclusive| Bound { value: Some(key.clone()), inclusive };
                let kind = match (compare.operator, flipped) {
                    (Binary::Eq, _) => ConstraintKind::Equal(KeyValue::One(key)),
                    (Binary::Is, _) => ConstraintKind::Equal(KeyValue::Is(key)),
                    (Binary::Lt, false) | (Binary::Gt, true) => ConstraintKind::High(bound(false)),
                    (Binary::Le, false) | (Binary::Ge, true) => ConstraintKind::High(bound(true)),
                    (Binary::Gt, false) | (Binary::Lt, true) => ConstraintKind::Low(bound(false)),
                    (Binary::Ge, false) | (Binary::Le, true) => ConstraintKind::Low(bound(true)),
                    _ => continue,
                };
                add(target, kind, needs, &compare.how, true);
            }
        }
        Ex::Between(between) if !between.not => {
            let Between { value, low, high, how, .. } = &**between;
            if mask(value, drafts) != own {
                return;
            }
            for (side, how, is_low) in [(low, &how.0, true), (high, &how.1, false)] {
                let needs = mask(side, drafts);
                if needs & own != 0 || side.is_volatile() {
                    continue;
                }
                let bound = Bound { value: Some(applied(side, how.affinity)), inclusive: true };
                let kind = if is_low { ConstraintKind::Low(bound) } else { ConstraintKind::High(bound) };
                // Each half alone does not make the condition true.
                add(value, kind, needs, how, false);
            }
        }
        Ex::IsNull(inner, false) if mask(inner, drafts) == own => {
            let how = Comparison { affinity: Affinity::Blob, collation: Collation::Binary };
            let key = KeyValue::Is(Ex::Const(Value::Null));
            // Any order of texts has `NULL` at the same place.
            out.push(Constraint {
                term: number,
                target: (**inner).clone(),
                kind: ConstraintKind::Equal(key),
                needs: 0,
                how,
                is_exact: true,
            });
        }
        Ex::In(set) if !set.not && set.values.len() == 1 && mask(&set.values[0], drafts) == own => {
            let needs = match &set.set {
                Set::List(list) => list.iter().fold(0, |m, e| m | mask(e, drafts)),
                Set::Plan(plan) => {
                    let of = |slot: &usize| {
                        drafts.iter().position(|d| d.slots.contains(slot)).map_or(0, |i| 1 << i)
                    };
                    plan.outer.iter().fold(0, |m, slot| m | of(slot))
                }
            };
            if needs & own != 0 {
                return;
            }
            let count = match &set.set {
                Set::List(list) => list.len() as f64,
                Set::Plan(_) => 25.0,
            };
            let how =
                Comparison { affinity: set.affinities[0], collation: set.parts[0].part.collation.clone() };
            let key = KeyValue::Many(std::sync::Arc::new((**set).clone()), Affinity::Blob);
            add(&set.values[0], ConstraintKind::Many(key, count), needs, &how, true);
        }
        Ex::Call(call) if matches!(call.function.body, Body::Scalar(_)) && call.args.len() == 2 => {
            if call.function.name == "match" {
                let needs = mask(&call.args[0], drafts);
                if matches!(call.args[1], Ex::Slot(_)) && needs & own == 0 {
                    let kind = ConstraintKind::Match(call.args[0].clone());
                    add(&call.args[1], kind, needs, &Comparison::default(), true);
                }
                return;
            }
            let Some(collation) = call.function.pattern.clone() else { return };
            let (Ex::Const(Value::Text(pattern)), target @ Ex::Slot(_)) = (&call.args[0], &call.args[1])
            else {
                return;
            };
            let Some((low, high)) = prefix_range(pattern.bytes(), collation == Collation::NoCase) else {
                return;
            };
            let how = Comparison { affinity: Affinity::Text, collation };
            let bound = |bytes: Vec<u8>, inclusive| Bound {
                value: Some(Ex::Const(Value::Text(bytes.into()))),
                inclusive,
            };
            add(target, ConstraintKind::Low(bound(low, true)), 0, &how, false);
            add(target, ConstraintKind::High(bound(high, false)), 0, &how, false);
        }
        _ => {}
    }
}

/// The texts between which all matches of a pattern are.
fn prefix_range(pattern: &[u8], is_like: bool) -> Option<(Vec<u8>, Vec<u8>)> {
    let special: &[u8] = if is_like { b"%_" } else { b"*?[" };
    let len = pattern.iter().take_while(|c| !special.contains(c)).count();
    let prefix = &pattern[..len];
    let last = *prefix.last()?;
    if last >= 0x7f || std::str::from_utf8(prefix).is_err() {
        return None;
    }
    let mut end = prefix.to_vec();
    let next = if is_like { last.to_ascii_lowercase() + 1 } else { last + 1 };
    // `@` comes before `A`, but not before `a`.
    if is_like && last == b'@' {
        return None;
    }
    *end.last_mut()? = next;
    Some((prefix.to_vec(), end))
}

/// The alternatives of an `OR`, each as its conditions.
pub(super) fn alternatives(ex: &Ex) -> Option<Vec<Vec<Ex>>> {
    let mut all = Vec::new();
    flat_or(ex, &mut all);
    if all.len() < 2 {
        return None;
    }
    let split = |ex: &Ex| {
        let mut out = Vec::new();
        ex.clone().split_and(&mut out);
        out
    };
    Some(all.into_iter().map(split).collect())
}

/// Whether the condition of a partial index is true for all rows that the terms let through.
pub(super) fn implies(terms: &[&Ex], filter: &[Ex]) -> bool {
    filter.iter().all(|wanted| {
        terms.iter().any(|term| {
            if *term == wanted {
                return true;
            }
            match (wanted, term) {
                (Ex::IsNull(inner, true), Ex::Compare(c)) => {
                    !matches!(c.operator, Binary::Is | Binary::IsNot)
                        && (c.left == **inner || c.right == **inner)
                }
                (Ex::IsNull(inner, true), Ex::Between(b)) => b.value == **inner && !b.not,
                (Ex::IsNull(inner, true), Ex::In(i)) => i.values[0] == **inner && !i.not,
                (Ex::IsNull(inner, true), Ex::Call(c)) => {
                    c.function.pattern.is_some() && c.args.get(1) == Some(&**inner)
                }
                _ => false,
            }
        })
    })
}

/// Whether two values of a condition are the same for the planner.
pub(super) fn is_fixed(ex: &Ex) -> bool {
    let mut fixed = true;
    ex.slots(&mut |_| fixed = false);
    fixed && !ex.is_volatile()
}

/// Puts cheap conditions before those that run queries.
pub(super) fn by_cost(a: &Ex, b: &Ex) -> Ordering {
    a.has_plan().cmp(&b.has_plan())
}

/// `NOT` before a condition that has its own form of it.
pub(super) fn push_not(ex: Ex) -> Ex {
    match ex {
        Ex::Unary(Unary::Not, inner) => match *inner {
            Ex::IsNull(inner, not) => Ex::IsNull(inner, !not),
            Ex::In(mut set) => {
                set.not = !set.not;
                Ex::In(set)
            }
            Ex::Between(mut between) => {
                between.not = !between.not;
                Ex::Between(between)
            }
            other => Ex::Unary(Unary::Not, Box::new(other)),
        },
        other => other,
    }
}
