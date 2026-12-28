// Experimental planner for ordinary physical tables and exact aggregate inputs.
use super::source;
use super::{
    aggregates::{expression, simple},
    pair, parse, peel,
    source::column,
    Keys, Plan,
};
use sqlparser::ast::*;
use std::collections::{BTreeMap, BTreeSet};
use BinaryOperator as Op;
mod strategy;
use source::{bind, field, local, one, parts, Bindings};
use strategy::{choose, emit};

fn arg(e: &Expr) -> Option<&Expr> {
    let Expr::Function(f) = peel(e) else {
        return None;
    };
    let FunctionArguments::List(args) = &f.args else {
        return None;
    };
    let FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) = args.args.first()? else {
        return None;
    };
    Some(peel(x))
}
pub(super) fn plain(e: &Expr, b: &Bindings) -> Option<(String, bool)> {
    if e.to_string().eq_ignore_ascii_case("COUNT(*)") {
        return Some(("COUNT(*)".into(), true));
    }
    let Expr::Function(f) = e else { return None };
    let fun = f.name.to_string();
    let x = arg(e)?;
    if let Some((alias, _)) = column(x) {
        let count = super::aggregates::measure(e, &alias)?;
        return Some((format!("{fun}({})", field(x, b)?), count));
    }
    None
}
fn aggregate(e: &Expr, b: &Bindings) -> Option<(String, bool)> {
    if let Some(result) = plain(e, b) {
        return Some(result);
    }
    let col = arg(arg(e)?)?;
    (*e == expression(&format!("SUM((COALESCE({col},0)))"))?)
        .then_some((format!("SUM(COALESCE({},0))", field(col, b)?), false))
}
struct Metric {
    value: String,
    count: bool,
    filters: Vec<Expr>,
}
struct Pattern<'a> {
    select: &'a Select,
    source: &'a TableWithJoins,
    keys: BTreeMap<Expr, Expr>,
    metrics: BTreeMap<usize, Metric>,
}
fn recognize(q: &Query) -> Option<Pattern<'_>> {
    let s = q.body.as_select()?;
    let owner = s.from.first()?;
    let owners = bind(owner, owner)?;
    if !s.projection.iter().any(|i|matches!(i,SelectItem::ExprWithAlias{expr,..} if matches!(peel(expr),Expr::Subquery(_)))){return None}
    let mut core = q.clone();
    let SetExpr::Select(v) = core.body.as_mut() else {
        return None;
    };
    if matches!(v.distinct, Some(Distinct::Distinct)) {
        v.distinct = None
    }
    simple(&core, false)?;
    let mut pattern: Option<Pattern> = None;
    for (i, p) in s.projection.iter().enumerate() {
        let SelectItem::ExprWithAlias { expr, .. } = p else {
            return None;
        };
        let Expr::Subquery(sub) = peel(expr) else {
            field(expr, &owners)?;
            continue;
        };
        simple(sub, false)?;
        let inner = sub.body.as_select()?;
        let src = inner.from.first()?;
        let g = pattern.get_or_insert_with(|| Pattern {
            select: s,
            source: src,
            keys: BTreeMap::new(),
            metrics: BTreeMap::new(),
        });
        let map = bind(src, g.source)?;
        if map.keys().any(|a| owners.contains_key(a)) {
            return None;
        }
        let mut keys = BTreeMap::new();
        let mut filters = vec![];
        for term in parts(inner.selection.as_ref()?, Op::And) {
            if let Some((a, b)) = pair(term, Op::Eq) {
                if let Some((outside, inside)) = [(a, b), (b, a)]
                    .into_iter()
                    .find_map(|(x, y)| Some((field(x, &owners)?, field(y, &map)?)))
                {
                    if keys.insert(outside, inside).is_some() {
                        return None;
                    }
                    continue;
                }
            }
            if matches!(term, Expr::Value(_)) {
                return None;
            }
            filters.push(local(term, &map)?);
        }
        if keys.is_empty() || (!g.keys.is_empty() && keys != g.keys) {
            return None;
        }
        g.keys = keys;
        let (value, count) = aggregate(one(sub)?, &map)?;
        g.metrics.insert(
            i,
            Metric {
                value,
                count,
                filters,
            },
        );
    }
    pattern.filter(|g| g.metrics.len() > 1)
}
pub(super) fn candidate(q: &Query, k: &Keys, plan: Plan) -> Option<String> {
    if q.to_string().to_lowercase().contains("__asql_") {
        return None;
    }
    let mut out = q.clone();
    visit(&mut out, k, plan, false)?;
    Some(out.to_string())
}
fn visit(node: &mut Query, k: &Keys, plan: Plan, limited: bool) -> Option<()> {
    if node.with.is_some() || !node.locks.is_empty() {
        return None;
    }
    if let Some(g) = recognize(node) {
        let q = emit(&g, choose(&g, k, plan, limited)?, k)?;
        *node = *q;
        return Some(());
    }
    let SetExpr::Select(s) = node.body.as_mut() else {
        return None;
    };
    let [from] = s.from.as_mut_slice() else {
        return None;
    };
    let TableFactor::Derived {
        lateral: false,
        subquery,
        alias: Some(a),
        ..
    } = &mut from.relation
    else {
        return None;
    };
    if !a.columns.is_empty() {
        return None;
    }
    visit(
        subquery,
        k,
        plan,
        limited || node.limit_clause.is_some() || node.fetch.is_some(),
    )
}
