//! Conservative PostgreSQL candidates for reviewed, unfiltered scans.
//! Requires matching key types/collations and safe exact aggregate inputs.
use super::{
    pair, parse,
    source::{
        bind, column, correlation, field, local, name, one, predicate as render_filter, scalar,
        scope, single,
    },
};
use sqlparser::ast::{
    BinaryOperator as Op, Expr, GroupByExpr, JoinConstraint, JoinOperator, Query, SelectItem,
    TableFactor,
};

pub(super) fn expression(text: &str) -> Option<Expr> {
    let q = parse(&format!("SELECT {text}"))?;
    match q.body.as_select()?.projection.first()? {
        SelectItem::UnnamedExpr(e) => Some(e.clone()),
        _ => None,
    }
}

pub(super) fn simple(q: &Query, ranked: bool) -> Option<()> {
    let s = q.body.as_select()?;
    if s.from.len() != 1 {
        return None;
    }
    let mut skeleton = parse("SELECT 1")?;
    let sqlparser::ast::SetExpr::Select(v) = skeleton.body.as_mut() else {
        return None;
    };
    v.projection = s.projection.clone();
    v.from = s.from.clone();
    v.selection = s.selection.clone();
    if ranked {
        v.group_by = s.group_by.clone();
        skeleton.order_by = q.order_by.clone();
        skeleton.limit_clause = parse("SELECT 1 LIMIT 1")?.limit_clause;
    }
    (skeleton.as_ref() == q).then_some(())
}

pub(super) fn measure(e: &Expr, alias: &str) -> Option<bool> {
    if e.to_string().eq_ignore_ascii_case("COUNT(*)") {
        return Some(true);
    }
    let Expr::Function(f) = e else { return None };
    let sqlparser::ast::FunctionArguments::List(args) = &f.args else {
        return None;
    };
    let [sqlparser::ast::FunctionArg::Unnamed(sqlparser::ast::FunctionArgExpr::Expr(col))] =
        args.args.as_slice()
    else {
        return None;
    };
    if column(col)?.0 != alias {
        return None;
    }
    let function = f.name.to_string();
    if !matches!(
        function.to_ascii_uppercase().as_str(),
        "MIN" | "MAX" | "AVG" | "SUM" | "COUNT"
    ) || *e != expression(&format!("{function}({col})"))?
    {
        return None;
    }
    Some(function.eq_ignore_ascii_case("COUNT"))
}

/// A global aggregate must not evaluate expressions on orphaned rows
/// or on excluded owners. IS TRUE keeps IN as a scan filter on PostgreSQL.
/// A bare IN can become a join with partial aggregation below it, so
/// expressions in a detail view could fail before unmatched rows drop out.
pub(super) fn selected_keys(ik: &Expr, ok: &Expr, parent: &TableFactor, selection: &str) -> String {
    format!("({ik} IN (SELECT {ok} FROM {parent}{selection})) IS TRUE")
}

pub(super) fn candidate(
    q: &Query,
    catalog: &super::Keys,
    plan: super::Plan,
) -> Option<(&'static str, String)> {
    let outer = q.body.as_select()?;
    let mut basic = q.clone();
    basic.order_by = None;
    basic.limit_clause = None;
    simple(&basic, false)?;
    if q.to_string().to_lowercase().contains("__asql_") {
        return None;
    }
    let from = outer.from.first()?;
    let (physical, id) = super::source::table(&from.relation)?;
    let parent = name(id)?;
    let mut selection = super::strategy::Selection::default();
    let mut predicate = String::new();
    let mut limit = String::new();
    if outer.selection.is_some() || q.limit_clause.is_some() {
        if !from.joins.is_empty() {
            return None;
        }
        let unique_order = super::registry::ordered(q, &parent)?
            .iter()
            .any(|key| catalog.proves(physical, key));
        if let Some(e) = &outer.selection {
            let upper = pair(e, Op::LtEq);
            let (l, r) = pair(e, Op::Eq).or_else(|| pair(e, Op::GtEq)).or(upper)?;
            if upper.is_some() && q.limit_clause.is_some() {
                selection.page = true;
            }
            if column(l)?.0 != parent || !super::shared::param(r) {
                return None;
            }
            selection.observe(e, physical, catalog);
            predicate = format!(" WHERE {e}");
        }
        if let Some(clause) = &q.limit_clause {
            let sqlparser::ast::LimitClause::LimitOffset {
                limit: Some(n),
                offset: None,
                limit_by,
            } = clause
            else {
                return None;
            };
            if (!unique_order && !selection.page)
                || !limit_by.is_empty()
                || !super::shared::number(n)
            {
                return None;
            }
            selection.page = n.to_string().parse::<u64>().ok()? <= 100;
            if !unique_order && (!selection.page || plan == super::Plan::Global) {
                return None;
            }
            limit = format!(" LIMIT {n}");
        }
    }
    let mut projections = Vec::new();
    let mut queries = Vec::new();
    for p in &outer.projection {
        let SelectItem::ExprWithAlias { expr, alias } = p else {
            return None;
        };
        if let Some(s) = scalar(expr) {
            queries.push((projections.len(), s, alias));
        } else {
            column(expr)?;
        }
        projections.push(p.to_string());
    }
    if queries.len() < 2 {
        return None;
    }
    let mut source = from.relation.to_string();
    let kind = if from.joins.is_empty() {
        let mut measures = vec![];
        let (_, first, _) = queries[0];
        let child = first.body.as_select()?.from.first()?;

        let mut keys = None;
        for (i, sub, alias) in queries {
            simple(sub, false)?;
            let inner = sub.body.as_select()?;
            let src = inner.from.first()?;
            let map = bind(src, child)?;
            let pred = inner.selection.as_ref()?;
            let (eq, filter) = pair(pred, Op::And).map_or((pred, None), |(a, b)| (a, Some(b)));
            let alias_id = single(src)?;
            let (ik, ok) = correlation(eq, &alias_id, &parent)?;
            let key = (field(ik, &map)?, ok);
            if keys.get_or_insert_with(|| key.clone()) != &key {
                return None;
            }
            let (e, count) = super::measures::plain(one(sub)?, &map)?;
            let suffix = if let Some(f) = filter {
                let f = local(f, &map)?;
                let (year, n) = pair(&f, Op::Eq)?;
                if !matches!(year, Expr::Extract { .. }) || !super::shared::number(n) {
                    return None;
                }
                format!(" FILTER (WHERE {})", render_filter(&f, child, catalog))
            } else {
                String::new()
            };
            measures.push(format!("{e}{suffix} AS m{i}"));
            let field = format!("__asql_group.m{i}");
            let value = if count {
                format!("COALESCE({field}, 0)")
            } else {
                field
            };
            projections[i] = format!("{value} AS {alias}");
        }
        let (ref ik, ok) = keys?;
        // An ascending owner key may stream grouped children through a
        // merge join. In reverse order a full child sort can dominate.
        if selection.page {
            let sqlparser::ast::OrderByKind::Expressions(items) = &q.order_by.as_ref()?.kind else {
                return None;
            };
            let first = items.first()?;
            if column(&first.expr)? == column(ok)?
                && catalog.proves(physical, &column(ok)?.1)
                && !matches!(first.options.sort, Some(sqlparser::ast::OrderBySort::Desc))
                && first.options.nulls_first != Some(true)
                && !outer
                    .selection
                    .as_ref()
                    .is_some_and(|s| pair(s, Op::LtEq).is_some())
            {
                selection.page = false;
            }
        }
        // The raw compiler also serves callers that never ran Migration.
        // GROUP BY on citext can collapse two distinct text owner keys.
        if selection.lateral(plan) || catalog.unverified_text(child, ik)? {
            if selection.page && !limit.is_empty() {
                let order = q.order_by.as_ref()?;
                source=format!("(SELECT {alias_name}.* FROM {source}{predicate} {order}{limit}) AS {alias_name}",alias_name=id);
                predicate.clear();
                limit.clear();
            }
            source+=&format!(" LEFT JOIN LATERAL (SELECT {} FROM {child} WHERE {ik} = {ok}) AS __asql_group ON true",measures.join(", "));
            "lateral_measures"
        } else {
            // Only a proven, total parent order can reach this branch with
            // LIMIT. Reproduce the page inside the membership filter before grouping.
            let mut owners = predicate.clone();
            if !limit.is_empty() {
                owners.push_str(&format!(" {}{limit}", q.order_by.as_ref()?));
            }
            let eligible = selected_keys(ik, ok, &from.relation, &owners);
            source+=&format!(" LEFT JOIN (SELECT {ik} AS k, {} FROM {child} WHERE {eligible} GROUP BY {ik}) AS __asql_group ON __asql_group.k = {ok}",measures.join(", "));
            "grouped_measures"
        }
    } else {
        if queries.len() != from.joins.len() {
            return None;
        }
        let mut lookups = String::new();
        for ((i, sub, alias), join) in queries.into_iter().zip(&from.joins) {
            simple(sub, true)?;
            let inner = sub.body.as_select()?;
            let tables = scope(&inner.from[0])?;
            let (ik, ok) = tables
                .keys()
                .find_map(|k| correlation(inner.selection.as_ref()?, k, &parent))?;
            if tables.contains_key(&parent) {
                return None;
            }
            let group = one(sub)?;
            let GroupByExpr::Expressions(cols, mods) = &inner.group_by else {
                return None;
            };
            if !mods.is_empty() || cols.as_slice() != [group.clone()] {
                return None;
            }

            tables.get(&column(group)?.0)?;
            let order = sub.order_by.as_ref()?;
            let sqlparser::ast::OrderByKind::Expressions(items) = &order.kind else {
                return None;
            };
            let [score, tie] = items.as_slice() else {
                return None;
            };
            if tie.expr != *group || score.options.sort != Some(sqlparser::ast::OrderBySort::Desc) {
                return None;
            }
            if !tables
                .keys()
                .any(|a| measure(&score.expr, a) == Some(false))
            {
                return None;
            }
            let JoinOperator::Left(JoinConstraint::On(on)) = &join.join_operator else {
                return None;
            };
            let (lhs, rhs) = pair(on, Op::Eq)?;
            if scalar(lhs)? != sub {
                return None;
            }
            let TableFactor::Table {
                alias: Some(lookup),
                ..
            } = &join.relation
            else {
                return None;
            };
            if column(rhs)?.0 != name(&lookup.name)? {
                return None;
            }
            let rel = format!("__asql_top{i}");
            let eligible = selected_keys(ik, ok, &from.relation, "");
            source+=&format!(" LEFT JOIN (SELECT DISTINCT ON ({ik}) {ik} AS k, {group} AS winner FROM {} WHERE {eligible} GROUP BY {ik}, {group} ORDER BY {ik}, {score}, {tie}) AS {rel} ON {rel}.k = {ok}",inner.from[0]);
            lookups += &format!(" LEFT JOIN {} ON {rel}.winner = {rhs}", join.relation);
            projections[i] = format!("{rel}.winner AS {alias}");
        }
        source += &lookups;
        "ranked_groups"
    };
    let order = q
        .order_by
        .as_ref()
        .map(|o| format!(" {o}"))
        .unwrap_or_default();
    let result = format!(
        "SELECT {}\nFROM {source}{predicate}{order}{limit}",
        projections.join(",\n")
    );
    parse(&result)?;
    Some((kind, result))
}
