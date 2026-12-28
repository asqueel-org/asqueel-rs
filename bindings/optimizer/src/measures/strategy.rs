use super::*;
use source::predicate;

pub(super) enum Strategy {
    Direct(Vec<Vec<Expr>>),
    Grouped,
    Lateral,
}
fn alternatives(term: &Expr, map: &Bindings) -> Option<Vec<Expr>> {
    if let Expr::In {
        expr,
        target: InTarget::List(vals),
        negated: false,
        global: false,
    } = term
    {
        let lhs = local(expr, map)?;
        return vals
            .iter()
            .map(|v| {
                Some(Expr::BinaryOp {
                    left: Box::new(lhs.clone()),
                    op: Op::Eq,
                    right: Box::new(local(v, map)?),
                })
            })
            .collect();
    }
    parts(term, Op::Or)
        .into_iter()
        .map(|e| local(e, map))
        .collect()
}
// Each key must be visible and non-null. No contributing row may lie outside the owner domain.
fn direct(g: &Pattern, k: &Keys) -> Option<Strategy> {
    let map = bind(&g.select.from[0], g.source)?;
    let mut required = BTreeSet::new();
    for (outer, inner) in &g.keys {
        if field(outer, &map)? != *inner {
            return None;
        }
        required.insert(inner.clone());
    }
    let mut projected = BTreeSet::new();
    for (i, item) in g.select.projection.iter().enumerate() {
        if !g.metrics.contains_key(&i) {
            let SelectItem::ExprWithAlias { expr, .. } = item else {
                return None;
            };
            projected.insert(g.keys.get(peel(expr))?.clone());
        }
    }
    if projected != required {
        return None;
    }
    let mut domain = vec![];
    for term in parts(g.select.selection.as_ref()?, Op::And) {
        if let Expr::IsNotNull(x) = term {
            if required.remove(&field(x, &map)?) {
                continue;
            }
        }
        let options = alternatives(term, &map)?;
        if !g
            .metrics
            .values()
            .all(|m| m.filters.iter().any(|e| options.contains(e)))
        {
            return None;
        }
        // Avoid authorizing untested domains with additional owner-only disjuncts.
        if options
            .iter()
            .any(|e| !g.metrics.values().any(|m| m.filters.contains(e)))
        {
            return None;
        }
        for opt in &options {
            if matches!(pair(opt, Op::Eq), Some((Expr::Extract { .. }, _)))
                && predicate(opt, g.source, k) == opt.to_string()
            {
                return None;
            }
        }
        domain.push(options)
    }
    required.is_empty().then_some(Strategy::Direct(domain))
}
pub(super) fn choose(g: &Pattern, k: &Keys, plan: Plan, limited: bool) -> Option<Strategy> {
    if g.select.distinct.is_some() {
        return direct(g, k);
    }
    let ik = g.keys.values().next()?;
    if limited
        || g.keys.len() != 1
        || g.select.selection.is_some()
        || !g.select.from[0].joins.is_empty()
    {
        return None;
    }
    Some(
        if plan == Plan::Lateral || k.unverified_text(g.source, ik)? {
            Strategy::Lateral
        } else {
            Strategy::Grouped
        },
    )
}

pub(super) fn emit(g: &Pattern, plan: Strategy, k: &Keys) -> Option<Box<Query>> {
    let src = g.source;
    let owner = &g.select.from[0];
    let render = |x: &Expr| format!("({})", predicate(x, src, k));
    let mut projection = vec![];
    let mut sums = vec![];
    for (i, p) in g.select.projection.iter().enumerate() {
        let SelectItem::ExprWithAlias { expr, alias } = p else {
            return None;
        };
        let value = if let Some(m) = g.metrics.get(&i) {
            let mut agg = m.value.clone();
            if !m.filters.is_empty() {
                agg += &format!(
                    " FILTER (WHERE {})",
                    m.filters
                        .iter()
                        .map(render)
                        .collect::<Vec<_>>()
                        .join(" AND ")
                );
            }
            if matches!(plan, Strategy::Direct(_)) {
                agg
            } else {
                sums.push(format!("{agg} AS m{i}"));
                let field = format!("__asql_group.m{i}");
                if m.count {
                    format!("COALESCE({field},0)")
                } else {
                    field
                }
            }
        } else if matches!(plan, Strategy::Direct(_)) {
            g.keys.get(peel(expr))?.to_string()
        } else {
            expr.to_string()
        };
        projection.push(format!("{value} AS {alias}"))
    }
    let output = projection.join(", ");
    let (ok, ik) = g.keys.first_key_value()?;
    let measures = sums.join(", ");
    let join = match plan {
        Strategy::Direct(domain) => {
            let mut test = g
                .keys
                .values()
                .map(|x| format!("{x} IS NOT NULL"))
                .collect::<Vec<_>>();
            for terms in domain {
                test.push(format!(
                    "({})",
                    terms.iter().map(render).collect::<Vec<_>>().join(" OR ")
                ))
            }
            let by = g
                .keys
                .values()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return parse(&format!(
                "SELECT {output} FROM {src} WHERE {} GROUP BY {by}",
                test.join(" AND ")
            ));
        }
        Strategy::Lateral => format!(
            "LATERAL (SELECT {measures} FROM {src} WHERE {ik}={ok}) AS __asql_group ON true"
        ),
        Strategy::Grouped => {
            let selected = super::super::aggregates::selected_keys(ik, ok, &owner.relation, "");
            format!("(SELECT {ik} AS k,{measures} FROM {src} WHERE {selected} GROUP BY {ik}) AS __asql_group ON __asql_group.k={ok}")
        }
    };
    parse(&format!("SELECT {output} FROM {owner} LEFT JOIN {join}"))
}
