//! Share repeated scalar measures with the same bound input. Preserve the
//! original correlated WHERE inside LATERAL, including its NULL semantics.
//! Only rewrite direct consumers; CASE, OR, custom functions, and windows
//! may change when a measure is evaluated.
use super::{
    aggregates::{expression, measure, simple},
    pair, peel,
    projected::{column, scope},
    shared::{number, param},
};
use sqlparser::ast::*;
use BinaryOperator as Op;

fn scalar(e: &Expr) -> Option<&Query> {
    match peel(e) {
        Expr::Subquery(s) => Some(s),
        _ => None,
    }
}
fn local(v: &Expr, alias: &str) -> bool {
    column(v).is_some_and(|(a, _)| a == alias)
}
fn predicate(e: &Expr, inner: &str, parent: &str) -> Option<()> {
    if let Some((a, b)) = pair(e, Op::And) {
        predicate(a, inner, parent)?;
        return predicate(b, inner, parent);
    }
    let (a, b) = [Op::Eq, Op::Gt, Op::GtEq, Op::Lt, Op::LtEq]
        .into_iter()
        .find_map(|op| pair(e, op))?;
    (local(a, inner)
        && (local(b, parent)
            || param(b)
            || number(b)
            || matches!(b,Expr::Value(v) if matches!(v.value,Value::SingleQuotedString(_)))))
    .then_some(())
}
fn input<'a>(q: &'a Query, parent: &str) -> Option<(&'a TableWithJoins, &'a Expr, &'a Expr)> {
    simple(q, false)?;
    let s = q.body.as_select()?;
    let t = s.from.first()?;
    let [SelectItem::ExprWithAlias { expr, .. }] = s.projection.as_slice() else {
        return None;
    };
    if !t.joins.is_empty() {
        return None;
    }
    let inner = scope(t)?.into_keys().next()?;
    if parent == inner {
        return None;
    }
    let filter = s.selection.as_ref()?;
    predicate(filter, &inner, parent)?;
    let mut first = filter;
    while let Some((a, _)) = pair(first, Op::And) {
        first = a
    }
    let (_, rhs) = pair(first, Op::Eq)?;
    if !local(rhs, parent) {
        return None;
    }
    if measure(expr, &inner).is_none() {
        let Expr::Function(f) = expr else { return None };
        let FunctionArguments::List(args) = &f.args else {
            return None;
        };
        let [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] = args.args.as_slice() else {
            return None;
        };
        let fun = f.name.to_string();
        let kind = fun.to_ascii_uppercase();
        let check = match kind.as_str() {
            "COUNT" if local(arg, &inner) => format!("{fun}(DISTINCT {arg})"),
            "SUM"
                if pair(arg, Op::Multiply)
                    .is_some_and(|(l, r)| local(l, &inner) && local(r, &inner)) =>
            {
                format!("{fun}({arg})")
            }
            "AVG" | "SUM" if scalar(arg).is_some() => {
                input(scalar(arg)?, &inner)?;
                format!("{fun}({arg})")
            }
            _ => return None,
        };
        if *expr != expression(&check)? {
            return None;
        }
    }
    Some((t, filter, expr))
}

pub(super) fn candidate(q: &Query) -> Option<String> {
    let s = q.body.as_select()?;
    let mut base = q.clone();
    base.order_by = None;
    simple(&base, false)?;
    let from = s.from.first()?;
    if !from.joins.is_empty() || q.to_string().to_lowercase().contains("__asql_") {
        return None;
    }
    let owner = scope(from)?.into_keys().next()?;
    let mut source = None;
    let mut measures = vec![];
    let mut cols = vec![];
    let mut slots = vec![];
    for item in &s.projection {
        let SelectItem::ExprWithAlias { expr, alias } = item else {
            return None;
        };
        if local(expr, &owner) {
            cols.push(item.to_string());
            continue;
        }
        let sub = scalar(expr)?;
        let (t, w, ag) = input(sub, &owner)?;
        if source.is_some_and(|prev| prev != (t, w)) {
            return None;
        }
        source = Some((t, w));
        let n = measures.iter().position(|v| *v == ag).unwrap_or_else(|| {
            measures.push(ag);
            measures.len() - 1
        });
        slots.push((sub, n));
        cols.push(format!("__asql_reuse.m{n} AS {alias}"))
    }
    let (t, w) = source?;
    let mut hits = slots.len();
    let mut resolve = |v: &Expr| {
        if local(v, &owner) {
            return Some(v.clone());
        }
        let sub = scalar(v)?;
        let (_, n) = slots.iter().find(|(q, _)| *q == sub)?;
        hits += 1;
        expression(&format!("__asql_reuse.m{n}"))
    };
    let filter = if let Some(pred) = &s.selection {
        let mut tests = vec![];
        let terms = match pair(pred, Op::And) {
            Some((l, r)) => vec![l, r],
            None => vec![peel(pred)],
        };
        for term in terms {
            let Expr::BinaryOp { left, op, right } = term else {
                return None;
            };
            if !matches!(op, Op::Eq | Op::GtEq | Op::Gt | Op::Lt | Op::LtEq)
                || !(number(right) || param(right))
                || scalar(left).is_none()
            {
                return None;
            }
            tests.push(format!("{} {op} {right}", resolve(left)?));
        }
        format!(" WHERE {}", tests.join(" AND "))
    } else {
        String::new()
    };
    let mut order = q.order_by.clone()?;
    let OrderByKind::Expressions(items) = &mut order.kind else {
        return None;
    };
    for term in items {
        term.expr = resolve(&term.expr)?;
    }
    if hits <= measures.len() {
        return None;
    }
    let fields = measures
        .iter()
        .enumerate()
        .map(|(i, e)| format!("{e} AS m{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    // Keep PostgreSQL from copying nested scalar subplans into HAVING.
    let barrier =
        if !filter.is_empty() && measures.iter().any(|m| m.to_string().contains("SELECT ")) {
            " OFFSET 0"
        } else {
            ""
        };
    Some(format!("SELECT {} FROM {from} LEFT JOIN LATERAL (SELECT {fields} FROM {t} WHERE {w}{barrier}) AS __asql_reuse ON true{filter} {order}",cols.join(", ")))
}

// A ranked group is shared only when every consumer compares the same
// group key to the very same subquery. Keep the two scopes distinct.
fn ranked(q: &Query) -> Option<String> {
    let s = q.body.as_select()?;
    let mut skeleton = q.clone();
    skeleton.order_by = None;
    simple(&skeleton, false)?;
    let owner = s.from.first()?;
    if !owner.joins.is_empty() {
        return None;
    }
    let parent = scope(owner)?.into_keys().next()?;
    let mut picks = s.projection.iter().filter_map(|i| match i {
        SelectItem::ExprWithAlias { expr, .. } => scalar(expr).filter(|v| v.limit_clause.is_some()),
        _ => None,
    });
    let win = picks.next()?;
    simple(win, true)?;
    let w = win.body.as_select()?;
    let table = w.from.first()?;
    let aliases = scope(table)?;
    if aliases.contains_key(&parent) {
        return None;
    }
    let [SelectItem::ExprWithAlias { expr: key, .. }] = w.projection.as_slice() else {
        return None;
    };
    let (inner, _) = column(key)?;
    aliases.get(&inner)?;
    let GroupByExpr::Expressions(keys, mods) = &w.group_by else {
        return None;
    };
    if !mods.is_empty() || keys.as_slice() != std::slice::from_ref(key) {
        return None;
    }
    let order = win.order_by.as_ref()?;
    let OrderByKind::Expressions(items) = &order.kind else {
        return None;
    };
    let [score, tie] = items.as_slice() else {
        return None;
    };
    measure(&score.expr, &inner)?;
    if tie.expr != *key
        || items
            .iter()
            .any(|t| t.with_fill.is_some() || matches!(t.options.sort, Some(OrderBySort::Using(_))))
    {
        return None;
    }
    let pred = peel(w.selection.as_ref()?);
    let (corr, threshold) = pair(pred, Op::And).map_or((pred, None), |(a, b)| (a, Some(b)));
    let (fk, pk) = pair(corr, Op::Eq)?;
    aliases.get(&column(fk)?.0)?;
    if !local(pk, &parent) {
        return None;
    }
    if let Some(t) = threshold {
        predicate(t, &inner, &parent)?;
    }
    let mut projections = vec![];
    let mut measures = vec![];
    let mut slots = vec![];
    let mut same = true;
    let mut winners = vec![];
    for item in &s.projection {
        let SelectItem::ExprWithAlias { expr, alias } = item else {
            return None;
        };
        if local(expr, &parent) {
            projections.push(item.to_string());
            continue;
        }
        let sub = scalar(expr)?;
        if sub == win {
            winners.push((projections.len(), alias));
            projections.push(String::new());
            continue;
        }
        simple(sub, false)?;
        let m = sub.body.as_select()?;
        if m.from != w.from {
            return None;
        }
        let [SelectItem::ExprWithAlias { expr: value, .. }] = m.projection.as_slice() else {
            return None;
        };
        measure(value, &inner)?;
        let (base, equality) = pair(m.selection.as_ref()?, Op::And)?;
        let (k, right) = pair(equality, Op::Eq)?;
        if k != key || scalar(right)? != win {
            return None;
        }
        same &= base == pred;
        let filter = if base == corr {
            String::new()
        } else {
            let (c, b) = pair(base, Op::And)?;
            if c != corr {
                return None;
            }
            predicate(b, &inner, &parent)?;
            let (a, t) = pair(b, Op::GtEq)?;
            if !local(a, &inner) || !param(t) {
                return None;
            }
            format!(" FILTER (WHERE {b})")
        };
        let idx = measures.len();
        measures.push((value, filter));
        slots.push((sub, idx));
        projections.push(format!("__asql_values.m{idx} AS {alias}"));
    }
    if measures.is_empty() {
        return None;
    }
    let common_detail = same && threshold.is_none();
    let result = if common_detail {
        "__asql_values"
    } else {
        "__asql_pick"
    };
    for (idx, alias) in winners {
        projections[idx] = format!("{result}.k AS {alias}");
    }
    let rel = if common_detail {
        // Inline both references so PostgreSQL prunes unused view columns.
        // Materializing alias.* can divide by zero on a losing group.
        // The winner is shared and the measures run only for its key.
        let TableFactor::Table { alias: Some(a), .. } = &table.relation else {
            return None;
        };
        if super::projected::name(&a.name)? != inner {
            return None;
        }
        let fields = measures
            .iter()
            .enumerate()
            .map(|(i, (v, _))| format!("{v} AS m{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let a = &a.name;
        format!("LEFT JOIN LATERAL (WITH __asql_filtered AS NOT MATERIALIZED (SELECT {a}.* FROM {table} WHERE {corr}) SELECT __asql_pick.k, __asql_totals.* FROM (SELECT (SELECT {key} FROM __asql_filtered AS {a} GROUP BY {key} {order} LIMIT 1) AS k) AS __asql_pick CROSS JOIN LATERAL (SELECT {fields} FROM __asql_filtered AS {a} WHERE {key} = __asql_pick.k) AS __asql_totals) AS __asql_values ON true")
    } else {
        let fields = measures
            .iter()
            .enumerate()
            .map(|(i, (v, f))| format!("{v}{f} AS m{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("LEFT JOIN LATERAL (SELECT {key} AS k FROM {table} WHERE {pred} GROUP BY {key} {order} LIMIT 1) AS __asql_pick ON true LEFT JOIN LATERAL (SELECT {fields} FROM {table} WHERE {corr} AND {key} = __asql_pick.k) AS __asql_values ON true")
    };
    let resolve = |v: &Expr| {
        if local(v, &parent) {
            return Some(v.clone());
        }
        let sub = scalar(v)?;
        let (_, i) = slots.iter().find(|(t, _)| *t == sub)?;
        expression(&format!("__asql_values.m{i}"))
    };
    let mut sql = format!("SELECT {} FROM {owner} {rel}", projections.join(", "));
    if let Some(sel) = &s.selection {
        let (v, t) = pair(sel, Op::Gt)?;
        if !number(t) {
            return None;
        }
        sql += &format!(" WHERE {} > {t}", resolve(v)?);
    }
    if let Some(mut ord) = q.order_by.clone() {
        let OrderByKind::Expressions(items) = &mut ord.kind else {
            return None;
        };
        for item in items {
            item.expr = resolve(&item.expr)?
        }
        sql += &format!(" {ord}");
    }
    Some(sql)
}
pub(super) fn group_candidate(q: &Query) -> Option<String> {
    if q.to_string().to_lowercase().contains("__asql_") {
        return None;
    }
    if let Some(sql) = ranked(q) {
        return Some(sql);
    }
    let mut outer = q.clone();
    let SetExpr::Select(s) = outer.body.as_mut() else {
        return None;
    };
    let [source] = s.from.as_mut_slice() else {
        return None;
    };
    let TableFactor::Derived {
        subquery,
        lateral: false,
        ..
    } = &mut source.relation
    else {
        return None;
    };
    *subquery = super::parse(&ranked(subquery)?)?;
    Some(outer.to_string())
}
