//! Share scalar aggregates across projection, predicate and ranking. Only
//! deterministic, exact inputs with matching equality semantics are eligible.
use super::{
    aggregates::{measure, selected_keys, simple},
    pair, parse, peel,
    projected::{column, scope},
};
use sqlparser::ast::*;
use BinaryOperator as Op;

fn scalar(e: &Expr) -> Option<&Query> {
    let Expr::Subquery(q) = peel(e) else {
        return None;
    };
    Some(q)
}
fn value(q: &Query) -> Option<&Expr> {
    simple(q, false)?;
    let [SelectItem::ExprWithAlias { expr, .. }] = q.body.as_select()?.projection.as_slice() else {
        return None;
    };
    Some(expr)
}
fn terms<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    if let Some((a, b)) = pair(e, Op::And) {
        terms(a, out);
        terms(b, out)
    } else {
        out.push(peel(e))
    }
}
pub(super) fn param(e: &Expr) -> bool {
    matches!(peel(e),Expr::Value(v) if matches!(&v.value,Value::Placeholder(p) if p.starts_with(':')))
}
pub(super) fn number(e: &Expr) -> bool {
    matches!(peel(e),Expr::Value(v) if matches!(&v.value,Value::Number(n,false) if n.bytes().all(|c|c.is_ascii_digit())))
}
// Keep the full conjunction as the measure identity. Bounds apply to
// individual aggregates, never to the history used to compute AVG.
fn local_filters(filters: &[&Expr], alias: &str) -> Option<()> {
    let bound = |e| {
        param(e) || matches!(e,Expr::Value(v) if matches!(v.value,Value::SingleQuotedString(_)))
    };
    match filters {
        [] => Some(()),
        [lo] => {
            let (field, start) = pair(lo, Op::GtEq)?;
            (column(field)?.0 == alias && bound(start)).then_some(())
        }
        [a, b] => {
            let ((left, start), (right, end)) = pair(a, Op::GtEq)
                .zip(pair(b, Op::Lt))
                .or_else(|| pair(b, Op::GtEq).zip(pair(a, Op::Lt)))?;
            (left == right && column(left)?.0 == alias && bound(start) && bound(end)).then_some(())
        }
        _ => None,
    }
}

#[derive(PartialEq)]
enum Strategy {
    Ranking,
    Range,
    Threshold { field: Expr, avg: Expr },
}

fn classify<'a>(
    pred: &[&'a Expr],
    child: &TableWithJoins,
    local: &str,
    parent: &str,
) -> Option<(Strategy, Vec<&'a Expr>)> {
    match pred {
        [_] => Some((Strategy::Ranking, vec![])),
        [_, lo, hi] if pair(lo, Op::GtEq).is_some() => {
            let (l, bound) = pair(lo, Op::GtEq)?;
            let (r, end) = pair(hi, Op::Lt)?;
            let (start, n) = pair(bound, Op::Minus)?;
            (l == r
                && start == end
                && column(l)?.0 == local
                && column(end)?.0 == parent
                && number(n))
            .then_some((Strategy::Range, vec![]))
        }
        [corr, cmp, filters @ ..] => {
            let (field, sub) = pair(cmp, Op::Gt)?;
            let threshold = scalar(sub)?;
            let avg = value(threshold)?;
            let s = threshold.body.as_select()?;
            if s.from.first()? != child
                || peel(s.selection.as_ref()?) != *corr
                || column(field)?.0 != local
            {
                return None;
            }
            measure(avg, local)?;
            if avg.to_string() != format!("AVG({field})") {
                return None;
            }
            local_filters(filters, local)?;
            Some((
                Strategy::Threshold {
                    field: field.clone(),
                    avg: avg.clone(),
                },
                filters.to_vec(),
            ))
        }
        _ => None,
    }
}

// The complete AST identifies each consumer. Distinct local filters survive
// as separate slots even when the underlying aggregate is identical.
pub(super) fn candidate(q: &Query, catalog: &super::Keys, plan: super::Plan) -> Option<String> {
    let outer = q.body.as_select()?;
    let mut base = q.clone();
    base.order_by = None;
    base.limit_clause = None;
    simple(&base, false)?;
    let source = outer.from.first()?;
    if !source.joins.is_empty() {
        return None;
    }
    let parent = scope(source)?.into_keys().next()?;
    if parent.starts_with("__asql_") {
        return None;
    }
    let mut slots: Vec<(&Query, String)> = vec![];
    let mut columns = vec![];
    let mut measures = vec![];
    let mut shared = None;
    for item in &outer.projection {
        let SelectItem::ExprWithAlias { expr, alias } = item else {
            return None;
        };
        if let Some(sub) = scalar(expr) {
            let ag = value(sub)?;
            let sel = sub.body.as_select()?;
            let child = sel.from.first()?;
            if !child.joins.is_empty() {
                return None;
            }
            let local = scope(child)?.into_keys().next()?;
            if local == parent || local.starts_with("__asql_") {
                return None;
            }
            let is_count = measure(ag, &local)?;
            let mut pred = vec![];
            terms(sel.selection.as_ref()?, &mut pred);
            let (ik, ok) = pair(pred[0], Op::Eq)?;
            if column(ik)?.0 != local || column(ok)?.0 != parent {
                return None;
            }
            if catalog.unverified_text(child, ik)? {
                return None;
            }
            let (kind, filter) = classify(&pred, child, &local, &parent)?;
            let group = (child, ik, ok, kind);
            if shared.as_ref().is_some_and(|prev| prev != &group) {
                return None;
            }
            shared = Some(group);
            let key = (ag, filter);
            let i = measures.iter().position(|m| m == &key).unwrap_or_else(|| {
                measures.push(key);
                measures.len() - 1
            });
            let mut reference = format!("__asql_m.m{i}");
            if is_count {
                reference = format!("COALESCE({reference}, 0)")
            }
            columns.push(format!("{reference} AS {alias}"));
            slots.push((sub, reference));
        } else if column(expr)?.0 == parent {
            columns.push(item.to_string())
        } else {
            return None;
        }
    }
    if slots.len() < 2 {
        return None;
    }
    let (child, ik, ok, kind) = shared?;
    let lookup = |e: &Expr| {
        let sub = scalar(e)?;
        slots
            .iter()
            .find(|(q, _)| *q == sub)
            .map(|(_, r)| r.clone())
    };
    let mut filters = vec![];
    let mut owner_filters = vec![];
    let mut selection = super::strategy::Selection::default();
    let TableFactor::Table { name: physical, .. } = &source.relation else {
        return None;
    };
    let mut ranked = false;
    if let Some(w) = &outer.selection {
        let mut atoms = vec![];
        terms(w, &mut atoms);
        for e in atoms {
            let (l, r) = pair(e, Op::GtEq)
                .or_else(|| pair(e, Op::Eq))
                .or_else(|| pair(e, Op::LtEq))?;
            if !param(r) {
                return None;
            }
            if let Some(slot) = lookup(l) {
                if pair(e, Op::GtEq).is_none() {
                    return None;
                }
                filters.push(format!("{slot} >= {r}"));
                ranked = true;
            } else if column(l)?.0 == parent {
                filters.push(format!("({e})"));
                selection.observe(e, physical, catalog);
                owner_filters.push(format!("({e})"));
            } else {
                return None;
            }
        }
    }
    let mut order = q.order_by.clone()?;
    if order.interpolate.is_some() {
        return None;
    }
    let OrderByKind::Expressions(items) = &mut order.kind else {
        return None;
    };
    let mut sorted = false;
    for term in items {
        if term.with_fill.is_some() || matches!(term.options.sort, Some(OrderBySort::Using(_))) {
            return None;
        }
        if let Some(slot) = lookup(&term.expr) {
            let tmp = parse(&format!("SELECT {slot}"))?;
            let SelectItem::UnnamedExpr(e) = tmp.body.as_select()?.projection.first()? else {
                return None;
            };
            term.expr = e.clone();
            sorted = true;
        } else if column(&term.expr)?.0 != parent {
            return None;
        }
    }
    let limit = match &q.limit_clause {
        Some(LimitClause::LimitOffset {
            limit: Some(n),
            offset: None,
            limit_by,
        }) if number(n)
            && limit_by.is_empty()
            && (sorted || matches!(kind, Strategy::Threshold { .. })) =>
        {
            format!(" LIMIT {n}")
        }
        None => String::new(),
        _ => return None,
    };
    let measures = measures
        .iter()
        .enumerate()
        .map(|(i, (ag, filters))| {
            if filters.is_empty() {
                return format!("{ag} AS m{i}");
            }
            let condition = filters
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" AND ");
            format!("{ag} FILTER (WHERE {condition}) AS m{i}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let local = !owner_filters.is_empty();
    let join = match kind {
        Strategy::Threshold { field, avg } if local || !limit.is_empty() => {
            format!("LATERAL (SELECT {measures} FROM {child} WHERE {ik} = {ok} AND {field} > (SELECT {avg} FROM {child} WHERE {ik} = {ok})) AS __asql_m ON true")
        }
        Strategy::Ranking if !(ranked && sorted) => return None,
        Strategy::Range | Strategy::Ranking
            if (kind == Strategy::Range && local)
                || (kind == Strategy::Ranking && selection.lateral(plan)) =>
        {
            let pred = slots.first()?.0.body.as_select()?.selection.as_ref()?;
            if slots
                .iter()
                .any(|(q, _)| q.body.as_select().and_then(|s| s.selection.as_ref()) != Some(pred))
            {
                return None;
            }
            format!("LATERAL (SELECT {measures} FROM {child} WHERE {pred}) AS __asql_m ON true")
        }
        Strategy::Range => return None,
        other => {
            if local && !matches!(other, Strategy::Ranking) {
                return None;
            }
            // Restrict only by parent predicates. Thresholds on measures
            // and ranking limits must remain after the aggregation.
            let owners = if local {
                format!(" WHERE {}", owner_filters.join(" AND "))
            } else {
                String::new()
            };
            let eligible = selected_keys(ik, ok, &source.relation, &owners);
            let threshold = if let Strategy::Threshold { field, avg } = other {
                format!(" JOIN (SELECT {ik} AS k, {avg} AS cutoff FROM {child} WHERE {eligible} GROUP BY {ik}) AS __asql_t ON {ik} = __asql_t.k WHERE {field} > __asql_t.cutoff")
            } else {
                format!(" WHERE {eligible}")
            };
            format!("(SELECT {ik} AS k, {measures} FROM {child}{threshold} GROUP BY {ik}) AS __asql_m ON __asql_m.k = {ok}")
        }
    };
    let cond = if filters.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", filters.join(" AND "))
    };
    Some(format!(
        "SELECT {} FROM {source} LEFT JOIN {join}{cond} {order}{limit}",
        columns.join(", ")
    ))
}
