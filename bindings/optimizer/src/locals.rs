//! Share correlated measures and ranked lookups only when their bound
//! predicates agree. Placeholder names are not values, even on first fetch.
use super::{
    aggregates::{measure, simple},
    pair, peel,
    projected::{column, scope},
    shared::param,
};
use serde_json::{Map, Value};
use sqlparser::ast::*;
use BinaryOperator as Op;

#[derive(PartialEq)]
struct Source<'a> {
    table: &'a TableWithJoins,
    correlation: &'a Expr,
    field: &'a Expr,
}
struct Slot<'a> {
    identity: &'a str,
    filter: &'a Expr,
    measures: Vec<&'a Expr>,
    choices: Vec<&'a Query>,
}
struct Registry<'a> {
    parent: String,
    source: Option<Source<'a>>,
    slots: Vec<Slot<'a>>,
    constants: &'a Map<String, Value>,
    selective: bool,
    reused: bool,
}
impl<'a> Registry<'a> {
    fn bind(&mut self, expr: &'a Expr) -> Option<String> {
        let Expr::Subquery(q) = peel(expr) else {
            return None;
        };
        let ranked = q.limit_clause.is_some();
        simple(q, ranked)?;
        let s = q.body.as_select()?;
        let [SelectItem::ExprWithAlias { expr: value, .. }] = s.projection.as_slice() else {
            return None;
        };
        let table = s.from.first()?;
        if !table.joins.is_empty() {
            return None;
        }
        let local = scope(table)?.into_keys().next()?;
        let (corr, pred) = pair(s.selection.as_ref()?, Op::And)?;
        let (fk, pk) = pair(corr, Op::Eq)?;
        let (field, bound) = pair(pred, Op::GtEq)?;
        if local == self.parent
            || column(fk)?.0 != local
            || column(pk)?.0 != self.parent
            || column(field)?.0 != local
        {
            return None;
        }
        let Expr::Value(v) = bound else { return None };
        let sqlparser::ast::Value::Placeholder(name) = &v.value else {
            return None;
        };
        let identity = self.constants.get(name.strip_prefix(':')?)?.as_str()?;
        let src = Source {
            table,
            correlation: corr,
            field,
        };
        if self.source.as_ref().is_some_and(|prev| *prev != src) {
            return None;
        }
        self.source = Some(src);
        let idx = self
            .slots
            .iter()
            .position(|v| v.identity == identity)
            .unwrap_or_else(|| {
                self.slots.push(Slot {
                    identity,
                    filter: pred,
                    measures: vec![],
                    choices: vec![],
                });
                self.slots.len() - 1
            });
        let slot = &mut self.slots[idx];
        let label = if ranked {
            let GroupByExpr::Expressions(groups, mods) = &s.group_by else {
                return None;
            };
            if !mods.is_empty()
                || groups.as_slice() != std::slice::from_ref(value)
                || column(value)?.0 != local
            {
                return None;
            }
            let OrderByKind::Expressions(items) = &q.order_by.as_ref()?.kind else {
                return None;
            };
            let [score, tie] = items.as_slice() else {
                return None;
            };
            measure(&score.expr, &local)?;
            if tie.expr != *value
                || items.iter().any(|i| {
                    i.with_fill.is_some() || matches!(i.options.sort, Some(OrderBySort::Using(_)))
                })
            {
                return None;
            }
            // Compare all other clauses after validating the exact predicate.
            let mut shape = q.as_ref().clone();
            let SetExpr::Select(v) = shape.body.as_mut() else {
                return None;
            };
            v.selection = None;
            let pos = slot.choices.iter().position(|old| {
                let mut other = (**old).clone();
                if let SetExpr::Select(s) = other.body.as_mut() {
                    s.selection = None;
                }
                other == shape
            });
            let i = if let Some(i) = pos {
                self.reused = true;
                i
            } else {
                slot.choices.push(q);
                slot.choices.len() - 1
            };
            format!("k{idx}_{i}")
        } else {
            measure(value, &local)?;
            let i = if let Some(i) = slot.measures.iter().position(|v| *v == value) {
                self.reused = true;
                i
            } else {
                slot.measures.push(value);
                slot.measures.len() - 1
            };
            format!("m{idx}_{i}")
        };
        let group = if self.selective { idx } else { 0 };
        Some(format!("__asql_local{group}.{label}"))
    }

    fn emit(&self) -> Option<String> {
        let src = self.source.as_ref()?;
        if !self.reused {
            return None;
        }
        let mut joins = String::new();
        let mut fields = Vec::new();
        for (i, slot) in self.slots.iter().enumerate() {
            for (n, m) in slot.measures.iter().enumerate() {
                fields.push(if self.selective {
                    format!("{m} AS m{i}_{n}")
                } else {
                    format!("{m} FILTER (WHERE {}) AS m{i}_{n}", slot.filter)
                });
            }
            for (n, q) in slot.choices.iter().enumerate() {
                fields.push(format!("({q}) AS k{i}_{n}"));
            }
            if self.selective || i + 1 == self.slots.len() {
                let group = if self.selective { i } else { 0 };
                let mut source = String::new();
                if self.selective && !slot.measures.is_empty()
                    || !self.selective && self.slots.iter().any(|s| !s.measures.is_empty())
                {
                    source = format!(" FROM {} WHERE {}", src.table, src.correlation);
                    if self.selective {
                        source += &format!(" AND {}", slot.filter);
                    }
                }
                // Do not let pull-up duplicate the winner in a subsequent ON.
                joins+=&format!(" LEFT JOIN LATERAL (SELECT {}{source} OFFSET 0) AS __asql_local{group} ON true",fields.join(", "));
                fields.clear();
            }
        }
        Some(joins)
    }
}

pub(super) fn candidate(q: &Query, constants: &Map<String, Value>) -> Option<String> {
    let s = q.body.as_select()?;
    let mut skeleton = q.clone();
    skeleton.order_by = None;
    simple(&skeleton, false)?;
    if q.to_string().to_lowercase().contains("__asql_") {
        return None;
    }
    let mut base = s.from.first()?.clone();
    let joins = std::mem::take(&mut base.joins);
    let parent = scope(&base)?.into_keys().next()?;
    let mut labels = vec![parent.clone()];
    for j in &joins {
        let TableFactor::Table {
            alias: Some(a),
            args: None,
            ..
        } = &j.relation
        else {
            return None;
        };
        labels.push(super::projected::name(&a.name)?);
    }
    let mut registry = Registry {
        parent: parent.clone(),
        source: None,
        slots: vec![],
        constants,
        selective: s.selection.is_some(),
        reused: false,
    };
    let mut columns = vec![];
    for item in &s.projection {
        let SelectItem::ExprWithAlias { expr, alias } = item else {
            return None;
        };
        if column(expr).is_some_and(|(t, _)| labels.contains(&t)) {
            columns.push(item.to_string());
        } else {
            columns.push(format!("{} AS {alias}", registry.bind(expr)?));
        }
    }
    let mut lookups = String::new();
    for (j, label) in s.from.first()?.joins.iter().zip(&labels[1..]) {
        let JoinOperator::Left(JoinConstraint::On(on)) = &j.join_operator else {
            return None;
        };
        let (left, right) = pair(on, Op::Eq)?;
        if column(right)?.0 != *label {
            return None;
        }
        lookups += &format!(
            " LEFT JOIN {} ON {} = {right}",
            j.relation,
            registry.bind(left)?
        );
    }
    let mut sql = format!(
        "SELECT {} FROM {base} {}{lookups}",
        columns.join(", "),
        registry.emit()?
    );
    if let Some(pred) = &s.selection {
        let (k, bound) = pair(pred, Op::Eq)?;
        if column(k)?.0 != parent || !param(bound) {
            return None;
        }
        sql += &format!(" WHERE {pred}");
    }
    if let Some(order) = &q.order_by {
        let OrderByKind::Expressions(items) = &order.kind else {
            return None;
        };
        for term in items {
            if column(&term.expr)?.0 != parent {
                return None;
            }
        }
        sql += &format!(" {order}");
    }
    Some(sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_proven_constants_share_a_slot() {
        let sql="SELECT p.id AS id,(SELECT COUNT(*) AS n FROM child c WHERE c.pid=p.id AND c.v>=:a) AS x,(SELECT COUNT(*) AS n FROM child c WHERE c.pid=p.id AND c.v>=:b) AS y FROM parent p ORDER BY p.id";
        let q = super::super::parse(sql).unwrap();
        let same = serde_json::json!({"a":"a","b":"a"});
        let slots = same.as_object().unwrap();
        let plan = candidate(&q, slots).unwrap();
        assert_eq!(plan.matches("COUNT(*)").count(), 1);
        assert!(super::super::parse(&plan).is_some());
        for distinct in [
            serde_json::json!({"a":"a","b":"b"}),
            serde_json::json!({"a":"a"}),
            serde_json::json!({}),
        ] {
            assert!(candidate(&q, distinct.as_object().unwrap()).is_none());
        }
        let other = super::super::parse(&sql.replace("c.v>=:b", "c.other>=:b")).unwrap();
        assert!(candidate(&other, slots).is_none());
    }
}
