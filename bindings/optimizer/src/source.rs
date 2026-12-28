//! Lexical scopes and equivalence by relation occurrence. Every ON clause
//! sees only its prefix. Never collapse distinct roles in a self join.
use super::{aggregates::expression, pair, peel, strategy::year_filter, Keys};
use sqlparser::ast::*;
use std::collections::{BTreeMap, BTreeSet};
use BinaryOperator as Op;
pub(super) type Scope = BTreeMap<String, ObjectName>;

pub(super) fn name(id: &Ident) -> Option<String> {
    if id.value.len() > 63 {
        return None;
    }
    Some(if id.quote_style.is_none() {
        id.value.to_ascii_lowercase()
    } else {
        id.value.clone()
    })
}

pub(super) fn column(e: &Expr) -> Option<(String, String)> {
    let Expr::CompoundIdentifier(ids) = peel(e) else {
        return None;
    };
    let [alias, col] = ids.as_slice() else {
        return None;
    };
    Some((name(alias)?, name(col)?))
}

pub(super) type Bindings = BTreeMap<String, Ident>;
pub(super) fn table(t: &TableFactor) -> Option<(&ObjectName, &Ident)> {
    let TableFactor::Table {
        name,
        alias: Some(a),
        args: None,
        with_hints,
        version: None,
        with_ordinality: false,
        partitions,
        json_path: None,
        sample: None,
        index_directives,
        inheritance: None,
    } = t
    else {
        return None;
    };
    (a.columns.is_empty()
        && with_hints.is_empty()
        && partitions.is_empty()
        && index_directives.is_empty())
    .then_some((name, &a.name))
}
fn tables(t: &TableWithJoins) -> impl Iterator<Item = &TableFactor> {
    std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation))
}

pub(super) fn single(t: &TableWithJoins) -> Option<String> {
    if !t.joins.is_empty() {
        return None;
    }
    name(table(&t.relation)?.1)
}
fn on(j: &Join) -> Option<(bool, &Expr)> {
    if j.global {
        return None;
    }
    match &j.join_operator {
        JoinOperator::Left(JoinConstraint::On(e)) => Some((true, e)),
        JoinOperator::Inner(JoinConstraint::On(e)) | JoinOperator::Join(JoinConstraint::On(e)) => {
            Some((false, e))
        }
        _ => None,
    }
}
pub(super) fn scope(t: &TableWithJoins) -> Option<Scope> {
    let mut out = Scope::new();
    for (i, f) in tables(t).enumerate() {
        let (rel, id) = table(f)?;
        if out.insert(name(id)?, rel.clone()).is_some() {
            return None;
        }
        if i > 0 {
            for e in parts(on(&t.joins[i - 1])?.1, Op::And) {
                let (a, b) = pair(e, Op::Eq)?;
                out.get(&column(a)?.0)?;
                out.get(&column(b)?.0)?;
            }
        }
    }
    Some(out)
}
pub(super) fn bind(from: &TableWithJoins, to: &TableWithJoins) -> Option<Bindings> {
    if from.joins.len() != to.joins.len() {
        return None;
    }
    let mut map = Bindings::new();
    let mut id = Bindings::new();
    for (i, (a, b)) in tables(from).zip(tables(to)).enumerate() {
        let (l, x) = table(a)?;
        let (r, y) = table(b)?;
        if l != r
            || map.insert(name(x)?, y.clone()).is_some()
            || id.insert(name(y)?, y.clone()).is_some()
        {
            return None;
        }
        if i > 0 && edges(&from.joins[i - 1], &map)? != edges(&to.joins[i - 1], &id)? {
            return None;
        }
    }
    Some(map)
}
fn edges(j: &Join, m: &Bindings) -> Option<(bool, BTreeSet<[Expr; 2]>)> {
    let (outer, cond) = on(j)?;
    let mut edges = BTreeSet::new();
    for term in parts(cond, Op::And) {
        let (a, b) = pair(term, Op::Eq)?;
        let mut edge = [field(a, m)?, field(b, m)?];
        edge.sort();
        edges.insert(edge);
    }
    Some((outer, edges))
}
pub(super) fn field(e: &Expr, m: &Bindings) -> Option<Expr> {
    let Expr::CompoundIdentifier(ids) = peel(e) else {
        return None;
    };
    Some(Expr::CompoundIdentifier(vec![
        m.get(&column(e)?.0)?.clone(),
        ids.last()?.clone(),
    ]))
}
fn literal(e: &Expr) -> bool {
    matches!(e,Expr::Value(v) if matches!(v.value,Value::Number(..)|Value::SingleQuotedString(_)|Value::Boolean(_)))
        || super::shared::param(e)
}
pub(super) fn local(e: &Expr, m: &Bindings) -> Option<Expr> {
    let mut node = e.clone();
    match &mut node {
        Expr::Nested(x) => **x = local(x, m)?,
        Expr::BinaryOp {
            left,
            op: Op::And | Op::Or | Op::Eq | Op::NotEq | Op::Lt | Op::LtEq | Op::Gt | Op::GtEq,
            right,
        } => {
            **left = local(left, m)?;
            **right = local(right, m)?;
        }
        Expr::IsNull(x) | Expr::IsNotNull(x) => **x = field(x, m)?,
        Expr::Extract { expr, .. }
            if expression(&format!("EXTRACT(YEAR FROM {expr})"))? == *peel(e) =>
        {
            **expr = field(expr, m)?
        }
        _ if literal(peel(e)) => (),
        _ => return field(e, m),
    }
    if let Expr::BinaryOp {
        op: Op::Eq,
        left,
        right,
    } = &mut node
    {
        if literal(peel(left)) && !literal(peel(right)) {
            std::mem::swap(left, right);
        }
    }
    Some(node)
}
pub(super) fn predicate(e: &Expr, src: &TableWithJoins, k: &Keys) -> String {
    tables(src)
        .find_map(|t| {
            let (year, _) = pair(e, Op::Eq)?;
            let Expr::Extract { expr, .. } = year else {
                return None;
            };
            let TableFactor::Table { alias: Some(a), .. } = t else {
                return None;
            };
            if name(&a.name)? != column(expr)?.0 {
                return None;
            }
            year_filter(e, t, k)
        })
        .unwrap_or_else(|| e.to_string())
}
pub(super) fn parts(e: &Expr, op: Op) -> Vec<&Expr> {
    if let Some((a, b)) = pair(e, op.clone()) {
        let mut all = parts(a, op.clone());
        all.extend(parts(b, op));
        all
    } else {
        vec![peel(e)]
    }
}
pub(super) fn scalar(e: &Expr) -> Option<&Query> {
    let Expr::Subquery(q) = peel(e) else {
        return None;
    };
    Some(q)
}
pub(super) fn one(q: &Query) -> Option<&Expr> {
    let [SelectItem::ExprWithAlias { expr, .. }] = q.body.as_select()?.projection.as_slice() else {
        return None;
    };
    Some(expr)
}

pub(super) fn correlation<'a>(
    e: &'a Expr,
    inner: &str,
    parent: &str,
) -> Option<(&'a Expr, &'a Expr)> {
    let (a, b) = pair(e, Op::Eq)?;
    if inner == parent {
        return None;
    }
    [(a, b), (b, a)].into_iter().find(|(i, o)| {
        column(i).is_some_and(|x| x.0 == inner) && column(o).is_some_and(|x| x.0 == parent)
    })
}
