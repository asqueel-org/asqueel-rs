use super::super::{Active, Kind, SelectContext, TableModel, DERIVED_FROM};
use super::choice;
use crate::asql_grammar::{self, fragment, parts, Kind as Syntax, Node};
use crate::{composition::Derived, query::SelectOptions, relations::VirtualRelation, Error};

/// Keep the group expressions and their projected positions on the same
/// Parol trees that are lowered to SQL. Alias spelling is not part of a key.
pub(in crate::select) struct ProjectedGroup {
    pub(in crate::select) clause: Node,
    keys: Vec<String>,
    slots: Vec<usize>,
}

impl ProjectedGroup {
    fn new(source: &str) -> Result<Box<Self>, Error> {
        let clause = asql_grammar::parse(source, "group_by")?;
        let keys = parts(&clause.children)
            .map(|part| fragment(source, part).to_owned())
            .collect();
        Ok(Box::new(Self {
            clause,
            keys,
            slots: Vec::new(),
        }))
    }

    pub(super) fn bind(&mut self, source: &str, columns: &Node) -> Result<(), Error> {
        let mut fields = std::collections::BTreeMap::new();
        for (index, term) in parts(&columns.children).enumerate() {
            let [projection] = term else {
                return Err(Error::Expression(fragment(source, term).into()));
            };
            let expression = match projection.children.as_slice() {
                [expr @ .., keyword, _] if keyword.kind == Syntax::Alias => expr,
                nodes => nodes,
            };
            let text = fragment(source, expression);
            let aggregate = matches!(expression,[op,group] if group.kind==Syntax::Group
                && !group.children.is_empty()
                && ["SUM","COUNT","AVG","MIN","MAX"].iter().any(|name|op.text(source).eq_ignore_ascii_case(name)));
            if !aggregate && !self.keys.iter().any(|key| key == text) {
                return Err(Error::Relation(format!(
                    "Group projection must be a group key or aggregate: {text}"
                )));
            }
            fields.insert(text, index);
        }
        self.slots = self
            .keys
            .iter()
            .map(|key| {
                fields.get(key.as_str()).copied().ok_or_else(|| {
                    Error::Relation("Project every group_by key in the relation query".into())
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(())
    }
}

pub(super) struct Consumer<'s> {
    pub projection: Option<&'s super::RetainedProjection>,
    pub scalar: Option<&'s super::Scalar>,
    pub columns: &'s str,
    pub spec: Option<&'s choice::Choice>,
    /// The inline filter of an aggregate.
    pub filter: Option<&'s choice::Choice>,
    pub predicate: Option<&'s str>,
    pub exists: bool,
    pub mode: Option<super::RowMode>,
    pub order: Option<&'s str>,
    pub retained_order: Option<&'s super::SelectedOrder>,
}

fn both(condition: Option<String>, predicate: &str) -> Option<String> {
    match condition {
        condition if predicate.is_empty() => condition,
        Some(c) => Some(format!("({c}) AND ({predicate})")),
        None => Some(predicate.to_owned()),
    }
}

impl<'a> SelectContext<'a> {
    pub(super) fn many_owner<'s>(
        &mut self,
        model: &'a TableModel,
        alias: usize,
        path: &'s str,
    ) -> Result<(&'a TableModel, usize, &'s str), Error> {
        if let Kind::Derived(d) = self.kind {
            if alias == 0 {
                if let Some((head, tail)) = path.split_once('.') {
                    let (target, index) = self.projected_join(d, &head[1..])?;
                    return Ok((target, index, tail));
                }
                if model.physical_keys.is_empty()
                    || model
                        .physical_keys
                        .iter()
                        .any(|key| d.root_field(model, key).is_err())
                {
                    return Err(Error::UnsupportedFeature("Expose the original primary key in every branch or use the relation in the base query".into()));
                }
            }
        }
        Ok((model, alias, path))
    }
    pub(super) fn query_relation(
        &mut self,
        model: &'a TableModel,
        alias: usize,
        path: &str,
    ) -> Result<Option<(&'a TableModel, usize, &'a VirtualRelation)>, Error> {
        let mut steps = path.split('.').collect::<Vec<_>>();
        let name = steps.pop().unwrap().trim_start_matches('@');
        let (base, owner) = self.find_relation_alias(&steps, model, alias).map_err(|error|match error{
            Error::ManyRelation(edge)=>Error::UnsupportedFeature(format!("{path}: a path through the many relation @{edge} is not available in this release")),
            other=>other
        })?;
        // Resolve an authored edge here. Only a missing edge inside the
        // definition of a virtual relation needs the qualified model error.
        let relation = owner.virtual_relations.get(name);
        if relation.is_none() && !self.table.relations.contains(&owner.fullname, name) {
            return Err(Error::Relation(format!("Relation @{name} not found")));
        }
        Ok(relation
            .filter(|r| r.query.is_some())
            .map(|r| (owner, base, r)))
    }

    pub(super) fn projected_read(
        &mut self,
        owner: &'a TableModel,
        base: usize,
        rel: &VirtualRelation,
        read: Consumer<'_>,
        active: &Active<'a>,
        usage: usize,
    ) -> Result<String, Error> {
        let invalid = || Error::Relation("Invalid virtual relation query".into());
        if let Some(
            super::RetainedProjection::Scalar(child) | super::RetainedProjection::Implicit(child),
        ) = read.projection
        {
            if read.spec.is_some()
                && child.nodes.first().is_some_and(|node| {
                    matches!(
                        node.kind,
                        crate::asql_grammar::Kind::Choice | crate::asql_grammar::Kind::Scalar
                    )
                })
            {
                return Err(Error::UnsupportedFeature(
                    "Navigate query results through a projected key".into(),
                ));
            }
        }
        let query = rel
            .query
            .as_ref()
            .and_then(|q| q.as_object())
            .ok_or_else(invalid)?;
        if rel.ask
            || rel.offset.is_some()
            || query.iter().any(|(k, v)| {
                !matches!(
                    k.as_str(),
                    "table" | "columns" | "where" | "group_by" | "having"
                ) || v.as_str().is_none_or(|s| s.trim().is_empty())
            })
        {
            return Err(invalid());
        }
        let get = |key: &str| query.get(key).and_then(|v| v.as_str());
        let mut inner_rel = rel.clone();
        inner_rel.condition = get("where").map(str::to_owned);
        let extra = self.virtual_condition(&inner_rel, owner, base, active)?;
        // Only the physical join belongs to the last hop. The projected
        // condition and the consumer still refer to the declaring row.
        let (join, table, filter, scopes) = if let Some(path) = &rel.relation {
            if get("table").is_some() {
                return Err(invalid());
            }
            let (join_owner, join_base, mut source) =
                self.many_source(path, owner, base, active)?;
            if source.limit.is_some() || source.offset.is_some() {
                return Err(invalid());
            }
            if let Some(extra) = extra {
                source.declaration = (join_base != base).then(|| (owner.fullname.clone(), base));
                source.and_condition(&extra);
            }
            (
                (join_owner, join_base),
                source.table,
                source.correlation,
                source.scopes,
            )
        } else {
            (
                (owner, base),
                get("table").ok_or_else(invalid)?.to_owned(),
                extra.ok_or_else(invalid)?,
                Vec::new(),
            )
        };
        let target = self.table.relation_target(&table)?;
        if rel.relation.is_none() && target.remote_store {
            return Err(Error::UnsupportedFeature(
                "SQL joins cannot switch database stores".into(),
            ));
        }
        let prefix = format!("{}{base}_q", self.alias_prefix);
        let mut child = SelectContext::new(
            self.table,
            target,
            prefix.clone(),
            self.snapshot,
            self.bindings.child(&Default::default(), "s")?,
        );
        child.kind = Kind::Child;
        child.inherited = active.clone();
        self.correlate(&mut child, &filter, join, &scopes, active)?;
        let group = get("group_by");
        if group.is_none() && get("having").is_some() {
            return Err(invalid());
        }
        child.projected_group = group.map(ProjectedGroup::new).transpose()?;
        let columns = get("columns").ok_or_else(invalid)?;
        let mut opts = SelectOptions {
            composition: true,
            group_by: group.map(str::to_owned),
            having: get("having").map(str::to_owned),
            ..Default::default()
        };
        opts.policies.include_deleted = true;
        opts.policies.include_draft = true;
        opts.policies.ignore_partition = true;
        let compiled = child.compile(columns, Some(&filter), None, opts)?;
        let mut keyed = self.keyed_source(&child, &compiled);
        let inner = compiled.plan;
        let derived = Derived::from_child(self.table, target, &inner)?;
        let limit = rel.limit.as_ref().and_then(|v| v.as_u64());
        self.current.many[usage].limit_per_owner = limit;
        let labels = if let Some(group) = child.projected_group {
            group
                .slots
                .into_iter()
                .map(|index| {
                    inner
                        .columns
                        .get(index)
                        .map(|column| column.name.clone())
                        .ok_or_else(invalid)
                })
                .collect::<Result<Vec<_>, Error>>()?
        } else if limit.is_some()
            || read.spec.is_some()
            || read
                .filter
                .is_some_and(|f| f.limit.is_some() || !f.order.is_empty())
        {
            // Wildcards and bundles expand into multiple output columns. Use
            // physical origins, not positions in the authored column list.
            let missing = || {
                Error::Relation(
                    "Project the primary key or use group_by in the relation query".into(),
                )
            };
            choice::keys(target)
                .map_err(|_| missing())?
                .iter()
                .map(|key| {
                    derived
                        .root_label(target, key)
                        .map(str::to_owned)
                        .ok_or_else(missing)
                })
                .collect::<Result<Vec<_>, Error>>()?
        } else {
            Vec::new()
        };
        if read.spec.is_some() {
            if let Some(field) = read.columns.strip_prefix('$') {
                if !derived.exposes(field) {
                    return Err(Error::Composition(format!(
                        "Column {field} is not exposed by the relation query"
                    )));
                }
            }
        }
        // Keep the original positions for unbounded collections. A selector
        // or a slice instead needs the relocated terms and key tie breakers.
        let declared = rel
            .order
            .as_deref()
            .map(|sql| choice::parsed_order(sql, "ASC"))
            .transpose()?;
        let fallback = declared
            .as_ref()
            .map_or(&[][..], |(terms, _)| terms.as_slice());
        let base_order = choice::Choice::default().sort(fallback, &labels, false);
        let mut condition = self.virtual_condition(rel, owner, base, active)?;
        let mut source = inner.sql;
        self.environment_keys.extend(inner.environment_keys);
        let mut outer = SelectContext::new(
            self.table,
            target,
            format!("{prefix}_d"),
            self.snapshot,
            self.bindings.clone(),
        );
        outer.kind = Kind::Derived(&derived);
        outer.inherited = active.clone();
        // The order that the retained rows keep for a row collection.
        let mut kept = limit.is_some().then(|| base_order.clone());
        let mut slices = Vec::new();
        // A single named row uses the caller's criteria on the projected
        // candidates. A collection limit applies before a later selector.
        if limit.is_some() && !(limit == Some(1) && read.spec.is_some()) {
            slices.push(("r", base_order.clone(), condition.take(), limit));
        }
        if let Some(filter) = read.filter {
            condition = both(condition, &filter.condition);
            if filter.limit.is_some() || !filter.order.is_empty() {
                // One retained row is the row that a field would read. More
                // rows follow the tie breakers of a named limited relation.
                let selected = if filter.order.is_empty() && limit.is_some() {
                    base_order.clone()
                } else {
                    filter.sort(fallback, &labels, filter.limit == Some(1))
                };
                if filter.limit.is_some() {
                    slices.push(("f", selected.clone(), condition.take(), filter.limit));
                    let used = &mut self.current.many[usage].limit_per_owner;
                    *used = (*used).into_iter().chain(filter.limit).min();
                }
                kept = Some(selected);
            }
        }
        for (step, order, condition, bound) in slices {
            if let Some(c) = &condition {
                self.correlate(&mut outer, c, (owner, base), &[], active)?;
            }
            outer.bound_order = Some(order.clone());
            let selected = outer.compile(
                "*",
                condition.as_deref(),
                Some(&order.sql),
                SelectOptions {
                    limit: bound,
                    composition: true,
                    ..Default::default()
                },
            )?;
            keyed = keyed.and_then(|pair| {
                if selected.has_joins || !selected.filter.is_empty() {
                    return None;
                }
                Some(super::super::shared_sources::slice(
                    pair,
                    &outer.alias_prefix,
                    &selected.ordering,
                    bound?,
                ))
            });
            let selected = selected.plan;
            source = selected.sql.replace(DERIVED_FROM, &format!("({source})"));
            self.environment_keys.extend(selected.environment_keys);
            outer = SelectContext::new(
                self.table,
                target,
                format!("{prefix}_{step}"),
                self.snapshot,
                self.bindings.clone(),
            );
            outer.kind = Kind::Derived(&derived);
            outer.inherited = active.clone();
        }
        // An inline order that no limit has used.
        let unread = read
            .filter
            .filter(|f| f.limit.is_none() && !f.order.is_empty())
            .and(kept.clone());
        let inactive_order = self.inactive_order(unread.as_ref(), read.order, read.mode.is_some());
        let order = if let Some(spec) = read.spec {
            // Without a new order keep the entire slice order, including
            // the direction of generated key tie breakers.
            let selected = if spec.order.is_empty() && limit.is_some_and(|n| n > 1) {
                base_order.clone()
            } else {
                spec.sort(fallback, &labels, true)
            };
            outer.bound_order = Some(selected.clone());
            Some(selected.sql)
        } else if read.mode.is_some() {
            outer.bound_order = read.retained_order.cloned();
            read.order.map(str::to_owned).or_else(|| {
                if let Some(order) = kept {
                    outer.bound_order = Some(order.clone());
                    Some(order.sql)
                } else {
                    let (_, clause) = declared?;
                    let sql = rel.order.clone()?;
                    outer.bound_order = Some(super::SelectedOrder {
                        sql: sql.clone(),
                        collection: Some(std::sync::Arc::new(clause)),
                        ..Default::default()
                    });
                    Some(sql)
                }
            })
        } else {
            let unread = unread.filter(|_| read.order.is_none());
            outer.bound_order = read.retained_order.cloned().or(unread);
            None
        };
        let predicate = read
            .predicate
            .or_else(|| read.spec.map(|s| s.condition.as_str()))
            .filter(|v| !v.is_empty());
        condition = both(condition, predicate.unwrap_or_default());
        if let Some(c) = &condition {
            if let Some(call) = read.scalar {
                call.retain_condition(&mut outer, c)?;
            }
            self.correlate(&mut outer, c, (owner, base), &[], active)?;
        }
        outer.collection = read.mode.is_some();
        outer.ordered_text = matches!(read.mode, Some(super::RowMode::Join));
        outer.bound_projection = read.projection.cloned();
        let result = outer.compile(
            read.columns,
            condition.as_deref(),
            order.as_deref(),
            SelectOptions {
                limit: read.spec.map(|_| 1),
                composition: true,
                inactive_order,
                ..Default::default()
            },
        )?;
        super::check_separator(read.mode, &result.plan.columns)?;
        self.value_type = super::value_dtype(read.mode, read.exists, &result.plan.columns);
        if let (Some(call), Some(spec), [leaf]) =
            (read.scalar, read.spec, result.plan.columns.as_slice())
        {
            // The outer projection resolves both exposed fields and paths
            // through a foreign key of the derived relation.
            let mut selected = leaf.clone();
            selected.path = None;
            selected.selected = read.columns.strip_prefix('$').and_then(|field| {
                let scope = format!(
                    "{}:{}:{:?}:{}",
                    owner.fullname,
                    call.path,
                    spec.order_signature(),
                    spec.condition
                );
                derived.selected_origin(field, &scope)
            });
            call.origin.replace(Some(selected));
        }
        let mut deps = result.plan.dependencies.clone();
        deps.inputs.push(inner.dependencies);
        self.current.children.push(deps);
        self.environment_keys
            .extend(result.plan.environment_keys.iter().cloned());
        let sql = result
            .plan
            .sql
            .replace(DERIVED_FROM, &format!("({source})"));
        self.sources.keyed(&source, keyed);
        let op = super::super::shared_sources::Operation::new(
            read.mode,
            read.exists,
            read.spec.is_some(),
        );
        let raw = if let Some(mode) = read.mode {
            mode.render(
                self.table.dialect,
                &outer.alias_prefix,
                &sql,
                &result.projection,
                &outer.collection_order,
            )?
        } else if read.exists {
            format!("EXISTS ( {sql} )")
        } else if result.projection.len() != 1 {
            return Err(invalid());
        } else if read.spec.is_some()
            && !rel.one_one
            && limit != Some(1)
            && read.columns.starts_with('$')
        {
            super::member_sql(self.table.dialect, &result.plan.columns, &sql)
        } else {
            format!("( {sql} )")
        };
        Ok(match op {
            Some(op) => self.retain_source(&source, &outer, &result, op, raw),
            None => raw,
        })
    }
}
