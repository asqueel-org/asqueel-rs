//! One SELECT shares its relation aliases across projection, filter and ordering.
use crate::{ident, symbol, CompiledQuery, Error, Formula, Table, TableModel};
use indexmap::{map::Entry, IndexMap};
use regex::Regex;
use serde_json::Value;
use std::cell::Cell;
use std::collections::{btree_map, BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;

pub(crate) mod computed;
pub(crate) mod dependencies;
mod dialects;
mod direct_exists;
mod grouped_exists;
pub(crate) mod grouping;
mod legacy;
pub(crate) mod search;
use legacy::{projection_columns, split_alias, split_sql, terms, FieldReferences};
use projection_names::{path_name, MeasureName};
mod buckets;
mod direct_rows;
mod format_mask;
mod in_range;
pub(crate) mod inference;
mod macros;
mod many;
mod period;
mod projection_names;
mod regexp;
mod shared_exists;
mod shared_sources;
mod temporal_types;
mod virtual_columns;
mod where_clause;
mod windows;

/// Python ResultColumn, plus the projection path that read_composition keeps
/// in `projection_paths` to trace column origins.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct ResultColumn {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computed: Option<computed::Plan>,
    pub name: String,
    pub dtype: Option<String>,
    pub source: Option<String>,
    pub ui: BTreeMap<String, String>,
    pub encrypted: Option<String>,
    #[serde(skip)]
    pub(crate) path: Option<String>,
    #[serde(skip)]
    pub(crate) selected: Option<crate::composition::ColumnOrigin>,
    #[serde(skip)]
    pub(crate) typing: inference::Typing,
}

mod subqueries;
use subqueries::SubqueryDefinition;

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
    /// Python ('relation', basealias, mode, path).
    Relation(usize, bool, Vec<&'a str>),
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
    ordering: String,
    grouping: Option<String>,
    having: Option<String>,
}

/// The FROM placeholder of a derived SELECT, as Python plan.maintable.
pub(crate) const DERIVED_FROM: &str = "\0from\0";

type FormulaAttrs = serde_json::Map<String, Value>;
type Active<'a> = HashSet<(&'a str, String)>;
/// Python edge: (joiner mode is 'O', joiner many_relation).
type Edge<'a> = (bool, &'a str);

struct SelectContext<'a> {
    current: dependencies::Reference,
    /// The dtype of the reference that this context resolved last.
    value_type: Option<String>,
    outer_paths: indexmap::IndexSet<String>,
    bound_predicate: Option<crate::asql_grammar::Node>,
    bound_condition: Vec<crate::asql_grammar::Node>,
    collection: bool,
    ordered_text: bool,
    collection_order: many::CollectionOrder,
    bound_order: Option<many::SelectedOrder>,
    bound_projection: Option<many::RetainedProjection>,
    projected_group: Option<Box<many::ProjectedGroup>>,
    search: search::Search,
    inherited: Active<'a>,
    root: &'a TableModel,
    snapshot: &'a crate::policies::Env,
    alias_prefix: String,
    table: &'a Table,
    joins: IndexMap<JoinKey<'a>, String>,
    // Alias numbering follows first use. A predicate can discover joins
    // which must be emitted before the join that depends on them.
    join_order: Vec<usize>,
    scalar_sources: Vec<String>,
    // Python _join_sink, _nested_edges and _pending_edges.
    join_sink: Option<Vec<String>>,
    nested_edges: HashMap<(usize, Edge<'a>), usize>,
    pending_edges: HashSet<Edge<'a>>,
    // Python ctx.params, input_origins and consumed_inputs are attributes of these bindings.
    bindings: SqlBindings,
    environment_keys: std::collections::BTreeSet<String>,
    bound_formulas: BTreeMap<(usize, String), (String, FormulaAttrs, SqlBindings)>,

    source_sql: Option<String>,
    physical_rows: bool,
    kind: Kind<'a>,
    composition: bool,
    buckets: buckets::Buckets,
    direct: direct_rows::Registry,
    sources: shared_sources::Registry,
    measures: IndexMap<String, Measure>,
    measure_ids: Rc<Cell<usize>>,
}

fn field_reference(expression: &str) -> Result<(Option<&str>, &str), Error> {
    // Python paths name a local field without the $ of the SQL text.
    if let Some(name) =
        Some(expression.strip_prefix('$').unwrap_or(expression)).filter(|s| symbol(s))
    {
        return Ok((None, name));
    }
    let (path, name) = expression
        .rsplit_once('.')
        .filter(|(path, name)| path.starts_with('@') && symbol(name))
        .ok_or_else(|| Error::Expression(expression.into()))?;
    Ok((Some(path), name))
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

mod bindings;
use bindings::SqlBindings;

impl<'a> SelectContext<'a> {
    fn new(
        table: &'a Table,
        root: &'a TableModel,
        alias_prefix: String,
        snapshot: &'a crate::policies::Env,
        bindings: SqlBindings,
    ) -> Self {
        Self {
            inherited: Default::default(),
            table,
            root,
            snapshot,
            alias_prefix,
            joins: IndexMap::new(),
            join_order: Vec::new(),
            scalar_sources: Vec::new(),
            join_sink: None,
            nested_edges: HashMap::new(),
            pending_edges: HashSet::new(),
            bindings,
            environment_keys: Default::default(),
            search: Default::default(),
            bound_formulas: BTreeMap::new(),

            source_sql: None,
            physical_rows: false,
            kind: Kind::Root,
            composition: false,
            buckets: Default::default(),
            direct: Default::default(),
            sources: Default::default(),
            measures: IndexMap::new(),
            measure_ids: Rc::new(Cell::new(0)),
            current: Default::default(),
            value_type: None,
            outer_paths: Default::default(),
            bound_predicate: None,
            bound_condition: Vec::new(),
            collection: false,
            ordered_text: false,
            collection_order: Default::default(),
            bound_order: None,
            bound_projection: None,
            projected_group: None,
        }
    }

    fn next_measure_id(&self) -> usize {
        let id = self.measure_ids.get();
        self.measure_ids.set(id + 1);
        id
    }

    // Rust validation of a bound value; SqlBindings.substitute records its consumption.
    /// Rust only: SQLite binds scalars, so a list value must be expanded.
    /// Python leaves the check to the driver at execution.
    fn bind_inputs(&self, sql: &str) -> Result<(), Error> {
        for m in crate::sql_parameters::parameter_matches(sql, self.table.dialect, None) {
            if let Some(value) = self.bindings.params.borrow().get(&sql[m.start + 1..m.end]) {
                if value.is_object() || (value.is_number() && !value.is_i64() && !value.is_f64()) {
                    return Err(Error::Parameter(sql[m.start + 1..m.end].into()));
                }
            }
        }
        Ok(())
    }

    fn render(&self, projection: &str, clauses: &str, lock: bool) -> Result<String, Error> {
        let source = match self.kind {
            Kind::Derived(_) => DERIVED_FROM.to_owned(),
            _ if self.source_sql.is_some() => format!("({})", self.source_sql.as_ref().unwrap()),
            _ => self.root.qualified_name()?,
        };
        let mut sql = format!(
            "SELECT {projection}\n FROM {source} AS \"{}0\"",
            self.alias_prefix
        );
        if lock && self.table.dialect == crate::Dialect::Mssql {
            sql.push_str(" WITH (UPDLOCK, ROWLOCK)")
        }
        for index in &self.join_order {
            let join = &self.joins[*index];
            sql.push_str("\n       ");
            sql.push_str(join);
        }
        for source in &self.scalar_sources {
            sql.push_str(source);
        }
        sql.push_str(clauses);
        Ok(sql)
    }

    /// Python _find_relation_alias.
    fn find_relation_alias(
        &mut self,
        pathlist: &[&str],
        mut curr: &'a TableModel,
        mut basealias: usize,
    ) -> Result<(usize, &'a TableModel), Error> {
        let mut path = Vec::new();
        for name in pathlist {
            let field = name
                .strip_prefix('@')
                .filter(|s| symbol(s))
                .ok_or_else(|| Error::Relation(format!("Relation {name} not found")))?;
            let node = self.table.relations.lookup(&curr.fullname, field)?;
            path.push(node.many_relation);
            basealias = self.get_relation_alias(&node, name, curr, basealias, &path)?;
            curr = self.table.relation_target(&node.target.table)?;
        }
        Ok((basealias, curr))
    }

    /// Python _get_relation_alias: keep the legacy traversal key separate
    /// from the owner of the ON.
    fn get_relation_alias(
        &mut self,
        node: &crate::relations::Traversal<'a>,
        label: &str,
        from_table: &'a TableModel,
        basealias: usize,
        path: &[&'a str],
    ) -> Result<usize, Error> {
        if node.many {
            return Err(Error::ManyRelation(label[1..].to_owned()));
        }
        let edge = (node.forward, node.many_relation);
        if self.pending_edges.contains(&edge) {
            return Err(Error::UnsupportedFeature(format!(
                "Cyclic JOIN condition at {label}"
            )));
        }
        // A dependency already bound inside a joined table is visible to
        // subsequent projections too, even via the full path from the root.
        if let Some(alias) = self.nested_edges.get(&(basealias, edge)) {
            return Ok(*alias);
        }
        // Python _allocate_alias: the alias number is the position of the key.
        let entry = self
            .joins
            .entry(JoinKey::Relation(basealias, node.forward, path.to_vec()));
        let alias = entry.index() + 1;
        let Entry::Vacant(entry) = entry else {
            return Ok(alias);
        };
        entry.insert(String::new());
        if self.join_sink.is_some() {
            self.nested_edges.insert((basealias, edge), alias);
        }
        let target_table = self.table.relation_target(&node.target.table)?;
        self.table.require_columns(&target_table.fullname)?;
        // Python _check_relation_store.
        if node.switches_store {
            return Err(Error::UnsupportedFeature(format!(
                "{label}: SQL joins cannot switch database stores"
            )));
        }
        let (target_column, from_column) = (&node.target.column, &node.origin.column);
        let mut pairs = Vec::new();
        let mut target_sqlcolumn = None;
        let owner_alias = format!("{}{basealias}", self.alias_prefix);
        let from_sqlcolumn = if node.is_virtual {
            None
        } else {
            self.current
                .field(from_table, owner_alias.clone(), from_column);
            Some(self.owner_column(from_table, basealias, from_column)?)
        };
        if let Some(from_sqlcolumn) = from_sqlcolumn {
            pairs.push((from_sqlcolumn, target_table.column(target_column)?));
        } else if !node.origin.components.is_empty() {
            if node.target.components.is_empty() {
                return Err(Error::Relation(
                    "Relation with multikey works only with compositeColumns".into(),
                ));
            }
            for (left, right) in node.origin.components.iter().zip(&node.target.components) {
                self.current.field(from_table, owner_alias.clone(), left);
                pairs.push((
                    self.owner_column(from_table, basealias, left)?,
                    target_table.column(right)?,
                ));
            }
        } else {
            target_sqlcolumn = Some(target_table.column(target_column)?);
        }
        let adapted_alias = format!("\"{}{alias}\"", self.alias_prefix);
        let adapted_base = format!("\"{}{basealias}\"", self.alias_prefix);
        let condition = node.condition.map(str::to_owned);
        let mut children = Vec::new();
        let condition = if condition.is_some() || pairs.is_empty() {
            let computed = if condition.is_none() {
                from_table.formulas.get(from_column.as_str())
            } else {
                None
            };
            let condition = condition.unwrap_or_else(|| {
                format!(
                    "(${from_column})={adapted_alias}.{}",
                    target_sqlcolumn.unwrap_or_default()
                )
            });
            self.pending_edges.insert(edge);
            let resolved = self.resolve_join_condition(
                &condition,
                from_table,
                basealias,
                label,
                target_table,
                alias,
                &mut children,
            );
            self.pending_edges.remove(&edge);
            let mut condition = resolved?;
            if basealias != 0
                && !from_table.physical_keys.is_empty()
                && !self.requires_owner(from_table, basealias, &condition, computed)
            {
                self.current
                    .field(from_table, owner_alias, &from_table.physical_keys[0]);
                let pk = format!(
                    "{adapted_base}.{}",
                    from_table.column(&from_table.physical_keys[0])?
                );
                condition = format!("{pk} IS NOT NULL AND ({condition})");
            }
            // MySQL 8 may drop the correlation when converting an EXISTS
            // inside a LEFT JOIN to a semijoin (mysql.py join_predicate).
            if self.table.dialect == crate::Dialect::Mysql
                && condition.to_ascii_uppercase().contains("EXISTS")
            {
                format!("({condition})=1")
            } else {
                condition
            }
        } else if node.insensitive {
            pairs
                .iter()
                .map(|(left, right)| {
                    format!("lower({adapted_alias}.{right}) = lower({adapted_base}.{left})")
                })
                .collect::<Vec<_>>()
                .join(" AND ")
        } else {
            pairs
                .iter()
                .map(|(left, right)| format!("({adapted_base}.{left})={adapted_alias}.{right}"))
                .collect::<Vec<_>>()
                .join(" AND ")
        };
        if matches!(self.kind, Kind::Child)
            && children.is_empty()
            && !node.insensitive
            && target_table.physical_keys.as_slice() == [target_column.as_str()]
        {
            self.direct.lookup(
                alias,
                target_table.qualified_name()?,
                adapted_alias.clone(),
                condition.clone(),
                target_table.column(target_column)?,
            );
        }
        let mut source = format!("{} AS {adapted_alias}", target_table.qualified_name()?);
        if !children.is_empty() {
            source = format!("({} {})", source, children.join(" "));
        }
        let join = format!("LEFT JOIN {source} ON ({condition})");
        self.joins[alias - 1] = join.clone();
        // Python self._join_sink: the joins of the SELECT, or the children of a join.
        match &mut self.join_sink {
            Some(sink) => sink.push(join),
            None => self.join_order.push(alias - 1),
        }
        Ok(alias)
    }

    /// Python _resolve_join_condition: resolve local fields and relation
    /// paths before leaving the owner scope.
    #[allow(clippy::too_many_arguments)]
    fn resolve_join_condition(
        &mut self,
        condition: &str,
        owner: &'a TableModel,
        alias: usize,
        edge: &str,
        target: &'a TableModel,
        target_alias: usize,
        children: &mut Vec<String>,
    ) -> Result<String, Error> {
        self.bindings.check_sql(&[Some(condition)])?;
        let mut calls = BTreeMap::new();
        let scoped = self.join_expression(condition, owner, &mut calls)?;
        macros::check(&scoped)?;
        let condition = scoped.as_str();

        let mut refs = FieldReferences::default().raw(self.table.raw_sql);
        let condition = refs.discover(&self.bindings.substitute(condition));
        self.bind_inputs(&condition)?;
        let prefix = format!("{edge}.");
        refs.resolve(|path| {
            if let Some(call) = calls.get_mut(path) {
                if let Some(rest) = call.path.strip_prefix(&prefix) {
                    call.path = rest.to_owned();
                    let previous = self.join_sink.replace(std::mem::take(children));
                    let resolved =
                        self.scalar_sql(call, target, target_alias, &self.inherited.clone());
                    *children =
                        std::mem::replace(&mut self.join_sink, previous).unwrap_or_default();
                    return resolved;
                }
                return self.scalar_sql(call, owner, alias, &self.inherited.clone());
            }
            if let Some(tail) = path.strip_prefix(&prefix) {
                // Joins reached from the target belong to the right operand.
                // Those reached from the owner must precede the current JOIN.
                let previous = self.join_sink.replace(std::mem::take(children));
                let resolved =
                    self.resolve_from(tail, target, target_alias, self.inherited.clone());
                *children = std::mem::replace(&mut self.join_sink, previous).unwrap_or_default();
                return resolved;
            }
            self.resolve_from(path, owner, alias, self.inherited.clone())
        })?;
        refs.substitute(&condition, false)
    }

    /// Python _requires_owner: recognize strict comparisons that already
    /// reject a missing owner.
    fn requires_owner(
        &self,
        owner: &TableModel,
        alias: usize,
        condition: &str,
        computed: Option<&Formula>,
    ) -> bool {
        if let Some(computed) = computed {
            // A scalar field lookup correlated by equality returns NULL when
            // no child matches. COUNT or COALESCE can still return a value.
            static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\$\w+$").unwrap());
            static KEY: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"^\$\w+\s*=\s*#THIS\.(\w+)$").unwrap());
            let select = match computed {
                Formula::Subquery(attrs) | Formula::Sql(_, attrs) => attrs.get("select"),
                _ => None,
            };
            let Some(Value::Object(select)) = select else {
                return false;
            };
            let columns = match select.get("columns") {
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => "None".to_owned(),
            };
            if !FIELD.is_match(&columns) {
                return false;
            }
            let Some(Value::String(filter)) = select.get("where") else {
                return false;
            };
            return KEY
                .captures(filter)
                .is_some_and(|key| owner.columns.contains_key(&key[1]));
        }
        let base = regex::escape(&format!("\"{}{alias}\"", self.alias_prefix));
        let comparison = format!(r#"{base}\."\w+"\s*[=<>]+\s*(?:"\w+"\."\w+"|:\w+|\d+)"#);
        Regex::new(&format!(r"(?i)^{comparison}(?:\s+AND\s+{comparison})*$"))
            .unwrap()
            .is_match(condition)
    }

    fn formula_sql<'b>(
        &'b mut self,
        alias: usize,
        name: &str,
        definition: &'b Formula,
        owner: &TableModel,
    ) -> Result<(&'b str, &'b FormulaAttrs, SqlBindings), Error> {
        match definition {
            Formula::UnsupportedVirtual(tag) if tag == "computedColumn" => {
                return Err(Error::UnsupportedFeature(format!(
                    "{}.{name}: computedColumn cannot be evaluated in a SQL expression",
                    owner.fullname
                )))
            }
            Formula::UnsupportedVirtual(tag) => {
                return Err(Error::UnsupportedFeature(format!(
                    "{tag} {name}: virtual column not supported in Rust"
                )))
            }
            Formula::Alias(_) => unreachable!("aliases are resolved before formula expansion"),
            Formula::Sql(None, _) => {
                return Err(Error::Expression(format!("sql_formula for {name}")))
            }
            Formula::Sql(Some(text), attrs) if attrs.is_empty() && !text.contains(['#', ':']) => {
                return Ok((text, attrs, self.bindings.clone()))
            }
            _ => {}
        }
        let vacant = match self.bound_formulas.entry((alias, name.into())) {
            btree_map::Entry::Occupied(entry) => {
                let (text, attrs, bindings) = entry.into_mut();
                return Ok((text, attrs, bindings.clone()));
            }
            btree_map::Entry::Vacant(entry) => entry,
        };
        let (sql, attrs) = match definition {
            Formula::Method => self.table.application_formula(&owner.fullname, name)?,
            Formula::Sql(Some(text), attrs) => (text.clone(), attrs.clone()),
            Formula::Composite(columns) => (
                virtual_columns::composite(self.table.dialect, owner, columns)?,
                FormulaAttrs::new(),
            ),
            Formula::BagItem { bag, path, dtype } => {
                virtual_columns::bag_item(self.table.dialect, bag, path, dtype)?
            }
            Formula::Subquery(attrs) => ("#default".into(), attrs.clone()),
            _ => unreachable!("only formulas with local bindings require a cache"),
        };
        let values: IndexMap<_, _> = attrs
            .iter()
            .filter_map(|(k, v)| {
                k.strip_prefix("var_")
                    .map(|name| (name.to_owned(), v.clone()))
            })
            .collect();
        let bindings = if values.is_empty() {
            self.bindings.clone()
        } else {
            self.bindings.child(&values, "f")?
        };
        let (sql, attrs, bindings) = vacant.insert((sql, attrs, bindings));
        Ok((sql, attrs, bindings.clone()))
    }

    /// Infer the dtype of an expression whose references are already resolved.
    fn infer_dtype(
        &self,
        sql: &str,
        references: &FieldReferences,
        dtypes: &BTreeMap<String, String>,
        slots: &[Option<String>],
        bindings: &SqlBindings,
    ) -> Result<Option<String>, Error> {
        let reference = |token: &str| dtypes.get(references.paths.get(token)?).cloned();
        let parameters = bindings.params.borrow();
        let inference = inference::Inference {
            dialect: self.table.dialect,
            references: &reference,
            slots,
            parameters: &parameters,
        };
        inference.checked(sql)
    }

    /// Expand formula dependencies in the same join context as direct references.
    fn resolve_field(&mut self, expression: &str) -> Result<String, Error> {
        if let Kind::Derived(d) = self.kind {
            let name = expression.strip_prefix('$').unwrap_or(expression);
            if let Some((head, tail)) = name.split_once('.').filter(|_| name.starts_with('@')) {
                let (model, alias) = self.projected_join(d, &head[1..])?;
                return self.resolve_from(tail, model, alias, self.inherited.clone());
            }
            if !d.exposes(name) {
                return Err(Error::Composition(format!(
                    "Column {name} is not exposed by the inner query"
                )));
            }
            self.value_type = d
                .exposed(name)
                .and_then(|column| inference::scalar_dtype(std::slice::from_ref(column)));
            return Ok(format!("\"{}0\".{}", self.alias_prefix, ident(name)?));
        }
        self.resolve_from(expression, self.root, 0, self.inherited.clone())
    }

    fn owner_column(&self, model: &TableModel, alias: usize, name: &str) -> Result<String, Error> {
        if let Kind::Derived(d) = self.kind {
            if alias == 0 && std::ptr::eq(model, self.root) {
                return d.root_field(model, name);
            }
        }
        model.column(name)
    }

    fn resolve_from(
        &mut self,
        expression: &str,
        mut model: &'a TableModel,
        mut alias: usize,
        mut active: Active<'a>,
    ) -> Result<String, Error> {
        let mut reference = expression.to_owned();
        // The first declaration on an alias chain has priority.
        let mut declared = None;
        loop {
            let (path, name) = field_reference(&reference)?;
            if let Some(path) = path {
                let pathlist: Vec<&str> = path.split('.').collect();
                (alias, model) = self.find_relation_alias(&pathlist, model, alias)?;
            }
            if declared.is_none() {
                declared = model.declared_dtype(name).cloned();
            }
            let Some(definition) = model.formulas.get(name) else {
                self.value_type = declared;
                self.current
                    .field(model, format!("{}{alias}", self.alias_prefix), name);
                return Ok(format!(
                    "\"{}{alias}\".{}",
                    self.alias_prefix,
                    self.owner_column(model, alias, name)?
                ));
            };
            if let Some(field) = many::pivot::local_year(model, name) {
                let value = self.resolve_from(field, model, alias, active)?;
                self.value_type = declared;
                return Ok(many::pivot::date_part("YEAR", &value, self.table.dialect));
            }
            if !active.insert((model.fullname.as_str(), name.to_owned())) {
                return Err(Error::CyclicFormula(name.into()));
            }
            if let Formula::Alias(path) = definition {
                reference.clone_from(path);
                continue;
            }
            let dialect = self.table.dialect;
            let (formula, attrs, bindings) = self.formula_sql(alias, name, definition, model)?;
            let formula = crate::sql_parameters::flatten_comments(formula, dialect)?.into_owned();
            let attrs = attrs.clone();
            let mut calls = BTreeMap::new();
            let mut formula =
                self.formula_expression(&formula, model, &mut calls, name, &bindings)?;
            bindings.check_sql(&[Some(&formula.text)])?;
            formula.text = bindings.substitute(&formula.text);
            let attrs = &attrs;
            let children = if matches!(definition, Formula::Subquery(_)) {
                vec![subqueries::column(dialect, attrs, &model.fullname, name)?]
            } else {
                subqueries::definitions(attrs, &formula, &format!("{}.{name}", model.fullname))?
            };
            self.current
                .record_parameters(&formula.text, self.table.dialect);
            self.current.opaque |= matches!(definition, Formula::Sql(..) | Formula::Method)
                && !formula.text.trim().strip_prefix('$').is_some_and(symbol);
            // Inference reads the formula before a child becomes dialect SQL.
            let typed_text = declared.is_none().then(|| formula.text.clone());
            let (formula, slots) =
                self.expand_children(formula, children, model, alias, &active, &bindings)?;
            // Formula bindings precede discovery. Resolve each dependency
            // once relative to its owner, before repeating it in the SQL.
            let mut refs = FieldReferences::default().raw(self.table.raw_sql);
            let formula = refs.discover(&formula);
            self.bind_inputs(&formula)?;
            macros::check(&formula)?;
            let mut dtypes = BTreeMap::new();
            refs.resolve(|path| {
                self.value_type = None;
                let sql = match calls.get(path) {
                    Some(c) => self.scalar_sql(c, model, alias, &active),
                    None => self.resolve_from(path, model, alias, active.clone()),
                }?;
                if let Some(dtype) = self.value_type.take() {
                    dtypes.insert(path.to_owned(), dtype);
                }
                Ok(sql)
            })?;
            self.value_type = match typed_text {
                Some(text) => {
                    let text = refs.discover(&text);
                    self.infer_dtype(&text, &refs, &dtypes, &slots, &bindings)?
                }
                None => declared,
            };
            return Ok(format!("( {} )", refs.substitute(&formula, true)?));
        }
    }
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
        let mut options = crate::kw! {columns:columns};
        if let Some((expr, value)) = filter {
            let name = equality(expr)?.1;
            options.push(("where", expr.into()));
            options.push(("sqlparams", serde_json::json!({(name):value}).into()));
        }
        if let Some(order) = order_by {
            options.push(("order_by", order.into()));
        }
        self.query(options)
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
        let snapshot = self.environment.snapshot();
        let bindings = SqlBindings::new(&params, None, "", self.dialect)?;
        let mut context = SelectContext::new(self, &self.model, "t".into(), &snapshot, bindings);
        if let Some(derived) = derived {
            context.kind = Kind::Derived(derived);
        }
        let mut plan = context.compile(columns, predicate, order_by, options)?.plan;
        plan.recursions = context.bindings.state().recursions.clone();
        // Child SELECTs keep their literal tokens. Restore all of them here,
        // after the last template expansion.
        regexp::restore_plan(&mut plan);
        Ok(plan)
    }
}

static QUOTED_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^"(?:[^"]|"")*"$"#).unwrap());
static SIMPLE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z_0-9]*$").unwrap());
static LOWER_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z_][a-z_0-9]*$").unwrap());

impl<'a> SelectContext<'a> {
    /// Legacy rowidx_column constructs a projection before field discovery.
    fn rowidx_column(
        &self,
        columns: &str,
        order: Option<&str>,
        group: Option<&str>,
        distinct: bool,
        offset: Option<u64>,
    ) -> Result<(String, Option<String>), Error> {
        static TERM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"(?s)^\s*"?(\w+)"?(\s+.*)?$"#).unwrap());
        let mut aliases = BTreeMap::new();
        let mut outputs = Vec::new();
        for term in terms(columns)? {
            let (expr, alias) = split_alias(term)?;
            outputs.push(expr);
            if let Some(alias) = alias {
                aliases.insert(alias.trim_matches('"'), expr);
            }
        }
        let mut keys = Vec::new();
        if let Some(order) = order {
            for term in terms(order)? {
                let mut key = term.to_owned();
                if let Some(m) = TERM.captures(term) {
                    if let Some(expr) = aliases.get(&m[1]) {
                        key = format!("{expr}{}", m.get(2).map_or("", |s| s.as_str()));
                    }
                }
                keys.push(key);
            }
        }
        let group = if distinct {
            if group.is_some() {
                return Err(Error::UnsupportedFeature(
                    "distinct with group_by cannot be numbered".into(),
                ));
            }
            Some(outputs.join(","))
        } else {
            group.map(str::to_owned)
        };
        if let Some(group) = &group {
            keys.push(group.clone());
            keys.extend(outputs.into_iter().map(str::to_owned));
        } else {
            keys.extend(self.root.physical_keys.iter().map(|key| format!("${key}")));
        }
        if keys.is_empty() {
            return Err(Error::Query(format!(
                "{}: the numbering needs an order_by or a primary key",
                self.root.fullname
            )));
        }
        let shift = offset
            .filter(|n| *n > 0)
            .map(|n| format!(" - {n}"))
            .unwrap_or_default();
        Ok((
            format!(
                r#"{columns},(row_number() OVER (ORDER BY {}) - 1{shift}) AS "_rowidx""#,
                keys.join(", ")
            ),
            group,
        ))
    }

    fn star_projection(&self, bags: bool) -> Result<String, Error> {
        let mut fields = Vec::new();
        if let Kind::Derived(d) = self.kind {
            for f in d.fields() {
                // _DerivedContext.star_columns quotes non-word output names literally.
                if f.name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    fields.push(format!("${}", f.name));
                } else {
                    let quoted = ident(&f.name)?;
                    fields.push(format!(
                        "{}.{} AS {}",
                        ident(&format!("{}0", self.alias_prefix))?,
                        quoted,
                        quoted
                    ));
                }
            }
        } else {
            let names = if bags {
                &self.root.all_columns
            } else {
                &self.root.star_columns
            };
            fields.extend(names.iter().map(|name| format!("${name}")));
        }
        Ok(fields.join(","))
    }

    /// Resolve an order which does not affect the rows in a separate scope.
    /// Joins, calls and bindings discovered here must not change the live query.
    fn validate_inactive_order(
        &self,
        sql: &str,
        retained: Option<&many::SelectedOrder>,
        columns: &str,
    ) -> Result<(), Error> {
        self.bindings.check_sql(&[Some(sql)])?;
        // The predicate may already have allocated period bounds. They are
        // private to that scope and cannot be passed back as user inputs.
        let mut inputs = self.bindings.scope().available.clone();
        inputs.retain(|name, _| !self.bindings.state().generated.contains(name));
        let bindings = SqlBindings::new(&inputs, None, "", self.table.dialect)?;
        let mut scope = SelectContext::new(
            self.table,
            self.root,
            self.alias_prefix.clone(),
            self.snapshot,
            bindings,
        );
        scope.kind = self.kind;
        scope.inherited = self.inherited.clone();
        let mut calls = BTreeMap::new();
        let text = if let Some(order) = retained {
            scope.lower_selected_order(sql, order, &mut calls)?
        } else {
            scope.search = self.search.clone();
            scope.composition = self.composition;
            let text = scope.expression(sql, "order_by", self.root, &mut calls)?;
            if let Kind::Derived(source) = scope.kind {
                projection_names::derived_order(&text, columns, source)?
            } else {
                text
            }
        };
        macros::check(&text)?;
        if retained.is_some() {
            for range in crate::sql_parameters::parameter_matches(&text, self.table.dialect, None) {
                let name = &text[range.start + 1..range.end];
                if !inputs.contains_key(name) {
                    return Err(Error::Query(format!("Missing query parameters: {name}")));
                }
            }
        }
        let mut refs = FieldReferences::default().raw(true);
        if retained.is_none() && !matches!(self.kind, Kind::Derived(_)) {
            if let Some(key) = &self.root.pkey {
                refs.paths.insert("pkey".into(), key.clone());
            }
        }
        let expression = refs.discover(&text);
        refs.resolve(|path| match calls.get(path) {
            Some(call) => scope.scalar_sql(call, self.root, 0, &self.inherited),
            None => scope.resolve_field(path),
        })?;
        refs.substitute(&expression, false)?;
        Ok(())
    }

    fn compile(
        &mut self,
        columns: &str,
        predicate: Option<&str>,
        order_by: Option<&str>,
        options: crate::query::SelectOptions,
    ) -> Result<Compiled, Error> {
        let crate::query::SelectOptions {
            numbered,
            mut policies,
            mut distinct,
            count,
            bag_fields,
            add_pkey,
            for_update,
            limit,
            offset,
            group_by,
            grouping,
            having,
            composition,
            inactive_order,
        } = options;
        self.composition = composition;
        let derived = matches!(self.kind, Kind::Derived(_));
        let group_by = group_by.filter(|g| !g.is_empty());
        let aggregate = group_by.is_some() || grouping.is_some() || distinct;
        if numbered && grouping.is_some() {
            return Err(Error::UnsupportedFeature(
                "Numbered rows are not available with rollup, cube or grouping_sets".into(),
            ));
        }
        if for_update.is_some() {
            if composition {
                return Err(Error::UnsupportedFeature(
                    "FOR UPDATE is not supported in composed reads".into(),
                ));
            }
            if aggregate {
                return Err(Error::UnsupportedFeature(
                    "for_update is incompatible with distinct or group_by".into(),
                ));
            }
        }
        if (aggregate || count) && policies.mark_deleted {
            policies.mark_deleted = false;
            policies.include_deleted = true;
        }
        // Child SELECTs and aggregates ignore the table order, as in legacy queryCompile.
        let order_by = match self.kind {
            Kind::Root if !aggregate => order_by.or(self.root.order_by.as_deref()),
            _ => order_by,
        }
        .filter(|s| !s.is_empty());
        let dialect = self.table.dialect;
        let normalize = |text| crate::sql_parameters::flatten_comments(text, dialect);
        let column_text = normalize(columns)?;
        let columns = column_text.as_ref();
        let predicate_text = predicate.map(normalize).transpose()?;
        let predicate = predicate_text.as_deref();
        let order_text = order_by.map(normalize).transpose()?;
        let order_by = order_text.as_deref();
        let group_by = group_by.as_deref().map(normalize).transpose()?;
        let having = having.as_deref().map(normalize).transpose()?;
        // Child WHERE bindings are checked in their originating scope.
        let authored_where = match self.kind {
            Kind::Child => None,
            Kind::Derived(_) if self.table.raw_sql => {
                if let Some(sql) = predicate {
                    self.bindings.check_derived_predicate(sql)?;
                }
                None
            }
            _ => predicate,
        };
        self.bindings.check_sql(&[
            Some(columns),
            authored_where,
            order_by,
            group_by.as_deref(),
            having.as_deref(),
        ])?;

        // The public query API accepts one trailing projection separator.
        let columns =
            std::borrow::Cow::Borrowed(columns.trim_end().strip_suffix(',').unwrap_or(columns));
        // Only the compatibility API applies Python whitespace folding to literals.
        let columns = if !self.table.raw_sql
            && (columns.contains(" as ")
                || columns.contains("  ")
                || columns.contains('\n')
                || columns.contains(" ,"))
        {
            std::borrow::Cow::Owned(
                columns
                    .replace("  ", " ")
                    .replace('\n', "")
                    .replace(" as ", " AS ")
                    .replace(" ,", ","),
            )
        } else {
            columns
        };
        let mut calls = BTreeMap::new();
        let predicate_text = predicate.unwrap_or_default();
        let condition = std::mem::take(&mut self.bound_condition);
        let predicate_nodes = match self.bound_predicate.take() {
            Some(nodes) => nodes,
            None => crate::asql_grammar::parse(predicate_text, "where")?,
        };
        if dialect == crate::Dialect::Postgres {
            self.bind_search(predicate_text, &predicate_nodes.children)?;
            self.bind_search(predicate_text, &condition)?;
        }
        let mut evaluate_bag_columns = Vec::new();
        let cached = match self.kind {
            Kind::Derived(source) => source
                .fields()
                .iter()
                .find_map(|f| f.computed.as_ref().map(|plan| (source, plan))),
            _ => None,
        };
        let star: Vec<String> = cached
            .map(|(source, p)| {
                source
                    .fields()
                    .iter()
                    .filter(|c| !p.hidden.contains(&c.name))
                    .map(|c| c.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let application = if matches!(self.kind, Kind::Root) || cached.is_some() {
            computed::Plan::project(
                self.root,
                &columns,
                aggregate,
                if cached.is_some() {
                    &star
                } else if bag_fields || for_update.is_some() {
                    &self.root.all_columns
                } else {
                    &self.root.star_columns
                },
                cached.map(|(_, p)| p),
                [
                    ("WHERE", predicate),
                    ("ORDER BY", order_by),
                    ("GROUP BY", group_by.as_deref()),
                    ("HAVING", having.as_deref()),
                ],
            )?
        } else {
            None
        };
        if application.is_some() {
            if composition && !count && cached.is_none() {
                return Err(Error::UnsupportedFeature(
                    "computedColumn cannot be embedded in a SQL source".into(),
                ));
            }
            self.bound_projection = None;
        }
        let (columns, aggregates) = self.projections(
            application
                .as_ref()
                .map_or(columns.as_ref(), |p| p.0.as_str()),
            &mut calls,
            &mut evaluate_bag_columns,
            bag_fields || for_update.is_some(),
        )?;
        let columns = columns.trim();
        // Lower authored clauses before SQL-producing macros. Their generated
        // text must not be interpreted a second time as Asqueel syntax.
        let mut environment_keys = std::collections::BTreeSet::new();
        let expanded = self.lower_expression(
            predicate_text,
            &predicate_nodes,
            self.root,
            &mut calls,
            Some(&mut environment_keys),
            &condition,
        )?;
        if let Some(order) = inactive_order.as_deref() {
            self.validate_inactive_order(&normalize(order)?, None, columns)?;
        }
        let order_text = match (
            order_by,
            self.bound_order.take().filter(|_| self.table.raw_sql),
        ) {
            (Some(s), Some(order)) => Some(self.lower_selected_order(s, &order, &mut calls)?),
            (Some(s), None) => Some(self.expression(s, "order_by", self.root, &mut calls)?),
            (None, Some(order)) => {
                self.validate_inactive_order(&order.sql, Some(&order), columns)?;
                None
            }
            (None, None) => None,
        };

        let order_by = order_text.as_deref();
        let mut group_by = group_by
            .as_deref()
            .filter(|s| *s != "*")
            .map(|s| match &self.projected_group {
                Some(group) => {
                    self.lower_expression(s, &group.clause, self.root, &mut calls, None, &[])
                }
                None => self.expression(s, "group_by", self.root, &mut calls),
            })
            .transpose()?;
        let having = having
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| self.expression(s, "having", self.root, &mut calls))
            .transpose()?;
        let order_by = if count { None } else { order_by };
        let mut selected = std::borrow::Cow::Borrowed(columns);
        let order_by = if numbered {
            let (numbered_columns, group) =
                self.rowidx_column(columns, order_by, group_by.as_deref(), distinct, offset)?;
            selected = numbered_columns.into();
            group_by = group;
            distinct = false;
            Some(r#""_rowidx""#)
        } else {
            order_by
        };
        if count {
            if grouping.is_some() && distinct {
                // Different sets can give equal rows. Count the authored projection.
            } else if let Some(group) = group_by.as_deref() {
                selected = group.into();
            } else if grouping.is_some() {
                selected = "0 AS gnr_empty_group".into();
            } else if !distinct {
                selected = r#"count(*) AS "gnr_row_count""#.into();
            }
        } else if add_pkey && !aggregate {
            if let Some(key) = &self.root.pkey {
                selected = format!(r#"{columns},${key} AS "pkey""#)
                    .trim_start_matches(',')
                    .to_owned()
                    .into();
            }
        }
        let columns = selected.as_ref();
        if columns.is_empty() {
            return Err(Error::Query("SELECT needs result columns".into()));
        }
        // _DerivedContext.select_policies returns the clauses unchanged.
        let (columns, predicate) = if derived {
            (columns.to_owned(), expanded)
        } else {
            self.table.select_policies(
                self.root,
                columns,
                Some(&expanded),
                &policies,
                self.snapshot,
                &mut environment_keys,
            )?
        };
        // Period and policy decisions affect SQL even when no placeholder
        // survives. Child scopes share this allocator with their parent.
        self.bindings
            .track_context(environment_keys.iter().cloned());
        // Discover the fields in all five clauses before substituting any
        // bindings. A field-valued WHERE input is embedded in its own scope.

        let alias_order = if let (Kind::Derived(d), Some(order)) = (self.kind, order_by) {
            Some(projection_names::derived_order(order, &columns, d)?)
        } else {
            None
        };
        let order_by = alias_order.as_deref().or(order_by);
        for clause in [
            Some(columns.as_str()),
            Some(predicate.as_str()),
            order_by,
            group_by.as_deref(),
            having.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            macros::check(clause)?;
        }
        let projected_terms = terms(&columns)?.len();
        // Python select_plan: one FieldReferences for the five clauses of this SELECT.
        let mut references = if derived {
            FieldReferences::default()
        } else {
            FieldReferences::new(vec![
                self.root.columns.keys().cloned().collect(),
                self.root.formulas.keys().cloned().collect(),
                aggregates.keys().chain(calls.keys()).cloned().collect(),
            ])
        }
        .raw(self.table.raw_sql);
        if let Some(key) = self.root.pkey.as_deref().filter(|_| !derived) {
            references.paths.insert("pkey".to_owned(), key.to_owned());
        }
        let columns = references.discover(&columns);
        let mut filter = None;
        if !predicate.is_empty() {
            let (predicate, consumed) = self.embed_where_parameters(&predicate, |value| {
                self.expression(value, "where", self.root, &mut calls)
            })?;
            for name in consumed {
                if self.bindings.scope().inputs.contains(&name) {
                    self.bindings.consumed.borrow_mut().insert(name);
                }
            }
            filter = Some(references.discover(&predicate));
        }
        let order_by = order_by.map(|s| references.discover(s));
        let group = group_by.as_deref().map(|s| references.discover(s));
        let having = having.as_deref().map(|s| references.discover(s));
        let columns = self.bindings.substitute(&columns);
        let filter = filter.map(|s| self.bindings.substitute(&s));
        let order_by = order_by.map(|s| self.bindings.substitute(&s));
        let group = group.map(|s| self.bindings.substitute(&s));
        let having = having.map(|s| self.bindings.substitute(&s));
        for clause in [
            Some(&columns),
            filter.as_ref(),
            order_by.as_ref(),
            group.as_ref(),
            having.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            self.bind_inputs(clause)?;
        }
        let mut many_names = IndexMap::new();
        let mut recorded = BTreeMap::new();
        let mut value_types = BTreeMap::new();
        references.resolve(|path| {
            self.current = dependencies::Reference {
                path: path.into(),
                ..Default::default()
            };
            self.value_type = None;
            let sql = match aggregates.get(path) {
                Some(aggregate) => {
                    let (sql, name) = self.compile_aggregate(aggregate)?;
                    many_names.insert(path.to_owned(), MeasureName::Name(name));
                    Ok(sql)
                }
                None => {
                    if let Some(call) = calls.get(path) {
                        let name = if matches!(self.kind, Kind::Child)
                            && !self.composition
                            && call.name == MeasureName::RequiresAlias
                        {
                            MeasureName::Name(path.to_owned())
                        } else {
                            call.name.clone()
                        };
                        many_names.insert(path.to_owned(), name);
                        self.scalar_sql(call, self.root, 0, &self.inherited.clone())
                    } else {
                        self.resolve_field(path)
                    }
                }
            }?;
            if let Some(dtype) = self.value_type.take() {
                value_types.insert(path.to_owned(), dtype);
            }
            // T-SQL forbids a subquery in an aggregate operand (error 130).
            // A SELECT without FROM contributes exactly one value per input
            // row, including NULL when a correlated selector finds no row.
            let sql = if dialect == crate::Dialect::Mssql
                && calls.get(path).is_some_and(|call| call.aggregate_operand)
            {
                let alias = format!(
                    "{}_operand_{}",
                    self.alias_prefix,
                    self.scalar_sources.len()
                );
                let value = dialects::project(sql)?;
                self.scalar_sources
                    .push(format!("\n CROSS APPLY (SELECT {value} AS v) AS {alias}"));
                format!("{alias}.v")
            } else {
                sql
            };
            if calls.contains_key(path) || aggregates.contains_key(path) {
                if let Some(first) = self.current.many.first() {
                    self.current.path = first.path.clone();
                }
            }
            recorded.insert(path.to_owned(), std::mem::take(&mut self.current));
            Ok(sql)
        })?;
        let mut dependencies = dependencies::SelectDependencies {
            source: self.root.fullname.clone(),
            limit,
            offset,
            distinct,
            locked: for_update.is_some(),
            outer_paths: self.outer_paths.iter().cloned().collect(),
            kind: "select".into(),
            ..Default::default()
        };
        for (name, sql) in [
            ("select", Some(columns.as_str())),
            ("where", filter.as_deref()),
            ("group_by", group.as_deref()),
            ("having", having.as_deref()),
            ("order_by", order_by.as_deref()),
        ] {
            dependencies.clause(
                name,
                sql.unwrap_or_default(),
                &references,
                &recorded,
                dialect,
            );
        }
        // Python _TreeContext.projection.
        let mut names: IndexMap<String, MeasureName> = references
            .paths
            .iter()
            .filter(|(_, path)| path.starts_with('@'))
            .map(|(field, path)| (field.clone(), MeasureName::Name(path_name(path))))
            .collect();
        names.extend(many_names);
        let mut result_columns = Vec::new();
        let mut aliases = std::collections::BTreeMap::new();
        let mut complete = true;
        let mut projection = Vec::new();
        let mut bits = HashSet::new();
        if dialect == crate::Dialect::Mssql {
            for (field, path) in &references.paths {
                if calls.contains_key(path) || aggregates.contains_key(path) {
                    continue;
                }
                if let Some(sql) = references.resolved.get(field) {
                    if sql.starts_with('"') {
                        let column = self.result_column(field, Some(path))?;
                        if column.dtype.as_deref() == Some("B")
                            && column.typing != inference::Typing::Inferred
                        {
                            bits.insert(sql.clone());
                        }
                    }
                }
            }
        }
        let mut clauses = String::new();
        let render = |clause: &String| references.substitute(clause, false);
        let mut filter_sql = match &filter {
            Some(filter) => dialects::conditions(render(filter)?, &bits, true),
            None => String::new(),
        };
        let required =
            if self.table.raw_sql && !aggregate && group.is_none() && having.is_none() && !numbered
            {
                direct_exists::required(predicate_text, &predicate_nodes)
            } else {
                None
            };
        let consider_flags = self.table.raw_sql
            && !aggregate
            && !count
            && !numbered
            && !self.collection
            && !self.physical_rows
            && self.joins.is_empty()
            && self.scalar_sources.is_empty()
            && self.measures.is_empty()
            && bits.is_empty()
            && !matches!(self.kind, Kind::Child)
            && for_update.is_none()
            && having.is_none()
            && group.is_none()
            && calls.values().any(many::Scalar::is_exists)
            && filter
                .as_ref()
                .is_some_and(|s| s.to_ascii_uppercase().contains("OR"));
        let mut slots = Vec::new();
        let mut constants = Vec::new();
        // The alias dictionary describes authored projections only. Names
        // assigned by projection_columns belong to the result metadata.
        if self.table.raw_sql && matches!(self.kind, Kind::Root) {
            for term in split_sql(&columns, ",")? {
                let (expr, alias) = split_alias(term.trim())?;
                if let Some(label) = alias {
                    let label = label
                        .strip_prefix('"')
                        .and_then(|v| v.strip_suffix('"'))
                        .unwrap_or(label);
                    aliases.insert(label.replace("\"\"", "\""), expr.to_owned());
                }
            }
        }
        for column in projection_columns(&columns, ident, &names, self.table.raw_sql)? {
            let parts = split_sql(&column, " AS ")?;
            let mut item = None;
            if parts.len() == 2 {
                let (value, name) = (parts[0].trim(), parts[1].trim());
                let name = if QUOTED_NAME.is_match(name) {
                    Some(name[1..name.len() - 1].replace("\"\"", "\""))
                } else if self.composition && SIMPLE_NAME.is_match(name) {
                    // The outer SELECT of a composition sees the name as the backend stores it.
                    Some(self.table.compiler().output_name(name))
                } else if LOWER_NAME.is_match(name) {
                    Some(name.to_owned())
                } else {
                    None
                };
                if let Some(name) = name {
                    let path = value
                        .strip_prefix('$')
                        .filter(|field| symbol(field))
                        .and_then(|field| references.paths.get(field))
                        .filter(|path| {
                            !aggregates.contains_key(*path) && !calls.contains_key(*path)
                        })
                        .map(String::as_str);
                    let mut result = self.result_column(&name, path)?;
                    if let Some(path) = path {
                        if result.typing == inference::Typing::Assumed {
                            if let Some(dtype) = value_types.get(path) {
                                result.dtype = Some(dtype.clone());
                                result.typing = inference::Typing::Inferred;
                            }
                        }
                    } else {
                        if let Some(selected) = value
                            .strip_prefix('$')
                            .and_then(|token| calls.get(token))
                            .and_then(|call| call.origin.borrow().clone())
                        {
                            result = selected;
                            result.name = name;
                        } else {
                            let sql = references.substitute(value, true)?;
                            result.dtype =
                                dialects::expression_type(&sql, dialect).map(str::to_owned);
                            if result.dtype.is_none() {
                                result.dtype = self.infer_dtype(
                                    value,
                                    &references,
                                    &value_types,
                                    &[],
                                    &self.bindings,
                                )?;
                                result.typing = inference::Typing::Inferred;
                            }
                        }
                    }
                    item = Some(result);
                }
            }
            match item {
                Some(item) => result_columns.push(item),
                // Partial metadata cannot be matched reliably to cursor positions.
                None => complete = false,
            }
            // ANSI_QUOTES and QUOTED_IDENTIFIER allow reserved output names.
            let column = if matches!(dialect, crate::Dialect::Mysql | crate::Dialect::Mssql)
                && parts.len() == 2
                && SIMPLE_NAME.is_match(parts[1].trim())
            {
                format!("{} AS {}", parts[0].trim_end(), ident(parts[1].trim())?)
            } else {
                column
            };
            let resolved = references.substitute(&column, true)?;
            if let Some(sign) = required {
                if let Some(literal) = direct_exists::literal(
                    &column,
                    &filter_sql,
                    sign,
                    dialect,
                    &calls,
                    &references,
                )? {
                    constants.push((projection.len(), literal));
                }
            }
            if consider_flags {
                slots.push(column);
            }
            projection.push(if dialect == crate::Dialect::Mssql {
                dialects::project(dialects::conditions(resolved, &bits, false))?
            } else {
                resolved
            });
        }
        if !complete {
            if result_columns.iter().any(|col| col.encrypted.is_some()) {
                return Err(Error::Query(
                    "Name every result column when selecting encrypted fields".into(),
                ));
            }
            result_columns.clear();
        }
        if cached.is_some() {
            for field in &mut result_columns {
                field.computed = None;
            }
        }
        if let Some((_, plan)) = application {
            if !count {
                plan.attach(self.root, &mut result_columns)?;
            }
        }
        if !filter_sql.is_empty() {
            clauses.push_str(&format!("\nWHERE {filter_sql}"));
        }
        let mut group_sql = group.as_ref().map(render).transpose()?;
        let mut grouping_keys = Vec::new();
        if let Some(plan) = &grouping {
            if let Some(keys) = &group_sql {
                grouping_keys.extend(terms(keys)?.into_iter().map(str::to_owned));
            }
            group_sql = Some(plan.native(&grouping_keys)?);
        }
        // GROUPING with two or more dimensions has another name on SQL Server.
        let masks = |sql: String| {
            if grouping.as_ref().is_some_and(|p| !p.expand_total(dialect))
                && dialect == crate::Dialect::Mssql
            {
                grouping::grouping_id(&sql)
            } else {
                Ok(sql)
            }
        };
        if grouping.is_some() {
            projection = projection
                .into_iter()
                .map(masks)
                .collect::<Result<_, _>>()?;
        }
        if let Some(group) = &group_sql {
            clauses.push_str(&format!("\nGROUP BY {group}"));
        }
        let having_sql = having
            .as_ref()
            .map(render)
            .transpose()?
            .map(masks)
            .transpose()?
            .map(|sql| dialects::conditions(sql, &bits, true));
        if let Some(h) = &having_sql {
            clauses.push_str(&format!("\nHAVING {h}"));
        }
        let order_sql = order_by
            .as_ref()
            .map(render)
            .transpose()?
            .map(masks)
            .transpose()?
            .unwrap_or_default();
        let order_sql = if dialect == crate::Dialect::Mssql && !order_sql.is_empty() {
            dialects::predicate_order(&order_sql)?
        } else {
            order_sql
        };
        let rank = if self.ordered_text
            && matches!(dialect, crate::Dialect::Mysql | crate::Dialect::Mssql)
        {
            // Some dialects require a constant separator. Number the selected
            // rows so each row after the first can supply its own separator.
            let order = if order_sql.is_empty() {
                "(SELECT NULL)".to_owned()
            } else {
                dialects::order(order_sql.clone(), dialect, &projection, false)?.0
            };
            format!(", ROW_NUMBER() OVER (ORDER BY {order}) AS asq_pos")
        } else if self.collection
            && self.table.raw_sql
            && dialect == crate::Dialect::DuckDb
            && !order_sql.is_empty()
        {
            self.collection_order.prepare(&order_sql, &projection)?
        } else {
            String::new()
        };
        let consumer_order = if matches!(self.kind, Kind::Child)
            || self.source_sql.is_some()
            || matches!(self.kind, Kind::Derived(_))
            || self.physical_rows
        {
            // Window keys need the dialect's NULL emulation, but never
            // the projection ordinals that are valid only in the outer sort.
            dialects::order(order_sql.clone(), dialect, &projection, false)?.0
        } else {
            String::new()
        };
        let order_sql = if self.table.raw_sql && !result_columns.is_empty() && !order_sql.is_empty()
        {
            projection_names::projected_order(&order_sql, &projection, distinct)?
        } else {
            order_sql
        };
        let rewritten = grouping
            .as_ref()
            .filter(|plan| grouping::rewrites(dialect) || plan.expand_total(dialect))
            .map(|plan| (plan, order_sql.clone()));
        // Match ORDER BY against the original expression before folding its slot.
        for (index, literal) in constants {
            projection[index] = literal;
        }
        let (order_sql, outer_sort) = dialects::order(
            order_sql,
            dialect,
            &projection,
            distinct && self.table.raw_sql,
        )?;
        let shared = if consider_flags && !outer_sort && !result_columns.is_empty() {
            self.share_exists(shared_exists::Request {
                columns: &slots,
                filter: filter.as_deref().unwrap_or_default(),
                order: &order_sql,
                paged: limit.is_some() || offset.is_some(),
                calls: &calls,
                references: &references,
            })
        } else {
            None
        };
        let flag_source = shared.map(|plan| {
            projection = plan.projection;
            filter_sql = plan.filter;
            clauses = format!("\nWHERE {filter_sql}");
            plan.source
        });
        let has_order = !order_sql.is_empty();
        if has_order && !outer_sort {
            clauses.push_str(&format!("\nORDER BY {order_sql}"));
        }
        let mut replacements = Vec::new();
        if !self.measures.is_empty() {
            let uses = [
                projection.join(",\n"),
                filter_sql.clone(),
                group_sql.clone().unwrap_or_default(),
                order_sql.clone(),
            ]
            .join(" ");
            replacements = self.render_measures(
                &uses,
                group_sql.is_some() || having_sql.is_some() || for_update.is_some(),
            );
        }
        if !self.sources.is_empty() || self.direct.has_reads() || !self.buckets.is_empty() {
            let enabled = flag_source.is_none()
                && !count
                && !aggregate
                && !numbered
                && !distinct
                && !self.collection
                && !self.physical_rows
                && group_sql.is_none()
                && having_sql.is_none()
                && for_update.is_none()
                && !outer_sort;
            let uses = format!("{} {}", projection.join(" "), clauses);
            let (joins, leaves) = self.direct.lower(
                dialect,
                &uses,
                enabled && !self.joins.values().any(|j| j.contains('\0')),
            );
            self.scalar_sources.extend(joins);
            replacements.extend(leaves);
            let all_owners = filter_sql.is_empty()
                && limit.is_none()
                && offset.is_none()
                && self.join_order.is_empty();
            let (joins, leaves) = self.buckets.lower(
                dialect,
                &uses,
                enabled && (dialect != crate::Dialect::Sqlite || all_owners),
            );
            self.scalar_sources.extend(joins);
            replacements.extend(leaves);
            // A filter on the collection itself consumes the ranked result.
            // It must not be evaluated inside the owner's eligibility scan.
            let eligible = if limit.is_some() || offset.is_some() || !self.join_order.is_empty() {
                None
            } else if filter_sql.contains("\0collection")
                && !filter_sql.to_ascii_uppercase().contains(" AND ")
            {
                Some("")
            } else {
                (shared_sources::stable(&filter_sql)
                    && !filter_sql.to_ascii_uppercase().contains("SELECT"))
                .then_some(filter_sql.as_str())
            };
            let (joins, leaves) = self.sources.lower(dialect, &uses, enabled, eligible);
            self.scalar_sources.extend(joins);
            replacements.extend(leaves);
        }
        let rendered = if self.physical_rows {
            format!("\"{}0\".*", self.alias_prefix)
        } else {
            projection.join(",\n") + &rank
        };
        // PostgreSQL rejects FOR UPDATE on an aggregate. Lock the matching
        // physical rows first, then count them. Keep pagination on the count
        // result, exactly as for count() without a lock.
        let locked_count = count && for_update.is_some() && dialect == crate::Dialect::Postgres;
        let mut sql = if let Some(source) = flag_source {
            format!(
                "SELECT {rendered}\n FROM ({source}) AS \"{}0\"{clauses}",
                self.alias_prefix
            )
        } else if locked_count {
            let rows = self.render("1", &clauses, true)?;
            let mode = for_update.as_deref().unwrap_or_default();
            let suffix = if mode.is_empty() {
                String::new()
            } else {
                format!(" {mode}")
            };
            format!(
                "SELECT {rendered} FROM ({rows}\nFOR UPDATE OF {}0{suffix}) AS locked_rows",
                self.alias_prefix
            )
        } else if let Some((plan, order)) = rewritten {
            let expand = |text: &str| {
                replacements
                    .iter()
                    .fold(text.to_owned(), |text, (token, value)| {
                        text.replace(token.as_str(), value)
                    })
            };
            let filter = if filter_sql.is_empty() {
                String::new()
            } else {
                format!("\nWHERE {filter_sql}")
            };
            let report = grouping::Report {
                dialect,
                prefix: &self.alias_prefix,
                keys: grouping_keys.iter().map(|key| expand(key)).collect(),
                projection: projection.iter().map(|column| expand(column)).collect(),
                having: having_sql.as_deref().map(expand),
                order: expand(&order),
                distinct,
            };
            plan.rewrite(&report, |columns| self.render(columns, &filter, false))?
        } else {
            self.render(&rendered, &clauses, for_update.is_some())?
        };
        if distinct && !rank.is_empty() {
            // DuckDB needs an internal rank to order a correlated collection
            // by an unprojected expression. Deduplicate only the requested
            // fields, before applying the page, keeping the first sorted row.
            let keys = (1..=projection.len())
                .map(|index| index.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            sql.insert_str("SELECT ".len(), &format!("DISTINCT ON ({keys}) "));
        } else if distinct {
            sql.insert_str("SELECT ".len(), "DISTINCT ");
        }
        if outer_sort {
            sql = format!("SELECT * FROM ({sql}) AS ordered_rows\nORDER BY {order_sql}");
        }
        let offset = offset.filter(|n| *n > 0);
        let mut limit = limit.filter(|n| *n > 0);
        if dialect == crate::Dialect::Mssql {
            if let Some(skip) = offset {
                if !has_order {
                    sql.push_str("\nORDER BY (SELECT NULL)")
                }
                sql.push_str(&format!("\nOFFSET {skip} ROWS"));
                if let Some(n) = limit {
                    sql.push_str(&format!("\nFETCH NEXT {n} ROWS ONLY"))
                }
            } else if let Some(n) = limit {
                sql.insert_str(
                    if distinct && !outer_sort {
                        "SELECT DISTINCT ".len()
                    } else {
                        "SELECT ".len()
                    },
                    &format!("TOP ({n}) "),
                );
            } else if (self.composition || self.ordered_text) && has_order {
                // SQL Server requires TOP or OFFSET when this ordered read
                // becomes the source of a count. Keep the sort and bindings.
                sql.push_str("\nOFFSET 0 ROWS");
            }
        } else {
            if offset.is_some() && limit.is_none() {
                limit = match dialect {
                    crate::Dialect::Sqlite => Some(i64::MAX as u64),
                    crate::Dialect::Mysql => Some(u64::MAX),
                    _ => None,
                };
            }
            if let Some(n) = limit {
                sql.push_str(&format!("\nLIMIT {n}"))
            }
            if let Some(n) = offset {
                sql.push_str(&format!("\nOFFSET {n}"))
            }
        }
        // Python adapter compileSql: PostgreSQL locks the main table; SQLite
        // accepts only for_update=True and emits no clause.
        if let Some(mode) = &for_update {
            if dialect == crate::Dialect::DuckDb {
                return Err(Error::UnsupportedFeature(
                    "DuckDB does not support row locks (for_update)".into(),
                ));
            }
            if dialect == crate::Dialect::Mssql && !mode.is_empty() {
                return Err(Error::UnsupportedFeature(format!(
                    "for_update={mode} is not available on SQL Server"
                )));
            }
            if matches!(dialect, crate::Dialect::Postgres | crate::Dialect::Mysql) && !locked_count
            {
                sql.push_str(&format!("\nFOR UPDATE OF {}0", self.alias_prefix));
                if !mode.is_empty() {
                    sql.push(' ');
                    sql.push_str(mode);
                }
            } else if dialect == crate::Dialect::Sqlite && !mode.is_empty() {
                return Err(Error::UnsupportedFeature(format!(
                    "for_update={mode} is not available on SQLite"
                )));
            }
        }
        // Python select_plan: the lock column is the first physical key,
        // or the first physical column of a table without a key.
        let mut lock_column = None;
        if for_update.is_some() && !self.root.columns.is_empty() {
            let names = if self.root.pkey.is_some() {
                &self.root.physical_keys
            } else {
                &self.root.all_columns
            };
            lock_column = Some(self.root.column(&names[0])?);
        }
        let lock_table = match self.kind {
            Kind::Derived(_) => None,
            _ => Some(self.root.qualified_name()?),
        };
        let mut order_sql = order_sql;
        let mut having_sql = having_sql;
        for (token, value) in &replacements {
            order_sql = order_sql.replace(token, value);
            for text in group_sql
                .iter_mut()
                .chain(having_sql.iter_mut())
                .chain(aliases.values_mut())
            {
                *text = text.replace(token, value);
            }
            sql = sql.replace(token, value);
            filter_sql = filter_sql.replace(token, value);
            for column in &mut projection {
                *column = column.replace(token, value);
            }
        }
        // The enclosing SELECT contains each child, so it checks them too.
        if !matches!(self.kind, Kind::Child) {
            windows::validate(&sql, dialect, || {
                (self.joins.is_empty() && self.scalar_sources.is_empty()).then(|| match self.kind {
                    Kind::Derived(rows) => rows
                        .fields()
                        .iter()
                        .map(|field| field.name.to_lowercase())
                        .collect(),
                    _ => self
                        .root
                        .columns
                        .values()
                        .map(|name| name.to_lowercase())
                        .collect(),
                })
            })?;
        }
        if sql.contains(":env_") {
            for m in crate::sql_parameters::parameter_matches(&sql, self.table.dialect, None) {
                let name = &sql[m.start + 1..m.end];
                if let Some(key) = name.strip_prefix("env_") {
                    self.bindings
                        .params
                        .borrow_mut()
                        .entry(name.to_string())
                        .or_insert_with(|| {
                            environment_keys.insert(key.to_string());
                            self.snapshot.get(key).cloned().unwrap_or(Value::Null)
                        });
                    if self.bindings.scope().inputs.contains(name) {
                        self.bindings.consumed.borrow_mut().insert(name.to_owned());
                    }
                }
            }
        }
        environment_keys.append(&mut self.environment_keys);
        self.bindings.track_context(
            environment_keys
                .iter()
                .filter(|k| self.snapshot.get(*k).is_some_and(Value::is_array))
                .cloned(),
        );
        let context = self
            .bindings
            .state()
            .context_keys
            .iter()
            .map(|k| {
                use crate::environment::ContextKey;
                let value = match k {
                    ContextKey::Live(name) => self.snapshot.get(name),
                    ContextKey::Literal(name) => {
                        self.table.environment.literals(self.snapshot).get(name)
                    }
                };
                (k.clone(), value.cloned())
            })
            .collect();
        let input_parameters: Vec<_> = self.bindings.consumed.borrow().iter().cloned().collect();
        let local_parameters: Vec<_> = self.bindings.state().generated.iter().cloned().collect();
        let resolved = (self.table.raw_sql && matches!(self.kind, Kind::Root)).then(|| {
            let joins: Vec<_> = self
                .join_order
                .iter()
                .map(|idx| &self.joins[*idx])
                .chain(self.scalar_sources.iter())
                .collect();
            let mut clauses = serde_json::json!({
                "columns": projection.join(",\n"), "where": filter_sql, "joins": joins,
                "group_by": group_sql, "having": having_sql, "order_by": order_sql,
                "distinct": distinct, "limit": limit, "offset": offset,
                "paths": references.paths, "aliases": aliases,
                "calendar_dates": self.bindings.state().calendar_dates,
            });
            if dialect == crate::Dialect::Postgres && !local_parameters.is_empty() {
                let slots = self.bindings.constant_slots();
                if !slots.is_empty() {
                    clauses["constant_slots"] = serde_json::json!(slots);
                }
            }
            Box::new(clauses)
        });
        Ok(Compiled {
            has_joins: !self.joins.is_empty(),
            has_group: group_sql.is_some() || having_sql.is_some(),
            has_order,
            ordering: consumer_order,
            grouping: group_sql,
            having: having_sql,
            projection,
            filter: filter_sql,
            plan: crate::SelectPlan {
                clauses: resolved,
                recursions: Default::default(),
                dependencies,
                scoped: None,
                warnings: Vec::new(),
                for_update,
                lock_table,
                lock_column,
                evaluate_bag_columns,
                environment_keys,
                context,
                input_parameters,
                sql,
                params: self.bindings.params.borrow().clone(),
                local_parameters,
                columns: result_columns,
                projected_terms,
            },
        })
    }

    /// Python result_column, for the root model or for the rows of an inner query.
    fn result_column(&self, name: &str, path: Option<&str>) -> Result<ResultColumn, Error> {
        let Some(path) = path else {
            return Ok(ResultColumn {
                name: name.into(),
                ..Default::default()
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
        let mut result = self.column_metadata(model, tail)?;
        result.name = name.into();
        result.path = Some(path.into());
        Ok(result)
    }

    /// AliasColumnWrapper merges labels and dtype over the original column.
    /// The original supplies the full name and encryption mode.
    fn column_metadata(
        &self,
        mut model: &'a TableModel,
        path: &str,
    ) -> Result<ResultColumn, Error> {
        let path = path.trim_start_matches('$');
        let (steps, name) = path
            .rsplit_once('.')
            .map_or((None, path), |(s, n)| (Some(s), n));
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
            .or_else(|| model.virtual_dtypes.get(name));
        let mut result = if let Some(Formula::Alias(target)) = model.formulas.get(name) {
            self.column_metadata(model, target)?
        } else {
            ResultColumn {
                source: Some(format!("{}.{name}", model.fullname)),
                encrypted: model.encryption.get(name).cloned(),
                dtype: Some("T".into()),
                ..Default::default()
            }
        };
        if let Some(dtype) = dtype {
            result.dtype = Some(dtype.clone());
            result.typing = if model.undeclared.contains(name) {
                inference::Typing::Assumed
            } else {
                inference::Typing::Known
            };
        }
        if let Some(labels) = model.labels.get(name) {
            result.ui.extend(labels.clone());
        }
        Ok(result)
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
            self.join_order.push(alias - 1);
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
        bindings: &SqlBindings,
        active: &Active<'a>,
        scalar: Option<&many::Scalar>,
    ) -> Result<String, Error> {
        let owner_alias = format!("{}{alias}", self.alias_prefix);
        let target = self.table.relation_target(&definition.table)?;
        self.table.require_columns(&target.fullname)?;
        let mut child = SelectContext::new(
            self.table,
            target,
            format!("{owner_alias}_t"),
            self.snapshot,
            bindings.child(&definition.locals, "s")?,
        );
        child.kind = Kind::Child;
        child.bound_projection = definition.projection.clone();
        child.ordered_text = matches!(definition.mode, Some(many::RowMode::Join));
        child.collection = definition.mode.is_some() || definition.legacy.is_some();
        child.bound_order = definition.selected_order.clone();
        if let Some(call) = scalar {
            call.retain_condition(&mut child, &definition.correlation)?;
        }
        self.correlate(
            &mut child,
            &definition.correlation,
            (owner, alias),
            &definition.scopes,
            active,
        )?;
        child.source_sql = definition.source_sql.clone();
        child.inherited = active.clone();
        child.measure_ids = Rc::clone(&self.measure_ids);
        let options = crate::query::SelectOptions {
            group_by: definition.group.clone(),
            distinct: definition.distinct,
            limit: definition.limit,
            offset: definition.offset,
            bag_fields: definition.bag_fields,
            having: definition.having.clone(),
            inactive_order: definition.inactive_order.clone(),
            policies: crate::policies::PolicyOptions {
                include_draft: !definition.exclude_draft,
                include_deleted: !definition.exclude_deleted,
                mark_deleted: definition.mark_deleted,
                ignore_partition: !definition.partition,
            },
            ..Default::default()
        };
        let compiled = child.compile(
            &definition.columns,
            Some(&definition.correlation),
            definition.order.as_deref(),
            options,
        );

        let compiled = compiled?;
        many::check_separator(definition.mode, &compiled.plan.columns)?;
        self.value_type = if definition.legacy.is_some() {
            None
        } else if let (Some(cast), None, false) =
            (&definition.cast, definition.mode, definition.exists)
        {
            inference::cast_dtype(cast, self.table.dialect).map(str::to_owned)
        } else {
            many::value_dtype(definition.mode, definition.exists, &compiled.plan.columns)
        };
        // A selector exposes its leaf column, including nested selectors. Its
        // path, however, belongs to the child and cannot address the outer row.
        if let (Some(choice), [leaf]) = (
            scalar.filter(|c| c.selects_row()),
            compiled.plan.columns.as_slice(),
        ) {
            let mut selected = leaf.clone();
            selected.path = None;
            selected.selected = None;
            choice.origin.replace(Some(selected));
        }
        if definition.source_sql.is_none() {
            let mut deps = compiled.plan.dependencies.clone();
            if definition.exists {
                deps.kind = "exists".into();
            }
            self.current.children.push(deps);
        }
        self.environment_keys
            .extend(compiled.plan.environment_keys.iter().cloned());
        if self.table.raw_sql && definition.pivot {
            if let Some(token) = self.bucket(&child, &compiled) {
                return Ok(token);
            }
        }
        if let Some((mode, row_alias)) = &definition.legacy {
            if definition.cast.is_some() {
                return Err(Error::UnsupportedFeature(
                    "Cast of a row source is not supported for JSON/XML subQueryColumn".into(),
                ));
            }
            return many::legacy_rows(
                self.table.dialect,
                mode,
                row_alias,
                &compiled.plan,
                &child.collection_order,
            );
        }
        if self.table.raw_sql
            && definition.source_sql.is_none()
            && definition.cast.is_none()
            && definition.mode.is_none()
            && !definition.exists
            && !definition.distinct
            && definition.offset.is_none()
            && definition.limit == Some(1)
            && scalar.is_some_and(many::Scalar::selects_row)
        {
            if let Some(row) = direct_rows::Row::capture(&child, &compiled) {
                let raw = format!(" ( {} ) ", compiled.plan.sql);
                let token = format!("(\0pick{}\0)", self.next_measure_id());
                return Ok(self
                    .direct
                    .retain(row, raw, token, matches!(self.kind, Kind::Child)));
            }
        }
        // A joined field retains its physical width. Only columns taken
        // directly from the ranked source receive MySQL's integer promotion.
        let ranked_field = definition.source_sql.is_some()
            && scalar.is_some_and(many::Scalar::selects_row)
            && definition
                .columns
                .strip_prefix('$')
                .is_some_and(|field| target.columns.contains_key(field));
        if let Some(source) = &definition.source_sql {
            if definition.cast.is_none() && !definition.distinct && !compiled.has_group {
                let pick = scalar.is_some_and(many::Scalar::selects_row);
                let op = shared_sources::Operation::new(definition.mode, definition.exists, pick);
                if let Some(op) = op {
                    let raw = if let Some(mode) = definition.mode {
                        mode.render(
                            self.table.dialect,
                            &child.alias_prefix,
                            &compiled.plan.sql,
                            &compiled.projection,
                            &child.collection_order,
                        )?
                    } else if definition.exists {
                        format!("EXISTS  ( {} ) ", compiled.plan.sql)
                    } else if ranked_field {
                        format!(
                            " {} ",
                            many::member_sql(
                                self.table.dialect,
                                &compiled.plan.columns,
                                &compiled.plan.sql
                            )
                        )
                    } else {
                        format!(" ( {} ) ", compiled.plan.sql)
                    };
                    return Ok(self.retain_source(source, &child, &compiled, op, raw));
                }
            }
        }
        if let Some(mode) = definition.mode {
            return mode.render(
                self.table.dialect,
                &child.alias_prefix,
                &compiled.plan.sql,
                &compiled.projection,
                &child.collection_order,
            );
        }
        if definition.exists {
            return Ok(format!("EXISTS  ( {} ) ", compiled.plan.sql));
        }
        if compiled.projection.len() != 1 {
            return Err(Error::InvalidModel(
                "A scalar subquery requires exactly one result column".into(),
            ));
        }
        if let Some(cast) = &definition.cast {
            return Ok(format!(" CAST( ( {} ) AS {cast}) ", compiled.plan.sql));
        }
        if ranked_field {
            return Ok(format!(
                " {} ",
                many::member_sql(
                    self.table.dialect,
                    &compiled.plan.columns,
                    &compiled.plan.sql
                )
            ));
        }
        if self.table.raw_sql
            && matches!(self.kind, Kind::Child)
            && scalar.is_some()
            && definition.source_sql.is_none()
            && definition.limit.is_none()
            && definition.offset.is_none()
        {
            self.direct.record_measure(&compiled);
        }
        if self.table.compiler().share_aggregates()
            && !definition.distinct
            && definition.limit.is_none()
            && definition.offset.is_none()
            && !definition.from_method
        {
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
        self.join_order.push(self.joins.len());
        self.joins.insert(JoinKey::Lateral(id), join);
    }
}
