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
        let Expr::BinaryOp { left, op, right } = peel(pred) else {
            return None;
        };
        if !matches!(op, Op::Eq | Op::GtEq | Op::Gt | Op::Lt | Op::LtEq)
            || !(number(right) || param(right))
        {
            return None;
        }
        format!(" WHERE {} {op} {right}", resolve(left)?)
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
    Some(format!("SELECT {} FROM {from} LEFT JOIN LATERAL (SELECT {fields} FROM {t} WHERE {w}) AS __asql_reuse ON true{filter} {order}",cols.join(", ")))
}
