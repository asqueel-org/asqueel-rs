use super::super::{Active, MeasureName, SelectContext, TableModel};
use super::choice;
use crate::Error;

/// Only the authored operand or result needs semantic lowering. The SQL
/// function and any DISTINCT prefix are emitted by the parent compiler.
#[derive(Clone, Default)]
pub(in crate::select) struct ChildProjection {
    pub(super) nodes: Vec<crate::asql_grammar::Node>,
    pub(super) aggregate: bool,
    // Criteria used to derive the outer alias already contain typed order
    // terms. Pass them to the child in path order, with child-relative spans.
    pub(super) steps: std::collections::VecDeque<choice::Choice>,
}

pub(in crate::select) struct Scalar {
    pub(in crate::select) projection: super::RetainedProjection,
    pub(in crate::select) aggregate_operand: bool,
    pub(in crate::select) path: String,
    pub(super) columns: String,
    pub(super) predicate: Option<String>,
    pub(super) exists_nodes: Vec<crate::asql_grammar::Node>,
    pub(super) choice: Option<choice::Choice>,
    /// The inline `@(...)` that restricts the rows of a scalar aggregate.
    pub(super) filter: Option<choice::Choice>,
    pub(in crate::select) name: MeasureName,
    pub(in crate::select) origin: std::cell::RefCell<Option<crate::select::ResultColumn>>,
}

impl Scalar {
    /// Only the generated correlation needs parsing. Quoted selector options
    /// contain an encoded expression, so their decoded text still needs its
    /// first parse. All other predicates already have child-relative nodes.
    pub(in crate::select) fn retain_condition(
        &self,
        child: &mut SelectContext<'_>,
        full: &str,
    ) -> Result<(), Error> {
        if !child.table.raw_sql {
            return Ok(());
        }
        let (text, nodes) = match &self.choice {
            Some(spec) => (spec.condition.as_str(), &spec.condition_nodes),
            None => (
                self.predicate.as_deref().unwrap_or_default(),
                &self.exists_nodes,
            ),
        };
        if nodes.is_empty() {
            return Ok(());
        }
        let (base, offset) = if full == text {
            ("", 0)
        } else {
            let prefix = full
                .strip_suffix(')')
                .and_then(|s| s.strip_suffix(text))
                .ok_or_else(|| Error::Expression("child predicate changed after binding".into()))?;
            let base = prefix
                .strip_suffix(" AND (")
                .ok_or_else(|| Error::Expression("missing child correlation".into()))?;
            (base, prefix.len())
        };
        child.bound_predicate = Some(crate::asql_grammar::parse(base, "where")?);
        child.bound_condition = nodes.clone();
        for node in &mut child.bound_condition {
            node.relocate(0, offset);
        }
        Ok(())
    }

    pub(in crate::select) fn is_exists(&self) -> bool {
        self.predicate.is_some()
    }

    pub(in crate::select) fn selects_row(&self) -> bool {
        self.choice.is_some()
    }
}

impl<'a> SelectContext<'a> {
    pub(in crate::select) fn scalar_sql(
        &mut self,
        call: &Scalar,
        model: &'a TableModel,
        alias: usize,
        active: &Active<'a>,
    ) -> Result<String, Error> {
        let op = if call.choice.is_some() {
            "choice".into()
        } else if call.predicate.is_some() {
            "exists".into()
        } else {
            call.columns.split('(').next().unwrap().to_lowercase()
        };
        let mut inputs = vec![call.columns.as_str()];
        inputs.extend(call.predicate.as_deref());
        if let Some(choice) = &call.choice {
            inputs.push(&choice.condition);
            inputs.extend(choice.order.iter().map(|term| term.text.as_str()));
        }
        inputs.extend(call.filter.iter().flat_map(choice::Choice::inputs));
        let usage =
            self.current
                .collection(&call.path, &op, inputs, None, None, self.table.dialect);
        let (model, alias, path) = self.many_owner(model, alias, &call.path)?;
        if let Some((owner, base, rel)) = self.query_relation(model, alias, path)? {
            let read = super::projected::Consumer {
                columns: &call.columns,
                scalar: Some(call),
                projection: Some(&call.projection),
                spec: call.choice.as_ref(),
                filter: call.filter.as_ref(),
                predicate: call.predicate.as_deref(),
                exists: call.predicate.is_some(),
                mode: None,
                order: None,
                retained_order: None,
            };
            return self.projected_read(owner, base, rel, read, active, usage);
        }
        let (owner, base, mut def) = self.many_source(path, model, alias, active)?;
        // A named optional row and its inline criteria describe one
        // selection. Only a bounded collection is sliced before consumption.
        if def.limit == Some(1) && call.choice.is_some() {
            self.current.many[usage].limit_per_owner = def.limit;
        } else {
            self.slice(owner, base, &mut def, active, usage)?;
        }
        def.columns = call.columns.clone();
        def.projection = Some(call.projection.clone());
        if let Some(choice) = &call.choice {
            let target = self.table.relation_target(&def.table)?;
            // The slice already includes deterministic key and NULL ordering.
            if def.source_sql.is_none() || !choice.order.is_empty() {
                let fallback = if choice.order.is_empty() {
                    choice::fallback_order(def.order.as_deref())?
                } else {
                    Vec::new()
                };
                let sort = choice.sort(&fallback, &choice::keys(target)?, false);
                def.order = Some(sort.sql.clone());
                def.selected_order = Some(sort);
            }
            if !choice.condition.is_empty() {
                def.and_condition(&choice.condition);
            }

            def.limit = Some(1);
        } else if let Some(predicate) = &call.predicate {
            def.exists = true;
            def.order = None;
            def.selected_order = None;
            if !predicate.is_empty() {
                def.and_condition(predicate);
            }
        } else {
            let unread = match &call.filter {
                Some(filter) => self.filter_rows(owner, base, &mut def, filter, active, usage)?,
                None => None,
            };
            def.order = None;
            def.inactive_order = self.inactive_order(unread.as_ref(), None, false);
            def.selected_order = unread;
        }
        self.subquery(
            owner,
            base,
            &def,
            &self.bindings.clone(),
            active,
            Some(call),
        )
    }
}
