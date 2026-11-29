//! One SELECT shares its relation aliases across projection, filter and ordering.
use crate::query::{LiteralSearch, MatchMode};
use crate::{ident, sqlite, symbol, CompiledQuery, Error, Formula, Table, TableModel};
use indexmap::{map::Entry, IndexMap, IndexSet};
use serde_json::Value;
use std::collections::{btree_map, BTreeMap, HashSet};

mod many;
mod where_clause;
use where_clause::WhereClause;

struct SelectContext<'a> {
    root: &'a TableModel,
    alias_prefix: String,
    table: &'a Table,
    joins: IndexMap<(Vec<&'a str>, usize), String>,
    resolved: BTreeMap<String, (String, String)>,
    params: IndexMap<String, Value>,
    unused_inputs: std::collections::BTreeSet<String>,
    method_sql: BTreeMap<(usize, String), String>,
    formula_scope: usize,
}

fn field_reference(expression: &str) -> Result<(Option<&str>, &str), Error> {
    if let Some(name) = expression.strip_prefix('$').filter(|s| symbol(s)) {
        return Ok((None, name));
    }
    let (path, name) = expression
        .rsplit_once('.')
        .filter(|(path, name)| path.starts_with('@') && symbol(name))
        .ok_or_else(|| Error::Expression(expression.into()))?;
    Ok((Some(path), name))
}

// Both supported formula forms refer to one field. Keep the authored SQL
// on either side so nested expansions retain Python's spacing and parentheses.
fn formula_parts(formula: &str, method: bool) -> Result<(&str, &str, &str), Error> {
    let invalid = || Error::Expression(formula.into());
    let reference = if formula.trim_start().starts_with('@') {
        formula.trim()
    } else {
        let (operand, factor) = formula.split_once('*').ok_or_else(invalid)?;
        let factor = factor.trim();
        let literal = !factor.is_empty() && factor.bytes().all(|c| c.is_ascii_digit());
        let parameter = method && factor.strip_prefix(':').is_some_and(symbol);
        if !literal && !parameter {
            return Err(invalid());
        }
        operand.trim()
    };
    let (prefix, suffix) = formula.split_once(reference).ok_or_else(invalid)?;
    Ok((prefix, reference, suffix))
}

pub(crate) fn equality(expr: &str) -> Result<(&str, &str), Error> {
    let (field, right) = expr
        .split_once('=')
        .ok_or_else(|| Error::Expression(expr.into()))?;
    let parameter = right
        .trim()
        .strip_prefix(':')
        .filter(|s| symbol(s))
        .ok_or_else(|| Error::Expression(expr.into()))?;
    Ok((field.trim(), parameter))
}

impl<'a> SelectContext<'a> {
    fn new(table: &'a Table, root: &'a TableModel, alias_prefix: String) -> Self {
        Self {
            table,
            root,
            alias_prefix,
            joins: IndexMap::new(),
            resolved: BTreeMap::new(),
            params: IndexMap::new(),
            unused_inputs: Default::default(),
            method_sql: BTreeMap::new(),
            formula_scope: 0,
        }
    }

    fn use_input(&mut self, name: &str) -> Result<(), Error> {
        if let Some(value) = self.params.get(name) {
            if !value.is_array() {
                sqlite::scalar(name, value)?;
            }
            self.unused_inputs.remove(name);
        }
        Ok(())
    }

    fn render(&self, projection: &str, clauses: &str) -> Result<String, Error> {
        let mut sql = format!(
            "SELECT {projection}\n FROM {} AS \"{}0\"",
            self.root.qualified_name()?,
            self.alias_prefix
        );
        for join in self.joins.values() {
            sql.push_str("\n       ");
            sql.push_str(join);
        }
        sql.push_str(clauses);
        Ok(sql)
    }

    fn join(
        &mut self,
        origin: &'a TableModel,
        base: usize,
        field: &str,
        path: &mut Vec<&'a str>,
    ) -> Result<(&'a TableModel, usize), Error> {
        let relation = self.table.relations.lookup(&origin.fullname, field)?;
        if relation.many {
            return Err(Error::ManyRelation(field.to_owned()));
        }
        let prefix = &self.alias_prefix;
        let target = self.table.relation_target(&relation.target.table)?;
        path.push(relation.step);
        // Python _get_relation_alias keys on the many-side path and basealias.
        let entry = self.joins.entry((path.clone(), base));
        let alias = entry.index() + 1;
        if let Entry::Vacant(entry) = entry {
            let target_name = target.qualified_name()?;
            let origin_key = origin.column(&relation.origin.column)?;
            let target_key = target.column(&relation.target.column)?;
            entry.insert(format!(
                "LEFT JOIN {target_name} AS \"{prefix}{alias}\" ON ((\"{prefix}{base}\".{origin_key})=\"{prefix}{alias}\".{target_key})"
            ));
        }
        Ok((target, alias))
    }

    fn formula_sql<'b>(
        &'b mut self,
        alias: usize,
        name: &str,
        definition: &'b Formula,
    ) -> Result<&'b str, Error> {
        let (attrs, callback) = match definition {
            Formula::UnsupportedVirtual(tag) => {
                return Err(Error::UnsupportedFeature(format!(
                    "{tag} {name}: virtual column not supported in Rust"
                )))
            }
            Formula::Alias(path) => return Ok(path),
            Formula::Sql(sql) => {
                return sql
                    .as_deref()
                    .ok_or_else(|| Error::Expression(format!("sql_formula for {name}")))
            }
            Formula::Method { attrs, callback } => (attrs, callback),
        };
        let vacant = match self.method_sql.entry((alias, name.into())) {
            btree_map::Entry::Occupied(entry) => return Ok(entry.into_mut()),
            btree_map::Entry::Vacant(entry) => entry,
        };
        let error = |reason: String| Error::FormulaMethod {
            method: format!("sql_formula_{name}"),
            reason,
        };
        let callback = callback
            .as_ref()
            .ok_or_else(|| error("missing table method".into()))?;
        let mut attrs = attrs.clone();
        let mut sql = callback(&mut attrs).map_err(error)?;
        if sql.trim().is_empty() {
            return Err(error("expected nonempty SQL".into()));
        }
        // A local var_<name> gets a fresh fN_ namespace, as in Python's SqlBindings.
        if attrs.keys().any(|key| key.starts_with("var_")) {
            self.formula_scope += 1;
        }
        let parameter = sql
            .split_once('*')
            .and_then(|(_, factor)| factor.trim().strip_prefix(':'))
            .filter(|name| symbol(name));
        if let Some(param) = parameter {
            let value = attrs
                .get(&format!("var_{param}"))
                .ok_or_else(|| Error::Parameter(param.into()))?;
            sqlite::scalar(param, value)?;
            let mut bound = format!("f{}_{param}", self.formula_scope);
            while self.params.contains_key(&bound) {
                bound.insert(0, '_');
            }
            self.params.insert(bound.clone(), value.clone());
            sql = sql.replacen(&format!(":{param}"), &format!(":{bound}"), 1);
        }
        Ok(vacant.insert(sql))
    }

    /// Expand formula dependencies in the same join context as direct references.
    fn resolve_field(&mut self, expression: &str) -> Result<(String, String), Error> {
        let label = expression.trim_start_matches('$').replace(['@', '.'], "_");
        let mut reference = expression.to_owned();
        let mut model = self.root;
        let mut alias = 0;
        let mut active = HashSet::new();
        let mut suffixes = Vec::new();
        let mut sql = String::new();
        loop {
            let (path, name) = field_reference(&reference)?;
            if let Some(path) = path {
                let mut steps = Vec::new();
                for segment in path.split('.') {
                    let field = segment
                        .strip_prefix('@')
                        .filter(|s| symbol(s))
                        .ok_or_else(|| Error::Expression(reference.clone()))?;
                    (model, alias) = self.join(model, alias, field, &mut steps)?;
                }
            }
            let Some(definition) = model.formulas.get(name) else {
                sql.push_str(&format!(
                    "\"{}{alias}\".{}",
                    self.alias_prefix,
                    model.column(name)?
                ));
                break;
            };
            if !active.insert((model.fullname.as_str(), name.to_owned())) {
                return Err(Error::CyclicFormula(name.into()));
            }
            if let Formula::Alias(path) = definition {
                reference.clone_from(path);
                continue;
            }
            let formula = self.formula_sql(alias, name, definition)?;
            let (prefix, operand, suffix) =
                formula_parts(formula, matches!(definition, Formula::Method { .. }))?;
            reference = operand.into();
            sql.push_str("( ");
            sql.push_str(prefix);
            suffixes.push(suffix.to_owned());
        }
        for suffix in suffixes.into_iter().rev() {
            sql.push_str(&suffix);
            sql.push_str(" )");
        }
        Ok((sql, label))
    }

    fn field(&self, reference: &str) -> Result<&(String, String), Error> {
        self.resolved
            .get(reference)
            .ok_or_else(|| Error::Expression(reference.into()))
    }

    fn literal_search(&mut self, search: LiteralSearch) -> Result<Option<String>, Error> {
        let mut fields = Vec::new();
        for reference in search.fields.split(',') {
            let (field, _) = self.field(reference.trim())?;
            let field = format!("COALESCE(CAST({field} AS TEXT), '')");
            fields.push(if search.ignore_case {
                format!("LOWER({field})")
            } else {
                field
            });
        }
        if search.text.is_empty() {
            return Ok(None);
        }
        let mut name = String::from("selector_query");
        while self.params.contains_key(&name) {
            name.insert(0, '_');
        }
        let needle = if search.ignore_case {
            format!("LOWER(:{name})")
        } else {
            format!(":{name}")
        };
        self.params.insert(name, Value::String(search.text));
        let predicates: Vec<_> = fields
            .iter()
            .map(|field| match search.mode {
                MatchMode::Prefix => format!("SUBSTR({field}, 1, LENGTH({needle})) = {needle}"),
                MatchMode::Contains => format!("REPLACE({field}, {needle}, '') <> {field}"),
            })
            .collect();
        Ok(Some(predicates.join(" OR ")))
    }

    fn projection(&self, term: &str) -> Result<(String, String), Error> {
        let mut parts = term.split_whitespace();
        let (field, label) = self.field(parts.next().unwrap_or(""))?;
        match (parts.next(), parts.next(), parts.next()) {
            (None, None, None) => Ok((label.clone(), format!("{field} AS {}", ident(label)?))),
            (Some(keyword), Some(alias), None)
                if keyword.eq_ignore_ascii_case("AS")
                    && (symbol(alias)
                        || alias
                            .strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .is_some_and(symbol)) =>
            {
                Ok((
                    alias.trim_matches('"').to_owned(),
                    format!("{field} AS {alias}"),
                ))
            }
            _ => Err(Error::Expression(term.into())),
        }
    }

    fn order(&self, term: &str) -> Result<String, Error> {
        let mut parts = term.split_whitespace();
        let (field, _) = self.field(parts.next().unwrap_or(""))?;
        match (
            parts.next().map(str::to_ascii_uppercase).as_deref(),
            parts.next(),
        ) {
            (None, None) => Ok(field.clone()),
            (Some(direction @ ("ASC" | "DESC")), None) => Ok(format!("{field} {direction}")),
            _ => Err(Error::Expression(term.into())),
        }
    }
}

fn clause_fields(clause: &str) -> impl Iterator<Item = &str> + Clone {
    clause
        .split(',')
        .map(|term| term.split_whitespace().next().unwrap_or(""))
}

fn discover<'a>(references: &mut IndexSet<&'a str>, fields: impl Iterator<Item = &'a str> + Clone) {
    references.extend(fields.clone().filter(|f| !f.starts_with('@')));
    references.extend(fields.filter(|f| f.starts_with('@')));
}

impl Table {
    /// Compile model fields (`$name`, `@invoice_id.@customer_id.name`), an optional equality
    /// against a named parameter, and an ordered list of fields.
    pub fn select(
        &self,
        columns: &str,
        filter: Option<(&str, Value)>,
        order_by: Option<&str>,
    ) -> Result<CompiledQuery, Error> {
        let mut params = IndexMap::new();
        let predicate = if let Some((expr, value)) = filter {
            params.insert(equality(expr)?.1.to_owned(), value);
            Some(expr)
        } else {
            None
        };
        Ok(self
            .compile_select(columns, predicate, params, order_by, Default::default())?
            .prepare_arguments(self.dialect, Some(&self.environment)))
    }

    pub(crate) fn compile_select(
        &self,
        columns: &str,
        predicate: Option<&str>,
        params: IndexMap<String, Value>,
        order_by: Option<&str>,
        options: crate::query::SelectOptions,
    ) -> Result<crate::SelectPlan, Error> {
        let crate::query::SelectOptions {
            numbered,
            policies,
            search,
        } = options;
        let order_by = order_by
            .or(self.model.order_by.as_deref())
            .filter(|s| !s.is_empty());
        let mut context = SelectContext::new(self, &self.model, "t".into());
        let (columns, aggregates) = context.expand_many_projections(columns)?;
        let snapshot = self.environment.snapshot();
        let mut environment_keys = std::collections::BTreeSet::new();
        let (columns, predicate) = self.select_policies(
            &columns,
            predicate,
            &policies,
            &snapshot,
            &mut environment_keys,
        )?;
        let columns = columns.as_str();
        // Reserve caller parameter names before formula methods allocate their bindings.
        let caller_inputs: Vec<_> = params.keys().cloned().collect();
        context.unused_inputs.extend(caller_inputs.iter().cloned());
        let filter = Some(predicate.as_str())
            .filter(|s| !s.is_empty())
            .map(|sql| WhereClause::discover(sql, &params, &mut context))
            .transpose()?;
        context.params = params;
        if let Some(order) = order_by {
            context.check_many_clause(order)?;
        }
        // FieldReferences.discover visits projection, WHERE, then ORDER BY.
        // Within each clause Python records $fields before explicit @paths.
        let mut references = IndexSet::new();
        let terms = many::terms(columns);
        let mut expressions = IndexMap::new();
        for term in &terms {
            // Explicitly aliased SQL function projections use FieldReferences
            // discovery followed by template substitution, as in _legacy_sql.
            if let Some((expr, alias)) = term.rsplit_once(" AS ") {
                if expr.trim_end().ends_with(')')
                    && expr.split_once('(').is_some_and(|(f, _)| symbol(f.trim()))
                    && symbol(alias.trim())
                {
                    let fields = WhereClause::field_references(expr);
                    fields.bind(&mut context)?;
                    expressions.insert(*term, (alias.trim(), fields));
                }
            }
        }
        let mut projection_fields = Vec::new();
        for term in &terms {
            if let Some((_, fields)) = expressions.get(term) {
                projection_fields.extend(fields.fields());
            } else {
                projection_fields.push(term.split_whitespace().next().unwrap_or(""));
            }
        }
        discover(&mut references, projection_fields.into_iter());
        if let Some(filter) = &filter {
            references.extend(filter.fields());
        }
        let search_fields = search
            .iter()
            .flat_map(|s| s.fields.split(',').map(str::trim));
        discover(&mut references, search_fields);
        if let Some(order) = order_by {
            discover(&mut references, clause_fields(order));
        }
        if let Some(filter) = &filter {
            filter.bind(&mut context)?;
        }
        for reference in references {
            let resolved = if let Some(aggregate) = aggregates.get(reference) {
                context.compile_aggregate(aggregate)?
            } else if let Some(name) = reference.strip_prefix(':').filter(|s| symbol(s)) {
                context.use_input(name)?;
                (reference.to_owned(), format!("_{name}"))
            } else {
                context.resolve_field(reference)?
            };
            context.resolved.insert(reference.to_owned(), resolved);
        }
        let fields = terms.iter().map(|term| {
            if let Some((alias, fields)) = expressions.get(term) {
                Ok((
                    alias.to_string(),
                    format!("{} AS {alias}", fields.render(&context)?),
                ))
            } else {
                context.projection(term)
            }
        });
        // Python projection_columns uses the same ordered alias map for every SELECT.
        let mut projection: Vec<String> = fields
            .collect::<Result<IndexMap<_, _>, _>>()?
            .into_values()
            .collect();
        let mut clauses = String::new();
        let mut predicates = Vec::new();
        if let Some(filter) = filter {
            predicates.push(filter.render(&context)?);
        }
        if let Some(search) = search {
            if let Some(condition) = context.literal_search(search)? {
                predicates.push(format!("({condition})"));
            }
        }
        if !predicates.is_empty() {
            clauses.push_str(&format!("\nWHERE {}", predicates.join(" AND ")));
        }
        let mut order = Vec::new();
        if let Some(order_by) = order_by {
            for term in order_by.split(',') {
                order.push(context.order(term)?);
            }
        }
        if numbered {
            if let Some(key) = &self.pkey {
                order.push(format!("\"t0\".{}", self.model.column(key)?));
            }
            if order.is_empty() {
                return Err(Error::Query(
                    "cached numbering needs order_by or a primary key".into(),
                ));
            }
            projection.push(format!(
                "(row_number() OVER (ORDER BY {}) - 1) AS \"_rowidx\"",
                order.join(", ")
            ));
            order = vec!["\"_rowidx\"".into()];
        }
        if !order.is_empty() {
            clauses.push_str(&format!("\nORDER BY {}", order.join(", ")));
        }
        let sql = context.render(&projection.join(",\n"), &clauses)?;
        for m in crate::sql_parameters::parameter_matches(&sql, self.dialect) {
            let name = &sql[m.start + 1..m.end];
            if let Some(key) = name.strip_prefix("env_") {
                context.params.entry(name.to_string()).or_insert_with(|| {
                    environment_keys.insert(key.to_string());
                    snapshot.get(key).cloned().unwrap_or(Value::Null)
                });
            }
        }
        let mut input_parameters: Vec<_> = caller_inputs
            .into_iter()
            .filter(|name| !context.unused_inputs.contains(name))
            .collect();
        input_parameters.sort();
        Ok(crate::SelectPlan {
            environment_keys,
            input_parameters,
            sql,
            params: context.params,
        })
    }
}
