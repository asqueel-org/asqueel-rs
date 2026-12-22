//! Resolve names against the two SELECT scopes before lifting correlations.
use super::{pair, parse, peel};
use sqlparser::ast::{
    BinaryOperator as Op, Expr, Ident, JoinConstraint::On, JoinOperator, ObjectName, Query,
    SelectItem, SetExpr, TableFactor, TableWithJoins,
};
use std::collections::BTreeMap;

type Scope = BTreeMap<String, ObjectName>;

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

fn register(scope: &mut Scope, t: &TableFactor) -> Option<()> {
    let TableFactor::Table {
        name: table,
        alias: Some(alias),
        args: None,
        sample: None,
        ..
    } = t
    else {
        return None;
    };
    if !alias.columns.is_empty() || scope.insert(name(&alias.name)?, table.clone()).is_some() {
        return None;
    }
    Some(())
}
pub(super) fn scope(t: &TableWithJoins) -> Option<Scope> {
    let mut tables = Scope::new();
    register(&mut tables, &t.relation)?;
    for j in &t.joins {
        register(&mut tables, &j.relation)?;
        let (JoinOperator::Left(On(e)) | JoinOperator::Inner(On(e)) | JoinOperator::Join(On(e))) =
            &j.join_operator
        else {
            return None;
        };
        let (a, b) = pair(e, Op::Eq)?;
        tables.get(&column(a)?.0)?;
        tables.get(&column(b)?.0)?;
    }
    Some(tables)
}

#[derive(Default)]
struct Correlations {
    keys: Vec<(Expr, Expr)>,
    filters: Option<Expr>,
}

impl Correlations {
    fn collect(&mut self, e: &Expr, inner: &Scope, outer: &Scope) -> Option<()> {
        if let Some((a, b)) = pair(e, Op::And) {
            self.collect(a, inner, outer)?;
            return self.collect(b, inner, outer);
        }
        let Expr::BinaryOp { left, op, right } = peel(e) else {
            return None;
        };
        for (lhs, rhs) in [(left, right), (right, left)] {
            let Some((alias, key)) = column(lhs) else {
                continue;
            };
            let Some(table) = inner.get(&alias) else {
                continue;
            };
            if let Some((parent, other)) = column(rhs) {
                // Both operands must resolve to the very same physical column.
                // This deliberately excludes even apparently compatible FK types.
                if *op != Op::Eq || outer.get(&parent)? != table || key != other {
                    return None;
                }
                self.keys.push((peel(lhs).clone(), peel(rhs).clone()));
                return Some(());
            }
            if !matches!(peel(rhs), Expr::Value(_))
                || !matches!(
                    op,
                    Op::Eq | Op::Lt | Op::Gt | Op::LtEq | Op::GtEq | Op::NotEq
                )
            {
                return None;
            }
            self.filters = Some(match self.filters.take() {
                None => e.clone(),
                Some(prev) => Expr::BinaryOp {
                    left: Box::new(prev),
                    op: Op::And,
                    right: Box::new(e.clone()),
                },
            });
            return Some(());
        }
        None
    }
}

pub(super) fn rewrite_exists(q: &mut Query) -> Option<()> {
    if q.limit_clause.is_some()
        || q.fetch.is_some()
        || !q.locks.is_empty()
        || q.with.is_some()
        || q.to_string()
            .to_ascii_lowercase()
            .contains("__asql_history")
    {
        return None;
    }
    let SetExpr::Select(outer) = q.body.as_mut() else {
        return None;
    };
    if outer.from.len() != 1
        || outer.distinct.is_some()
        || outer.into.is_some()
        || outer.having.is_some()
        || outer.projection.iter().any(|p| {
            !matches!(
                p,
                SelectItem::ExprWithAlias { .. } | SelectItem::UnnamedExpr(_)
            )
        })
    {
        return None;
    }
    let parents = scope(&outer.from[0])?;
    let expr = outer.projection.iter_mut().find_map(|p| match p {
        SelectItem::ExprWithAlias { expr, .. }
            if matches!(peel(expr), Expr::Exists { negated: false, .. }) =>
        {
            Some(expr)
        }
        _ => None,
    })?;
    let Expr::Exists { subquery, .. } = peel(expr) else {
        return None;
    };
    let inner = subquery.body.as_select()?;
    let [SelectItem::UnnamedExpr(one) | SelectItem::ExprWithAlias { expr: one, .. }] =
        inner.projection.as_slice()
    else {
        return None;
    };
    if one.to_string() != "1" || inner.from.len() != 1 {
        return None;
    }
    // Equality with a reconstructed simple SELECT rejects every extra inner
    // clause, including OFFSET, LIMIT 0, aggregation, CTEs and row locks.
    let mut simple = parse("SELECT 1")?;
    let SetExpr::Select(h) = simple.body.as_mut() else {
        return None;
    };
    h.projection = inner.projection.clone();
    h.from = inner.from.clone();
    h.selection = inner.selection.clone();
    if simple.as_ref() != subquery.as_ref() {
        return None;
    }
    let children = scope(&inner.from[0])?;
    if children.keys().any(|a| parents.contains_key(a)) {
        return None;
    }
    let mut corr = Correlations::default();
    corr.collect(inner.selection.as_ref()?, &children, &parents)?;
    if corr.keys.is_empty() {
        return None;
    }
    // Only fixed tokens and generated ordinals enter the skeleton.
    let cols = (1..=corr.keys.len())
        .map(|i| format!("1 AS k{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut shell=parse(&format!("SELECT __asql_history.hit IS NOT NULL FROM base LEFT JOIN (SELECT DISTINCT {cols}, TRUE AS hit) AS __asql_history ON TRUE"))?;
    let SetExpr::Select(s) = shell.body.as_mut() else {
        return None;
    };
    let mut join = s.from.first_mut()?.joins.pop()?;
    let TableFactor::Derived {
        subquery: derived, ..
    } = &mut join.relation
    else {
        return None;
    };
    let SetExpr::Select(grouped) = derived.body.as_mut() else {
        return None;
    };
    grouped.from = inner.from.clone();
    grouped.selection = corr.filters;
    let mut predicate = None;
    for (i, (inside, outside)) in corr.keys.into_iter().enumerate() {
        let SelectItem::ExprWithAlias { expr: slot, alias } = &mut grouped.projection[i] else {
            return None;
        };
        *slot = inside;
        let eq = Expr::BinaryOp {
            left: Box::new(Expr::CompoundIdentifier(vec![
                Ident::new("__asql_history"),
                alias.clone(),
            ])),
            op: Op::Eq,
            right: Box::new(outside),
        };
        predicate = Some(match predicate {
            None => eq,
            Some(prev) => Expr::BinaryOp {
                left: Box::new(prev),
                op: Op::And,
                right: Box::new(eq),
            },
        });
    }
    join.join_operator = JoinOperator::Left(On(predicate?));
    let SelectItem::UnnamedExpr(flag) = s.projection.pop()? else {
        return None;
    };
    *expr = flag;
    outer.from[0].joins.push(join);
    Some(())
}
