//! Restrict a collection with an inline `@(...)` before an aggregate reads it.
use super::super::{subqueries::SubqueryDefinition, Active, SelectContext, TableModel};
use super::{choice, SelectedOrder};
use crate::asql_grammar::Node;
use crate::Error;

/// The options before a scalar call or a bundle. None without an inline filter.
pub(super) fn options(source: &str, call: &Node) -> Result<Option<choice::Choice>, Error> {
    call.row_filter()
        .map(|rows| choice::Choice::from_rows(source, rows))
        .transpose()
}

impl<'a> SelectContext<'a> {
    /// Apply the predicate, then the order, then the limit of one owner. The
    /// limits of the model already bound the rows of `def`.
    ///
    /// The result is an order that no limit has used. A scalar aggregate does
    /// not sort its input, but the compiler must still resolve that order.
    pub(super) fn filter_rows(
        &mut self,
        owner: &'a TableModel,
        base: usize,
        def: &mut SubqueryDefinition,
        filter: &choice::Choice,
        active: &Active<'a>,
        usage: usize,
    ) -> Result<Option<SelectedOrder>, Error> {
        if !filter.condition.is_empty() {
            def.and_condition(&filter.condition);
        }
        let mut order = None;
        if !filter.order.is_empty() {
            let target = self.table.relation_target(&def.table)?;
            let selected = filter.sort(&[], &choice::keys(target)?, false);
            def.order = Some(selected.sql.clone());
            def.selected_order = Some(selected.clone());
            order = Some(selected);
        }
        if filter.limit.is_none() {
            return Ok(order);
        }
        def.limit = filter.limit;
        self.slice(owner, base, def, active, usage)?;
        Ok(None)
    }
}
