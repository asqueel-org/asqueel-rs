//! One SELECT shares its relation aliases across projection, filter and ordering.
use crate::query::{LiteralSearch, MatchMode};
use crate::{ident, sqlite, symbol, CompiledQuery, Error, Formula, Table, TableModel};
use indexmap::{map::Entry, IndexMap, IndexSet};
use regex::Regex;
use serde_json::Value;
use std::cell::Cell;
use std::collections::{btree_map, BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;

mod many;
mod where_clause;
use where_clause::WhereClause;

/// Python ResultColumn, plus the projection path that read_composition keeps
/// in `projection_paths` to trace column origins.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResultColumn {
    pub name: String,
    pub dtype: Option<String>,
    pub source: Option<String>,
    pub path: Option<String>,
}

/// The `select` mapping of a formulaColumn: Python `_subquery_definition`.
#[derive(Debug)]
pub(crate) struct SubqueryDefinition {
    table: String,
    columns: String,
    correlation: String,
}

impl SubqueryDefinition {
    pub fn from_attrs(node: &genro_bag::BagNode, label: &str) -> Result<Self, String> {
        use genro_bag::Value as BagValue;
        if node
            .attrs
            .get("sql_formula")
            .is_some_and(|v| *v != BagValue::default())
        {
            return Err(format!(
                "{label}: sql_formula cannot be combined with select or exists"
            ));
        }
        let map = match node.attrs.get("select") {
            Some(BagValue::Object(map)) => map,
            Some(BagValue::Scalar(Value::String(_))) => {
                return Err(format!(
                    "{label}: a subquery method reference is not available in this release"
                ))
            }
            _ => return Err(format!("{label}.select: subquery must be a mapping")),
        };
        let text = |key: &str| match map.get(key) {
            Some(BagValue::Scalar(Value::String(s))) => Some(s.clone()),
            _ => None,
        };
        for key in map.keys() {
            if !matches!(key.as_str(), "table" | "columns" | "where") {
                return Err(format!(
                    "subquery option {key:?} is not available in this release"
                ));
            }
        }
        let required = |key: &str| {
            text(key)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("{label}.select: subquery requires nonempty {key}"))
        };
        Ok(Self {
            table: required("table")?,
            correlation: required("where")?,
            columns: text("columns").unwrap_or_else(|| "*".into()),
        })
    }
}

/// The source of the rows of one SELECT.
#[derive(Clone, Copy)]
pub(crate) enum Kind<'a> {
    /// The root SELECT of a model table.
    Root,
    /// A correlated child SELECT: no table order, no caller inputs.
    Child,
    /// Python `_DerivedContext`: the rows that an inner query exposes.
    Derived(&'a crate::composition::Derived),
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum JoinKey<'a> {
    Path(Vec<&'a str>, usize),
    Projected(usize),
    Lateral(usize),
}

/// Python CorrelatedMeasure: a scalar aggregate on exactly one parent-key equality.
struct Measure {
    sql: String,
    expression: String,
    child_key: String,
    parent_key: String,
    maintable: String,
    maintable_as: String,
    filter: String,
}

/// The parts of a compiled SELECT that the parent context inspects.
pub(crate) struct Compiled {
    pub plan: crate::SelectPlan,
    projection: Vec<String>,
    filter: String,
    has_joins: bool,
    has_group: bool,
    has_order: bool,
}

/// The FROM placeholder of a derived SELECT, as Python plan.maintable.
pub(crate) const DERIVED_FROM: &str = "\0from\0";

struct SelectContext<'a> {
    root: &'a TableModel,
    alias_prefix: String,
    table: &'a Table,
    joins: IndexMap<JoinKey<'a>, String>,
    resolved: BTreeMap<String, (String, String)>,
    params: IndexMap<String, Value>,
    unused_inputs: std::collections::BTreeSet<String>,
    method_sql: BTreeMap<(usize, String), String>,
    formula_scope: usize,
    kind: Kind<'a>,
    composition: bool,
    measures: IndexMap<String, Measure>,
    measure_ids: Rc<Cell<usize>>,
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
            kind: Kind::Root,
            composition: false,
            measures: IndexMap::new(),
            measure_ids: Rc::new(Cell::new(0)),
        }
    }

    fn next_measure_id(&self) -> usize {
        let id = self.measure_ids.get();
        self.measure_ids.set(id + 1);
        id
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
        let source = match self.kind {
            Kind::Derived(_) => DERIVED_FROM.to_owned(),
            _ => self.root.qualified_name()?,
        };
        let mut sql = format!(
            "SELECT {projection}\n FROM {source} AS \"{}0\"",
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
        let entry = self.joins.entry(JoinKey::Path(path.clone(), base));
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
            Formula::Select(_) | Formula::Invalid(_) => {
                unreachable!("resolve_field handles subquery formulas")
            }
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
        if let Kind::Derived(derived) = self.kind {
            // Python _DerivedContext.get_field_alias.
            let name = expression.strip_prefix('$').unwrap_or(expression);
            let Some((head, tail)) = name.split_once('.').filter(|_| name.starts_with('@')) else {
                if !derived.exposes(name) {
                    return Err(Error::Composition(format!(
                        "Column {name} is not exposed by the inner query"
                    )));
                }
                return Ok((
                    format!("\"{}0\".{}", self.alias_prefix, ident(name)?),
                    label,
                ));
            };
            (model, alias) = self.projected_join(derived, &head[1..])?;
            reference = if tail.starts_with('@') {
                tail.to_owned()
            } else {
                format!("${tail}")
            };
        }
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
            if let Formula::Invalid(reason) = definition {
                return Err(Error::InvalidModel(reason.clone()));
            }
            if let Formula::Select(definition) = definition {
                // Python formula(): '#default' becomes the subquery, then '( formula )'.
                let query = self.subquery(model, alias, definition)?;
                sql.push_str("( ");
                sql.push_str(&query);
                suffixes.push(String::new());
                break;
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

    /// Return the deduplication label, the SQL and the Python metadata name.
    fn projection(&self, term: &str) -> Result<(String, String, Option<String>), Error> {
        let mut parts = term.split_whitespace();
        let (field, label) = self.field(parts.next().unwrap_or(""))?;
        match (parts.next(), parts.next(), parts.next()) {
            (None, None, None) => Ok((
                label.clone(),
                format!("{field} AS {}", ident(label)?),
                Some(label.clone()),
            )),
            (Some(keyword), Some(alias), None)
                if keyword.eq_ignore_ascii_case("AS")
                    && (symbol(alias)
                        || alias
                            .strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .is_some_and(symbol)) =>
            {
                // Python projection_columns: quote a written alias with capitals, so every
                // backend keeps its case. A lowercase alias is the same name quoted or not.
                let alias = if symbol(alias) && alias != alias.to_ascii_lowercase() {
                    ident(alias)?
                } else {
                    alias.to_owned()
                };
                Ok((
                    alias.trim_matches('"').to_owned(),
                    format!("{field} AS {alias}"),
                    self.output_name(&alias),
                ))
            }
            _ => Err(Error::Expression(term.into())),
        }
    }

    /// Python projection(): the metadata name of an explicit alias, or None.
    fn output_name(&self, alias: &str) -> Option<String> {
        if let Some(quoted) = alias.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            return Some(quoted.replace("\"\"", "\""));
        }
        if self.composition && symbol(alias) {
            // The outer SELECT of a composition sees the name as the backend stores it.
            return Some(self.table.compiler().output_name(alias));
        }
        let mut bytes = alias.bytes();
        let lower = bytes
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == b'_')
            && bytes.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
        lower.then(|| alias.to_owned())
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
            .compile_select(
                columns,
                predicate,
                params,
                order_by,
                Default::default(),
                None,
            )?
            .prepare_arguments(self.dialect, Some(&self.environment)))
    }

    /// Python _TreeContext.select_plan, or _DerivedContext.select_plan when
    /// `derived` gives the rows of an inner query.
    pub(crate) fn compile_select(
        &self,
        columns: &str,
        predicate: Option<&str>,
        params: IndexMap<String, Value>,
        order_by: Option<&str>,
        options: crate::query::SelectOptions,
        derived: Option<&crate::composition::Derived>,
    ) -> Result<crate::SelectPlan, Error> {
        let mut context = SelectContext::new(self, &self.model, "t".into());
        if let Some(derived) = derived {
            context.kind = Kind::Derived(derived);
        }
        Ok(context
            .compile(columns, predicate, params, order_by, options)?
            .plan)
    }
}

/// GenroPy colToAs: the alias of an expression without AS.
fn col_to_as(column: &str) -> String {
    let name = column.replace(|c: char| !c.is_alphanumeric() && c != '_', "_");
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{name}")
    } else {
        name
    }
}

static MANY_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@\w+\.(?:aggr|order_by)\s*\(").unwrap());

impl<'a> SelectContext<'a> {
    fn compile(
        &mut self,
        columns: &str,
        predicate: Option<&str>,
        params: IndexMap<String, Value>,
        order_by: Option<&str>,
        options: crate::query::SelectOptions,
    ) -> Result<Compiled, Error> {
        let crate::query::SelectOptions {
            numbered,
            policies,
            search,
            group_by,
            composition,
        } = options;
        self.composition = composition;
        let derived = matches!(self.kind, Kind::Derived(_));
        let group_by = group_by.filter(|g| !g.is_empty() && g != "*");
        // Child SELECTs and aggregates ignore the table order, as in legacy queryCompile.
        let order_by = match self.kind {
            Kind::Root if group_by.is_none() => order_by.or(self.root.order_by.as_deref()),
            _ => order_by,
        }
        .filter(|s| !s.is_empty());
        if derived {
            for clause in [Some(columns), predicate, order_by, group_by.as_deref()]
                .into_iter()
                .flatten()
            {
                if MANY_CALL.is_match(clause) {
                    return Err(Error::UnsupportedFeature(
                        "A derived query exposes columns; aggregate the relation in its base query"
                            .into(),
                    ));
                }
            }
        }
        let (columns, aggregates) = if derived {
            (std::borrow::Cow::Borrowed(columns), BTreeMap::new())
        } else {
            self.expand_many_projections(columns)?
        };
        let snapshot = self.table.environment.snapshot();
        let mut environment_keys = std::collections::BTreeSet::new();
        // _DerivedContext.select_policies returns the clauses unchanged.
        let (columns, predicate) = if derived {
            (
                columns.into_owned(),
                predicate.unwrap_or_default().to_owned(),
            )
        } else {
            self.table.select_policies(
                self.root,
                &columns,
                predicate,
                &policies,
                &snapshot,
                &mut environment_keys,
            )?
        };
        let columns = columns.as_str();
        // Reserve caller parameter names before formula methods allocate their bindings.
        // A child SELECT shares the parameters of its parent and has no caller inputs.
        let caller_inputs: Vec<_> = if matches!(self.kind, Kind::Child) {
            Vec::new()
        } else {
            params.keys().cloned().collect()
        };
        self.unused_inputs.extend(caller_inputs.iter().cloned());
        let filter = Some(predicate.as_str())
            .filter(|s| !s.is_empty())
            .map(|sql| WhereClause::discover(sql, &params, self))
            .transpose()?;
        self.params = params;
        if !derived {
            for clause in [order_by, group_by.as_deref()].into_iter().flatten() {
                self.check_many_clause(clause)?;
            }
        }
        // FieldReferences.discover visits projection, WHERE, ORDER BY, then GROUP BY.
        // Within each clause Python records $fields before explicit @paths.
        let mut references = IndexSet::new();
        let terms = many::terms(columns);
        let mut expressions = IndexMap::new();
        for term in &terms {
            // SQL function projections use FieldReferences discovery followed by
            // template substitution, as in _legacy_sql. projection_columns gives
            // an expression without AS the alias of col_to_as.
            let (expr, alias) = match term.rsplit_once(" AS ") {
                Some((expr, alias)) => (expr, Some(alias.trim())),
                None => (*term, None),
            };
            if expr.trim_end().ends_with(')')
                && expr.split_once('(').is_some_and(|(f, _)| symbol(f.trim()))
                && alias.is_none_or(symbol)
            {
                let fields = WhereClause::field_references(expr);
                fields.bind(self)?;
                let alias = match alias {
                    // Python projection_columns: quote a written alias with capitals.
                    Some(alias) if alias != alias.to_ascii_lowercase() => ident(alias)?,
                    Some(alias) => alias.to_owned(),
                    None => ident(&col_to_as(term))?,
                };
                expressions.insert(*term, (alias, fields));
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
        let group = group_by.as_deref().map(WhereClause::field_references);
        if let Some(group) = &group {
            references.extend(group.fields());
        }
        if let Some(filter) = &filter {
            filter.bind(self)?;
        }
        if let Some(group) = &group {
            group.bind(self)?;
        }
        for reference in references {
            let resolved = if let Some(aggregate) = aggregates.get(reference) {
                self.compile_aggregate(aggregate)?
            } else if let Some(name) = reference.strip_prefix(':').filter(|s| symbol(s)) {
                self.use_input(name)?;
                (reference.to_owned(), format!("_{name}"))
            } else {
                self.resolve_field(reference)?
            };
            self.resolved.insert(reference.to_owned(), resolved);
        }
        // Python projection_columns uses the same ordered alias map for every SELECT.
        let mut projected = IndexMap::new();
        for term in &terms {
            let entry = if let Some((alias, fields)) = expressions.get(term) {
                (
                    alias.trim_matches('"').to_owned(),
                    format!("{} AS {alias}", fields.render(self)?),
                    self.output_name(alias),
                    None,
                )
            } else {
                let (label, sql, name) = self.projection(term)?;
                let reference = term.split_whitespace().next().unwrap_or("");
                let path = (reference.starts_with(['$', '@'])
                    && !aggregates.contains_key(reference))
                .then(|| reference.strip_prefix('$').unwrap_or(reference).to_owned());
                (label, sql, name, path)
            };
            projected.insert(entry.0.clone(), entry);
        }
        let mut result_columns = Vec::new();
        let mut complete = true;
        for (_, _, name, path) in projected.values() {
            match name {
                Some(name) => result_columns.push(self.result_column(name, path.as_deref())?),
                None => complete = false,
            }
        }
        if !complete {
            // Partial metadata cannot be matched reliably to cursor positions.
            result_columns.clear();
        }
        let mut projection: Vec<String> =
            projected.into_values().map(|(_, sql, _, _)| sql).collect();
        let mut clauses = String::new();
        let mut predicates = Vec::new();
        if let Some(filter) = filter {
            predicates.push(filter.render(self)?);
        }
        if let Some(search) = search {
            if let Some(condition) = self.literal_search(search)? {
                predicates.push(format!("({condition})"));
            }
        }
        let mut filter_sql = predicates.join(" AND ");
        if !filter_sql.is_empty() {
            clauses.push_str(&format!("\nWHERE {filter_sql}"));
        }
        let group_sql = group.as_ref().map(|g| g.render(self)).transpose()?;
        if let Some(group) = &group_sql {
            clauses.push_str(&format!("\nGROUP BY {group}"));
        }
        let mut order = Vec::new();
        if let Some(order_by) = order_by {
            for term in order_by.split(',') {
                order.push(self.order(term)?);
            }
        }
        if numbered {
            if group_sql.is_some() {
                return Err(Error::UnsupportedFeature(
                    "cached numbering with group_by is not available in this release".into(),
                ));
            }
            if let (Kind::Root, Some(key)) = (self.kind, &self.table.pkey) {
                order.push(format!("\"t0\".{}", self.root.column(key)?));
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
        let has_order = !order.is_empty();
        if has_order {
            clauses.push_str(&format!("\nORDER BY {}", order.join(", ")));
        }
        let mut replacements = Vec::new();
        if !self.measures.is_empty() {
            let uses = [
                projection.join(",\n"),
                filter_sql.clone(),
                group_sql.clone().unwrap_or_default(),
                order.join(", "),
            ]
            .join(" ");
            replacements = self.render_measures(&uses, group_sql.is_some());
        }
        let mut sql = self.render(&projection.join(",\n"), &clauses)?;
        for (token, value) in &replacements {
            sql = sql.replace(token, value);
            filter_sql = filter_sql.replace(token, value);
            for column in &mut projection {
                *column = column.replace(token, value);
            }
        }
        for m in crate::sql_parameters::parameter_matches(&sql, self.table.dialect) {
            let name = &sql[m.start + 1..m.end];
            if let Some(key) = name.strip_prefix("env_") {
                self.params.entry(name.to_string()).or_insert_with(|| {
                    environment_keys.insert(key.to_string());
                    snapshot.get(key).cloned().unwrap_or(Value::Null)
                });
            }
        }
        let mut input_parameters: Vec<_> = caller_inputs
            .into_iter()
            .filter(|name| !self.unused_inputs.contains(name))
            .collect();
        input_parameters.sort();
        Ok(Compiled {
            has_joins: !self.joins.is_empty(),
            has_group: group_sql.is_some(),
            has_order,
            projection,
            filter: filter_sql,
            plan: crate::SelectPlan {
                environment_keys,
                input_parameters,
                sql,
                params: self.params.clone(),
                columns: result_columns,
                projected_terms: terms.len(),
            },
        })
    }

    /// Python result_column, for the root model or for the rows of an inner query.
    fn result_column(&self, name: &str, path: Option<&str>) -> Result<ResultColumn, Error> {
        let Some(path) = path else {
            return Ok(ResultColumn {
                name: name.into(),
                dtype: None,
                source: None,
                path: None,
            });
        };
        let (model, tail) = match self.kind {
            Kind::Derived(derived) => {
                if let Some(column) = derived.exposed(path) {
                    return Ok(ResultColumn {
                        name: name.into(),
                        path: Some(path.into()),
                        ..column.clone()
                    });
                }
                let (head, tail) = path
                    .split_once('.')
                    .ok_or_else(|| Error::Expression(path.into()))?;
                let relation = derived.relation(self.table, &head[1..])?;
                (self.table.relation_target(&relation.target)?, tail)
            }
            _ => (self.root, path),
        };
        let (dtype, source) = self.column_metadata(model, tail)?;
        Ok(ResultColumn {
            name: name.into(),
            dtype,
            source,
            path: Some(path.into()),
        })
    }

    /// The declared type and full name of the column that a path reaches.
    fn column_metadata(
        &self,
        mut model: &'a TableModel,
        path: &str,
    ) -> Result<(Option<String>, Option<String>), Error> {
        let (steps, name) = match path.rsplit_once('.') {
            Some((steps, name)) => (Some(steps), name),
            None => (None, path),
        };
        for segment in steps.into_iter().flat_map(|steps| steps.split('.')) {
            let edge = self
                .table
                .relations
                .lookup(&model.fullname, segment.trim_start_matches('@'))?;
            model = self.table.relation_target(&edge.target.table)?;
        }
        let dtype = model
            .dtypes
            .get(name)
            .or_else(|| model.virtual_dtypes.get(name))
            .cloned();
        Ok((dtype, Some(format!("{}.{name}", model.fullname))))
    }

    /// Python _DerivedContext.get_field_alias: one LEFT JOIN for each projected relation.
    fn projected_join(
        &mut self,
        derived: &crate::composition::Derived,
        head: &str,
    ) -> Result<(&'a TableModel, usize), Error> {
        let slot = derived.slot(head).ok_or_else(|| {
            Error::Composition(format!("Column {head} is not exposed by the inner query"))
        })?;
        let relation = derived.relation(self.table, head)?;
        let target = self.table.relation_target(&relation.target)?;
        let prefix = self.alias_prefix.clone();
        let entry = self.joins.entry(JoinKey::Projected(slot));
        let alias = entry.index() + 1;
        if let Entry::Vacant(entry) = entry {
            let on = relation.sql(
                derived.fields(),
                &format!("{prefix}0"),
                &format!("{prefix}{alias}"),
            )?;
            entry.insert(format!(
                "LEFT JOIN {} AS \"{prefix}{alias}\" ON ({on})",
                target.qualified_name()?
            ));
        }
        Ok((target, alias))
    }

    /// Python subquery() and child_expression(): a correlated child SELECT.
    fn subquery(
        &mut self,
        owner: &'a TableModel,
        alias: usize,
        definition: &SubqueryDefinition,
    ) -> Result<String, Error> {
        static THIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#THIS\.([\w.@]+)").unwrap());
        let owner_alias = format!("{}{alias}", self.alias_prefix);
        let target = self.table.relation_target(&definition.table)?;
        let mut failure = None;
        let filter = THIS
            .replace_all(
                &definition.correlation,
                |m: &regex::Captures<'_>| match owner.column(&m[1]) {
                    Ok(column) => format!("\"{owner_alias}\".{column}"),
                    Err(error) => {
                        failure.get_or_insert(error);
                        String::new()
                    }
                },
            )
            .into_owned();
        if let Some(error) = failure {
            return Err(error);
        }
        let mut child = SelectContext::new(self.table, target, format!("{owner_alias}_t"));
        child.kind = Kind::Child;
        child.formula_scope = self.formula_scope + 1;
        child.unused_inputs = std::mem::take(&mut self.unused_inputs);
        child.measure_ids = Rc::clone(&self.measure_ids);
        let options = crate::query::SelectOptions {
            policies: crate::policies::PolicyOptions {
                include_deleted: true,
                ignore_partition: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let params = std::mem::take(&mut self.params);
        let compiled = child.compile(&definition.columns, Some(&filter), params, None, options);
        self.params = std::mem::take(&mut child.params);
        self.unused_inputs = std::mem::take(&mut child.unused_inputs);
        self.formula_scope = child.formula_scope;
        let compiled = compiled?;
        if compiled.projection.len() != 1 {
            return Err(Error::InvalidModel(
                "A scalar subquery requires exactly one result column".into(),
            ));
        }
        if self.table.compiler().share_aggregates() {
            let measure = self.shareable_measure(
                owner,
                &owner_alias,
                target,
                &child.alias_prefix,
                definition,
                compiled,
            )?;
            return Ok(match measure {
                Ok(measure) => {
                    // NUL is unavailable in PostgreSQL query text. Use a unique token
                    // across nested levels, including references to an outer measure.
                    let token = format!("\0measure{}\0", self.next_measure_id());
                    self.measures.insert(token.clone(), measure);
                    token
                }
                Err(sql) => format!(" ( {sql} ) "),
            });
        }
        Ok(format!(" ( {} ) ", compiled.plan.sql))
    }

    /// Python shareable_measure: prove an ordinary equality and a plain numeric measure.
    /// Opaque SQL stays a scalar subquery: the result is then Err with its SQL.
    fn shareable_measure(
        &self,
        owner: &TableModel,
        owner_alias: &str,
        child: &TableModel,
        child_prefix: &str,
        definition: &SubqueryDefinition,
        compiled: Compiled,
    ) -> Result<Result<Measure, String>, Error> {
        static KEYS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\s*\$(\w+)\s*=\s*#THIS\.(\w+)\s*$").unwrap());
        static COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^count\(\*\)$").unwrap());
        static SUM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^sum\(\$(\w+)\)$").unwrap());
        static ZERO: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)^coalesce\(sum\(\$(\w+)\),\s*0(?:::numeric)?\)$").unwrap()
        });
        let scalar = Err(compiled.plan.sql.clone());
        if compiled.has_joins || compiled.has_group || compiled.has_order {
            return Ok(scalar);
        }
        let Some(keys) = KEYS.captures(&definition.correlation) else {
            return Ok(scalar);
        };
        let (foreign, outer) = (&keys[1], &keys[2]);
        let physical = |model: &TableModel, name: &str| {
            model
                .columns
                .contains_key(name)
                .then(|| model.dtypes.get(name).cloned())
                .flatten()
        };
        let (Some(child_type), Some(parent_type)) =
            (physical(child, foreign), physical(owner, outer))
        else {
            return Ok(scalar);
        };
        if child_type != parent_type || !matches!(child_type.as_str(), "I" | "L" | "A" | "C" | "T")
        {
            return Ok(scalar);
        }
        let child_key = format!("\"{child_prefix}0\".{}", child.column(foreign)?);
        let parent_key = format!("\"{owner_alias}\".{}", owner.column(outer)?);
        // Refuse any implicit child predicates or virtual overrides.
        if compiled.filter.split_whitespace().collect::<String>()
            != format!("({child_key}={parent_key})")
        {
            return Ok(scalar);
        }
        let columns = definition.columns.as_str();
        if !COUNT.is_match(columns) {
            let Some(field) = SUM.captures(columns).or_else(|| ZERO.captures(columns)) else {
                return Ok(scalar);
            };
            let field = &field[1];
            if child.formulas.contains_key(field)
                || !matches!(physical(child, field).as_deref(), Some("I" | "L" | "N"))
            {
                return Ok(scalar);
            }
        }
        let column = &compiled.projection[0];
        let expression = column
            .rsplit_once(" AS ")
            .map_or(column.as_str(), |(expression, _)| expression)
            .trim()
            .to_owned();
        Ok(Ok(Measure {
            expression,
            child_key,
            parent_key,
            maintable: child.qualified_name()?,
            maintable_as: format!("{child_prefix}0"),
            filter: compiled.filter,
            sql: compiled.plan.sql,
        }))
    }

    /// Python _render_measures: aggregates used two or more times on the same
    /// correlation share one LEFT JOIN LATERAL. An aggregate used once keeps its
    /// scalar subquery. So do all aggregates of a plan with GROUP BY or with SQL
    /// that the proof cannot read.
    fn render_measures(&mut self, uses: &str, grouped: bool) -> Vec<(String, String)> {
        static OPAQUE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)\b(?:EXISTS|ARRAY|ALL|ANY|SOME|SELECT|FROM|OVER|CASE)\b|'|--|/\*|\$(?:\w+)?\$",
            )
            .unwrap()
        });
        let mut replacements = IndexMap::new();
        // A scalar enclosed in EXISTS must remain a SELECT. A measure used in JOIN ON
        // cannot depend on a join introduced later in the same FROM.
        if !(grouped || OPAQUE.is_match(uses) || self.joins.values().any(|j| j.contains('\0'))) {
            let mut groups: IndexMap<_, Vec<String>> = IndexMap::new();
            for (token, m) in &self.measures {
                let key = (
                    m.maintable.clone(),
                    m.maintable_as.clone(),
                    m.child_key.clone(),
                    m.parent_key.clone(),
                );
                groups.entry(key).or_default().push(token.clone());
            }
            for tokens in groups.into_values() {
                let count: usize = tokens
                    .iter()
                    .map(|t| uses.matches(t.as_str()).count())
                    .sum();
                if count >= 2 {
                    self.join_measures(&tokens, &mut replacements);
                }
            }
        }
        for (token, measure) in &self.measures {
            replacements
                .entry(token.clone())
                .or_insert_with(|| format!(" ( {} ) ", measure.sql));
        }
        replacements.into_iter().collect()
    }

    /// Python _join_measures. An aggregate without GROUP BY returns one row also for
    /// a parent without children: COUNT(*) gives 0 and SUM gives NULL, as the scalar
    /// subquery does.
    fn join_measures(&mut self, tokens: &[String], replacements: &mut IndexMap<String, String>) {
        let id = self.next_measure_id();
        let alias = format!("\"_asq_measure{id}\"");
        let mut columns: IndexMap<String, String> = IndexMap::new();
        for token in tokens {
            let measure = &self.measures[token];
            let next = format!("\"m{}\"", columns.len());
            let output = columns
                .entry(measure.expression.clone())
                .or_insert(next)
                .clone();
            replacements.insert(token.clone(), format!("({alias}.{output})"));
        }
        let source = &self.measures[&tokens[0]];
        let projected: Vec<_> = columns
            .iter()
            .map(|(expression, name)| format!("{expression} AS {name}"))
            .collect();
        let join = format!(
            "LEFT JOIN LATERAL (SELECT {} FROM {} AS \"{}\" WHERE {}) AS {alias} ON true",
            projected.join(", "),
            source.maintable,
            source.maintable_as,
            source.filter
        );
        self.joins.insert(JoinKey::Lateral(id), join);
    }
}
