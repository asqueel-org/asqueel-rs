//! _virtual_many_condition and _many_base_relation, in declaration scope.
use super::super::{legacy::FieldReferences, subqueries::SubqueryDefinition, SelectContext};
use crate::sql_parameters::parameter_matches;
use crate::{relations::VirtualRelation, Error, TableModel};
use std::collections::{BTreeMap, HashSet};

impl<'a> SelectContext<'a> {
    pub(super) fn virtual_condition(
        &mut self,
        relation: &VirtualRelation,
        owner: &'a TableModel,
        base: usize,
        active: &super::super::Active<'a>,
    ) -> Result<Option<String>, Error> {
        let Some(condition) = relation.condition.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let referenced: HashSet<_> = parameter_matches(condition, self.table.dialect, None)
            .map(|r| &condition[r.start + 1..r.end])
            .collect();
        let values: indexmap::IndexMap<_, _> = relation
            .variables
            .iter()
            .filter(|(key, _)| referenced.contains(key.as_str()))
            .cloned()
            .collect();
        self.bindings.check_sql(&[Some(condition)])?;
        if values.is_empty() {
            return Ok(Some(self.bindings.substitute(condition)));
        }
        let bindings = self.bindings.child(&values, "v")?;
        let sql = bindings.substitute(condition);
        // Keep generated slots in the child predicate. The expression belongs
        // to the owner, and its rendered SQL must not become Parol input.
        for (key, value) in values {
            let expression = value
                .as_str()
                .ok_or_else(|| Error::Relation(format!("{key} requires a source expression")))?;
            self.bindings.check_sql(&[Some(expression)])?;
            let mut active = active.clone();
            let slot = format!("@{}.{}", relation.name, key);
            if !active.insert((owner.fullname.as_str(), slot.clone())) {
                return Err(Error::Relation(format!(
                    "Cyclic virtual relation expression: {}.{slot}",
                    owner.fullname
                )));
            }
            let mut calls = BTreeMap::new();
            let clause = crate::asql_grammar::parse(expression, "where")?;
            let expression =
                self.lower_expression(expression, &clause, owner, &mut calls, None, &[])?;
            super::syntax::trace("virtual_input", &clause.children, calls.len(), 0);
            self.current
                .record_parameters(&expression, self.table.dialect);
            let mut refs = FieldReferences::default().raw(self.table.raw_sql);
            let expression = refs.discover(&expression);
            super::super::macros::check(&expression)?;
            refs.resolve(|field| match calls.get(field) {
                Some(call) => self.scalar_sql(call, owner, base, &active),
                None => self.resolve_from(field, owner, base, active.clone()),
            })?;
            let expression = self
                .bindings
                .substitute(&refs.substitute(&expression, false)?);
            let bound = bindings.scope().names[&key].clone();
            bindings.bind_owner_expression(bound, expression);
        }
        Ok(Some(sql))
    }

    pub(super) fn many_source(
        &mut self,
        path: &str,
        mut owner: &'a TableModel,
        mut base: usize,
        active: &super::super::Active<'a>,
    ) -> Result<(&'a TableModel, usize, SubqueryDefinition), Error> {
        let mut path = path;
        let mut visited = HashSet::new();
        let mut conditions = Vec::new();
        let mut declaration = None;
        let mut source = SubqueryDefinition::default();
        source.table = loop {
            let mut segments: Vec<&str> = path.split('.').collect();
            let last = segments.pop().unwrap();
            (base, owner) = self.find_relation_alias(&segments, owner, base)?;
            declaration.get_or_insert((owner, base));
            let name = last.trim_start_matches('@');
            if self.table.relations.contains(&owner.fullname, name) {
                let edge = self.table.relations.lookup(&owner.fullname, name)?;
                if edge.switches_store {
                    return Err(Error::UnsupportedFeature(format!(
                        "@{name}: SQL joins cannot switch database stores"
                    )));
                }
                if !edge.many {
                    return Err(Error::UnsupportedFeature(
                        "aggregate requires a relation towards many".into(),
                    ));
                }
                if let Some(key) = edge.custom_condition {
                    return Err(Error::UnsupportedFeature(format!(
                        "@{name}: aggregate on a relation with {key}= is not available in this release"
                    )));
                }
                let remote = edge.target.keys();
                let local = edge.origin.keys();
                if remote.len() != local.len() {
                    return Err(Error::Relation("Relation key length mismatch".into()));
                }
                let where_sql = remote
                    .iter()
                    .zip(local)
                    .map(|(r, l)| {
                        if edge.insensitive {
                            format!("lower(${r})=lower(#THIS.{l})")
                        } else {
                            format!("${r}=#THIS.{l}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" AND ");
                if conditions.is_empty() {
                    source.correlation = where_sql;
                    break edge.target.table.clone();
                }
                conditions.push((where_sql, owner, base));
                break edge.target.table.clone();
            }
            let relation = owner.virtual_relations.get(name).ok_or_else(|| {
                Error::Relation(format!("Unknown relation {}.{last}", owner.fullname))
            })?;
            let key = format!("{}.{name}", owner.fullname);
            if !visited.insert(key.clone()) {
                return Err(Error::Relation(format!("Cyclic virtual relation: {key}")));
            }
            if relation.recursive {
                let (table, sql) = self.recursive_condition(relation, owner, base, active)?;
                if conditions.is_empty() {
                    source.correlation = sql;
                } else {
                    conditions.push((sql, owner, base));
                }
                break table;
            }
            if visited.len() > 1
                && relation
                    .limit
                    .as_ref()
                    .and_then(|n| n.as_u64())
                    .is_some_and(|n| n > 1)
            {
                return Err(Error::UnsupportedFeature(
                    "Cannot flatten a virtual relation over a limited collection".into(),
                ));
            }
            if relation.query.is_some() {
                return Err(Error::UnsupportedFeature(
                    "Cannot flatten a projected relation".into(),
                ));
            }
            if source.order.is_none() {
                source.order = relation.order.clone();
            }
            for (key, value, slot) in [
                ("limit", &relation.limit, &mut source.limit),
                ("offset", &relation.offset, &mut source.offset),
            ] {
                if let Some(value) = value.as_ref().filter(|v| !v.is_null()) {
                    let n = value.as_u64().ok_or_else(|| {
                        Error::Relation(format!("{key} requires a nonnegative integer"))
                    })?;
                    if slot.replace(n).is_some() {
                        return Err(Error::UnsupportedFeature(format!("nested {key}")));
                    }
                }
            }
            if relation.ask {
                return Err(Error::UnsupportedFeature(
                    "Virtual aggregates with ask are not supported".into(),
                ));
            }
            if relation.table.is_some() {
                if relation
                    .condition
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    return Err(Error::Relation(
                        "virtualRelation: table requires a nonempty condition".into(),
                    ));
                }
            } else if relation.relation.is_none() {
                return Err(Error::UnsupportedFeature(
                    "Virtual aggregates require a base relation or table".into(),
                ));
            }
            if let Some(sql) = self.virtual_condition(relation, owner, base, active)? {
                conditions.push((sql, owner, base));
            }
            if let Some(table) = &relation.table {
                if self.table.relation_target(table)?.remote_store {
                    return Err(Error::UnsupportedFeature(format!(
                        "@{name}: SQL joins cannot switch database stores"
                    )));
                }
                break table.clone();
            }
            path = relation.relation.as_deref().unwrap();
        };
        let (declaring, alias) = declaration.expect("a collection has a source");
        if alias != base {
            source.declaration = Some((declaring.fullname.clone(), alias));
        }
        for (sql, model, index) in conditions.into_iter().rev() {
            if !source.correlation.is_empty() {
                source.correlation.push_str(" AND ");
            }
            source.correlation.push('(');
            let start = source.correlation.len();
            source.correlation.push_str(&sql);
            if index != base && sql.contains("#THIS.") {
                source.scopes.push(super::super::subqueries::OwnerScope {
                    span: start..source.correlation.len(),
                    table: model.fullname.clone(),
                    alias: index,
                });
            }
            source.correlation.push(')');
        }
        Ok((owner, base, source))
    }
}

impl<'a> SelectContext<'a> {
    /// Select rows per owner first. Predicates, measures and independent ordering
    /// on the resulting collection must run outside that LIMIT.
    pub(super) fn slice(
        &mut self,
        owner: &'a TableModel,
        base: usize,
        def: &mut SubqueryDefinition,
        active: &super::super::Active<'a>,
        usage: usize,
    ) -> Result<(), Error> {
        if def.limit.is_none() && def.offset.is_none() {
            return Ok(());
        }
        let target = self.table.relation_target(&def.table)?;
        // The smallest limit bounds the rows of one owner.
        let used = &mut self.current.many[usage].limit_per_owner;
        *used = (*used).into_iter().chain(def.limit).min();
        // An inline filter supplies its own order or inherits a sliced one.
        let order = match def.selected_order.take() {
            Some(order) => order,
            None => super::choice::Choice::default().sort(
                &super::choice::fallback_order(def.order.as_deref())?,
                &super::choice::keys(target)?,
                false,
            ),
        };
        // An inline limit on a bounded relation reads the bounded rows.
        let source = def.source_sql.take();
        let step = if source.is_some() { "rows" } else { "slice" };
        let prefix = format!("{}{base}_{step}", self.alias_prefix);
        let mut child = SelectContext::new(
            self.table,
            target,
            prefix.clone(),
            self.snapshot,
            self.bindings.child(&Default::default(), "s")?,
        );
        child.kind = super::super::Kind::Child;
        child.inherited = active.clone();
        child.source_sql = source;
        self.correlate(
            &mut child,
            &def.correlation,
            (owner, base),
            &def.scopes,
            active,
        )?;
        let mut options = crate::query::SelectOptions {
            limit: def.limit.take(),
            offset: def.offset.take(),
            ..Default::default()
        };
        options.policies.include_deleted = true;
        options.policies.include_draft = true;
        options.policies.ignore_partition = true;
        child.physical_rows = true;
        child.bound_order = Some(order.clone());
        let compiled = child.compile("1", Some(&def.correlation), Some(&order.sql), options)?;
        if let Some(n) = compiled.plan.dependencies.limit {
            let keyed = self.keyed_source(&child, &compiled).map(|pair| {
                super::super::shared_sources::slice(pair, &prefix, &compiled.ordering, n)
            });
            self.sources.keyed(&compiled.plan.sql, keyed);
        }
        let plan = compiled.plan;
        self.current.children.push(plan.dependencies);
        def.source_sql = Some(plan.sql);
        self.environment_keys.extend(plan.environment_keys);
        def.correlation = "1=1".into();
        def.scopes.clear();
        def.order = Some(order.sql.clone());
        def.selected_order = Some(order);
        Ok(())
    }
}
