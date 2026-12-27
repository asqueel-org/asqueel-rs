//! Per-SELECT registry for correlated, ordered row choices.
//! Physical key proofs belong to the caller, never to an identifier convention.
use super::{
    aggregates::{measure, simple},
    pair, parse, peel,
    projected::{column, name, scope},
};
use sqlparser::ast::*;
use std::collections::{HashMap, HashSet};

/// Single-column non-null, non-deferrable primary keys. Supply physical
/// PostgreSQL names (after case folding) and ordinary built-in equality/order.
type Physical = (String, String, String);
#[derive(Default)]
pub struct Keys {
    primary: HashSet<Physical>,
    dates: HashSet<Physical>,
    text: HashSet<Physical>,
}
impl Keys {
    pub fn insert(&mut self, schema: &str, table: &str, key: &str) {
        self.primary
            .insert((schema.into(), table.into(), key.into()));
    }
    pub fn insert_date(&mut self, schema: &str, table: &str, column: &str) {
        self.dates
            .insert((schema.into(), table.into(), column.into()));
    }
    pub(super) fn proves(&self, table: &ObjectName, key: &str) -> bool {
        Self::contains(&self.primary, table, key)
    }
    pub(super) fn date(&self, table: &ObjectName, key: &str) -> bool {
        Self::contains(&self.dates, table, key)
    }
    pub(super) fn unverified_text(&self, source: &TableWithJoins, key: &Expr) -> Option<bool> {
        let (alias, name) = column(key)?;
        Some(Self::contains(
            &self.text,
            scope(source)?.get(&alias)?,
            &name,
        ))
    }
    fn contains(set: &HashSet<Physical>, table: &ObjectName, key: &str) -> bool {
        let [schema, rel] = table.0.as_slice() else {
            return false;
        };
        let Some(s) = schema.as_ident().and_then(name) else {
            return false;
        };
        let Some(t) = rel.as_ident().and_then(name) else {
            return false;
        };
        set.contains(&(s, t, key.into()))
    }
}

fn select(q: &mut Query) -> Option<&mut Select> {
    let SetExpr::Select(s) = q.body.as_mut() else {
        return None;
    };
    Some(s)
}
fn field(alias: &Ident, id: &Ident) -> Expr {
    Expr::CompoundIdentifier(vec![alias.clone(), id.clone()])
}
fn ordered(q: &Query, alias: &str) -> Option<Vec<String>> {
    let order = q.order_by.as_ref()?;
    let OrderByKind::Expressions(items) = &order.kind else {
        return None;
    };
    if order.interpolate.is_some() {
        return None;
    }
    items
        .iter()
        .map(|i| {
            let (a, c) = column(&i.expr)?;
            (a == alias
                && i.with_fill.is_none()
                && !matches!(i.options.sort, Some(OrderBySort::Using(_))))
            .then_some(c)
        })
        .collect()
}
fn correlation(s: &Select, local: &str, parent: &str) -> Option<Expr> {
    let (a, b) = pair(s.selection.as_ref()?, BinaryOperator::Eq)?;
    (local != parent && column(a)?.0 == local && column(b)?.0 == parent).then(|| b.clone())
}

// The group key must break ties. Only simple, deterministic aggregate
// projections and a single equality path to the owner are admitted.
fn grouped(q: &Query, parent: &str, terms: &[String]) -> Option<()> {
    let s = q.body.as_select()?;
    let mut base = q.clone();
    select(&mut base)?.group_by = GroupByExpr::Expressions(vec![], vec![]);
    simple(&base, false)?;
    let source = s.from.first()?;
    let tables = scope(source)?;
    if tables.contains_key(parent) || source.joins.len() > 1 {
        return None;
    }
    let TableFactor::Table { alias: Some(a), .. } = &source.relation else {
        return None;
    };
    let root = name(&a.name)?;
    let owner = if let Some(j) = source.joins.first() {
        let TableFactor::Table { alias: Some(b), .. } = &j.relation else {
            return None;
        };
        name(&b.name)?
    } else {
        root.clone()
    };
    correlation(s, &owner, parent)?;
    let GroupByExpr::Expressions(groups, mods) = &s.group_by else {
        return None;
    };
    let [key] = groups.as_slice() else {
        return None;
    };
    if !mods.is_empty() || column(key)?.0 != root {
        return None;
    }
    let mut labels = HashSet::new();
    let mut tie = false;
    for item in &s.projection {
        let SelectItem::ExprWithAlias { expr, alias } = item else {
            return None;
        };
        let label = name(alias)?;
        if !labels.insert(label.clone()) {
            return None;
        }
        if expr == key {
            tie |= terms.contains(&label)
        } else {
            measure(expr, &root)?;
        }
    }
    (tie && terms.iter().all(|t| labels.contains(t))).then_some(())
}

struct Entry {
    alias: Ident,
    source: Box<Query>,
    outputs: HashMap<Expr, Ident>,
    lookup: Option<Join>,
}
impl Entry {
    fn expose(&mut self, expr: Expr) -> Option<Expr> {
        if let Some(id) = self.outputs.get(&expr) {
            return Some(field(&self.alias, id));
        }
        let id = Ident::new(format!("v{}", self.outputs.len()));
        self.outputs.insert(expr.clone(), id.clone());
        select(&mut self.source)?
            .projection
            .push(SelectItem::ExprWithAlias {
                expr,
                alias: id.clone(),
            });
        Some(field(&self.alias, &id))
    }
}
#[derive(Default)]
struct Registry {
    // Full structural key, including correlation, order, null placement and
    // LIMIT. The projection is a consumer, not part of row identity.
    by_source: HashMap<Box<Query>, usize>,
    entries: Vec<Entry>,
    hits: usize,
}
impl Registry {
    fn bind(
        &mut self,
        mut q: Box<Query>,
        parent: &str,
        dependency: Option<usize>,
        keys: &Keys,
    ) -> Option<Expr> {
        simple(&q, true)?;
        let s = select(&mut q)?;
        if !matches!(&s.group_by,GroupByExpr::Expressions(g,m) if g.is_empty()&&m.is_empty())
            || s.projection.len() != 1
        {
            return None;
        }
        let SelectItem::ExprWithAlias { expr, .. } = s.projection.pop()? else {
            return None;
        };
        let src = s.from.first_mut()?;
        let mut lookup = None;
        let local = match &src.relation {
            TableFactor::Table {
                alias: Some(a),
                name: table,
                ..
            } => {
                let local = name(&a.name)?;
                if !src.joins.is_empty() {
                    return None;
                }
                scope(src)?;
                let table = table.clone();
                if !ordered(&q, &local)?.iter().any(|k| keys.proves(&table, k)) {
                    return None;
                }
                let s = select(&mut q)?;
                let owner = correlation(s, &local, parent)?;
                if let Some(i) = dependency {
                    let bound = self.entries[i].expose(owner)?;
                    let (left, _) = pair(s.selection.as_ref()?, BinaryOperator::Eq)?;
                    s.selection = Some(Expr::BinaryOp {
                        left: Box::new(left.clone()),
                        op: BinaryOperator::Eq,
                        right: Box::new(bound),
                    });
                }
                local
            }
            TableFactor::Derived {
                lateral: false,
                subquery,
                alias: Some(a),
                ..
            } => {
                if dependency.is_some()
                    || !a.columns.is_empty()
                    || s.selection.is_some()
                    || src.joins.len() > 1
                {
                    return None;
                }
                let local = name(&a.name)?;
                if let Some(j) = src.joins.pop() {
                    let JoinOperator::Left(JoinConstraint::On(on)) = &j.join_operator else {
                        return None;
                    };
                    let TableFactor::Table {
                        name: t,
                        alias: Some(b),
                        args: None,
                        sample: None,
                        ..
                    } = &j.relation
                    else {
                        return None;
                    };
                    let (l, r) = pair(on, BinaryOperator::Eq)?;
                    let other = name(&b.name)?;
                    if !b.columns.is_empty()
                        || other == local
                        || other == parent
                        || column(l)?.0 != local
                        || column(r)?.0 != other
                        || column(&expr)?.0 != other
                        || !keys.proves(t, &column(r)?.1)
                    {
                        return None;
                    }
                    lookup = Some(j);
                }
                let inner = subquery.clone();
                grouped(&inner, parent, &ordered(&q, &local)?)?;
                local
            }
            _ => return None,
        };
        if local.starts_with("__asql_") || local == parent {
            return None;
        }
        let i = if let Some(&i) = self.by_source.get(&q) {
            self.hits += 1;
            i
        } else {
            let i = self.entries.len();
            self.by_source.insert(q.clone(), i);
            self.entries.push(Entry {
                alias: Ident::new(format!("__asql_pick{i}")),
                source: q,
                outputs: HashMap::new(),
                lookup: None,
            });
            i
        };
        if let Some(mut j) = lookup {
            // Resolve the unique lookup only for the chosen row. Allocate
            // an outer alias rather than leaking an inner name into scope.
            let entry = &mut self.entries[i];
            let JoinOperator::Left(JoinConstraint::On(on)) = &mut j.join_operator else {
                return None;
            };
            let (left, right) = pair(on, BinaryOperator::Eq)?;
            let id = Ident::new(format!("__asql_lookup{i}"));
            let TableFactor::Table {
                alias: Some(alias), ..
            } = &mut j.relation
            else {
                return None;
            };
            alias.name = id.clone();
            let rebind = |e: &Expr| {
                let Expr::CompoundIdentifier(ids) = peel(e) else {
                    return None;
                };
                Some(field(&id, ids.last()?))
            };
            *on = Expr::BinaryOp {
                left: Box::new(entry.expose(left.clone())?),
                op: BinaryOperator::Eq,
                right: Box::new(rebind(right)?),
            };
            if entry.lookup.as_ref().is_some_and(|existing| existing != &j) {
                return None;
            }
            entry.lookup = Some(j);
            return rebind(&expr);
        } else if let Expr::Subquery(inner) = peel(&expr) {
            return self.bind(inner.clone(), &local, Some(i), keys);
        } else if column(&expr)?.0 != local {
            return None;
        }
        self.entries[i].expose(expr)
    }
}

// A formula projected as a scalar and used as a lookup key represents one
// choice per owner. Keep its original correlation, grouping and null ordering.
fn formula_key(mut q: Query, keys: &Keys) -> Option<String> {
    let s = select(&mut q)?;
    let source = s.from.first_mut()?;
    if s.selection.is_some() || source.joins.len() != 1 {
        return None;
    }
    let mut lookup = source.joins.pop()?;
    let parent = scope(source)?.into_keys().next()?;
    let TableFactor::Table {
        name: target,
        alias: Some(a),
        args: None,
        sample: None,
        ..
    } = &lookup.relation
    else {
        return None;
    };
    let other = name(&a.name)?;
    if !a.columns.is_empty()
        || parent == other
        || [&parent, &other].iter().any(|n| n.starts_with("__asql_"))
    {
        return None;
    }
    let JoinOperator::Left(JoinConstraint::On(on)) = &mut lookup.join_operator else {
        return None;
    };
    let (left, right) = pair(on, BinaryOperator::Eq)?;
    let Expr::Subquery(choice) = left else {
        return None;
    };
    let (alias, key) = column(right)?;
    if alias != other || !keys.proves(target, &key) {
        return None;
    }
    simple(choice, true)?;
    let inner = choice.body.as_select()?;
    let [SelectItem::ExprWithAlias {
        expr: value,
        alias: result,
    }] = inner.projection.as_slice()
    else {
        return None;
    };
    let (root, _) = column(value)?;
    let order = choice.order_by.as_ref()?;
    let OrderByKind::Expressions(items) = &order.kind else {
        return None;
    };
    if order.interpolate.is_some() || items.last()?.expr != *value {
        return None;
    }
    for term in items {
        if term.with_fill.is_some() || matches!(term.options.sort, Some(OrderBySort::Using(_))) {
            return None;
        }
        if term.expr != *value {
            measure(&term.expr, &root)?;
        }
    }
    let mut base = choice.clone();
    base.order_by = None;
    base.limit_clause = None;
    grouped(&base, &parent, &[name(result)?])?;
    let mut template =
        parse("SELECT 1 FROM owner LEFT JOIN LATERAL (SELECT 1) AS __asql_key ON TRUE")?;
    let mut join = select(&mut template)?.from[0].joins.pop()?;
    let TableFactor::Derived {
        subquery,
        alias: Some(exposed),
        ..
    } = &mut join.relation
    else {
        return None;
    };
    *subquery = choice.clone();
    let reference = field(&exposed.name, result);
    let mut found = false;
    for item in &mut s.projection {
        let SelectItem::ExprWithAlias { expr, .. } = item else {
            return None;
        };
        if peel(expr) == left {
            *expr = reference.clone();
            found = true;
        } else {
            let table = column(expr)?.0;
            if table != parent && table != other {
                return None;
            }
        }
    }
    if !found {
        return None;
    }
    *on = Expr::BinaryOp {
        left: Box::new(reference),
        op: BinaryOperator::Eq,
        right: Box::new(right.clone()),
    };
    source.joins.extend([join, lookup]);
    Some(q.to_string())
}

pub(super) fn candidate(query: &Query, keys: &Keys) -> Option<String> {
    let mut q = query.clone();
    let order = q.order_by.take();
    let lookup = !q.body.as_select()?.from.first()?.joins.is_empty();
    let limit = if lookup { q.limit_clause.take() } else { None };
    if let Some(clause) = &limit {
        if !matches!(clause, LimitClause::LimitOffset { limit:Some(n), offset:None, limit_by }
            if limit_by.is_empty() && super::shared::number(n))
        {
            return None;
        }
    }
    simple(&q, false)?;
    q.order_by = order;
    q.limit_clause = limit;
    if lookup {
        if q.order_by.is_some() {
            let TableFactor::Table { alias: Some(a), .. } =
                &q.body.as_select()?.from.first()?.relation
            else {
                return None;
            };
            ordered(&q, &name(&a.name)?)?;
        }
        return formula_key(q, keys);
    }
    let s = q.body.as_select()?;
    let source = s.from.first()?;
    if !source.joins.is_empty() || s.selection.is_some() {
        return None;
    }
    let parent = scope(source)?.into_keys().next()?;
    if parent.starts_with("__asql_") {
        return None;
    }
    if let Some(o) = &q.order_by {
        let OrderByKind::Expressions(terms) = &o.kind else {
            return None;
        };
        for term in terms {
            if column(&term.expr)?.0 != parent {
                return None;
            }
        }
    }
    let s = select(&mut q)?;
    let mut registry = Registry::default();
    for item in &mut s.projection {
        let SelectItem::ExprWithAlias { expr, .. } = item else {
            return None;
        };
        if let Expr::Subquery(sub) = peel(expr) {
            *expr = registry.bind(sub.clone(), &parent, None, keys)?;
        } else if column(expr)?.0 != parent {
            return None;
        }
    }
    if registry.hits == 0 {
        return None;
    }
    let mut template = parse("SELECT 1 FROM owner LEFT JOIN LATERAL (SELECT 1) AS picked ON TRUE")?;
    let join = select(&mut template)?.from[0].joins.pop()?;
    for entry in registry.entries {
        let mut j = join.clone();
        let TableFactor::Derived {
            subquery,
            alias: Some(alias),
            ..
        } = &mut j.relation
        else {
            return None;
        };
        *subquery = entry.source;
        alias.name = entry.alias;
        s.from[0].joins.push(j);
        s.from[0].joins.extend(entry.lookup);
    }
    Some(q.to_string())
}

#[cfg(feature = "model")]
impl Keys {
    /// Build once per prepared model, never per query.
    pub fn from_model(model: &asqueel::raw::RawCompiler) -> Result<Self, asqueel::Error> {
        let mut keys = Self::default();
        for metadata in model.postgres_metadata()? {
            let (schema, table, key, dates) = metadata.columns;
            for name in metadata.text {
                keys.text.insert((schema.clone(), table.clone(), name));
            }
            if let Some(key) = key {
                keys.insert(&schema, &table, &key);
            }
            for date in dates {
                keys.insert_date(&schema, &table, &date);
            }
        }
        Ok(keys)
    }
}

#[cfg(test)]
mod key_tests {
    use super::Keys;

    #[test]
    fn text_correlation_keeps_the_original_equality() {
        let sql = "SELECT c.id AS id,
            (SELECT COUNT(*) AS n FROM app.invoices i WHERE i.cid = c.id) AS n,
            (SELECT SUM(i.total) AS total FROM app.invoices i WHERE i.cid = c.id) AS total
            FROM app.customers c ORDER BY c.id";
        let mut keys = Keys::default();
        assert_eq!(
            crate::inspect_with_keys(sql, &keys).unwrap()["rule"],
            "grouped_measures"
        );
        keys.text
            .insert(("app".into(), "invoices".into(), "cid".into()));
        let inspected = crate::inspect_with_keys(sql, &keys).unwrap();
        assert_eq!(inspected["rule"], "lateral_measures");
        assert!(!inspected["after"]["sql"]
            .as_str()
            .unwrap()
            .contains("GROUP BY"));
    }
}
