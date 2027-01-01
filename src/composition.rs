//! Compose reads: a query on the rows of a query, and the set operators.
//!
//! Port of Python `read_composition.py` and `projected_relations.py`. The
//! algorithm is the same on every backend. The `QueryCompiler` of the table
//! supplies the SQL that differs: set operands, output names and name length.
#[cfg(not(target_arch = "wasm32"))]
mod cursor;
mod describe;
mod search;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod transfer;
#[cfg(not(target_arch = "wasm32"))]
mod writes;
use crate::casefold::casefold;
use crate::compiler::QueryCompiler;
use crate::query::{QueryArg, ScopeRole};
use crate::select::{inference::Typing, ResultColumn, DERIVED_FROM};
use crate::{ident, CompiledQuery, Error, Formula, Kwargs, SelectPlan, Table, TableModel};
#[cfg(not(target_arch = "wasm32"))]
pub use cursor::QueryCursor;
pub use describe::QueryDescription;
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

// Normal queries borrow their tables. Only plans whose predicates or list
// placeholders depend on the session need to retain the model after compilation.
#[derive(Clone)]
enum ReadTable<'t> {
    Borrowed(&'t Table),
    Owned(Arc<Table>),
}
impl std::ops::Deref for ReadTable<'_> {
    type Target = Table;
    fn deref(&self) -> &Table {
        match self {
            Self::Borrowed(t) => t,
            Self::Owned(t) => t,
        }
    }
}

#[derive(Default)]
struct Snapshot {
    tables: HashMap<*const Table, Arc<Table>>,
    ctes: HashMap<usize, Arc<SqlQuery<'static>>>,
    environment: crate::QueryEnvironment,
}
impl Snapshot {
    fn own(&mut self, query: &SqlQuery<'_>) -> SqlQuery<'static> {
        let table = self
            .tables
            .entry(&*query.table)
            .or_insert_with(|| {
                let mut table = (*query.table).clone();
                table.environment = self.environment.clone();
                Arc::new(table)
            })
            .clone();
        let source = match &query.source {
            Source::Table => Source::Table,
            Source::Cached(rows) => Source::Cached(rows.clone()),
            Source::Derived(q) => Source::Derived(Box::new(self.own(q))),
            Source::Set(op, a, b) => Source::Set(op, Box::new(self.own(a)), Box::new(self.own(b))),
            Source::Cte(name, hint, body) => {
                let id = Arc::as_ptr(body) as usize;
                let shared = if let Some(prev) = self.ctes.get(&id) {
                    prev.clone()
                } else {
                    let copy = Arc::new(self.own(body));
                    self.ctes.insert(id, copy.clone());
                    copy
                };
                Source::Cte(name.clone(), *hint, shared)
            }
        };
        SqlQuery {
            table: ReadTable::Owned(table),
            source,
            options: query.options.clone(),
            bindings: query.bindings.clone(),
        }
    }
}
/// Python SqlQuery: a query on a model table, on the rows of another query,
/// or a set operation of two queries. Compilation happens on request.
#[derive(Clone)]
pub struct SqlQuery<'t> {
    table: ReadTable<'t>,
    options: Kwargs<QueryArg>,
    pub(crate) bindings: Vec<(String, Value)>,
    source: Source<'t>,
}

#[derive(Clone)]
enum Source<'t> {
    Cached(Arc<Rows>),
    Table,
    Derived(Box<SqlQuery<'t>>),
    Cte(String, Option<bool>, std::sync::Arc<SqlQuery<'t>>),
    Set(&'static str, Box<SqlQuery<'t>>, Box<SqlQuery<'t>>),
}

impl Table {
    /// A query on this table, compiled on request. Options are those of `Table::query`.
    pub fn sql_query(&self, options: Kwargs<QueryArg>) -> SqlQuery<'_> {
        SqlQuery {
            table: ReadTable::Borrowed(self),
            options,
            bindings: Vec::new(),
            source: Source::Table,
        }
    }
}

impl<'t> SqlQuery<'t> {
    /// Select from the exposed rows of this query.
    pub fn query(&self, options: Kwargs<QueryArg>) -> SqlQuery<'t> {
        SqlQuery {
            table: self.table.clone(),
            options,
            bindings: Vec::new(),
            source: Source::Derived(Box::new(self.clone())),
        }
    }

    /// Group by each prefix of the dimensions, from the detail to the grand total.
    /// `($a, $b)` is one composite dimension.
    pub fn rollup(self, dimensions: &str) -> Result<Self, Error> {
        self.grouped("rollup", dimensions.into())
    }

    /// Group by each combination of the dimensions. N dimensions produce 2^N sets.
    pub fn cube(self, dimensions: &str) -> Result<Self, Error> {
        self.grouped("cube", dimensions.into())
    }

    /// Group by the given sets only. An empty string is the grand total.
    /// A repeated set returns its rows again.
    pub fn grouping_sets(self, sets: &[&str]) -> Result<Self, Error> {
        self.grouped("grouping_sets", sets.into())
    }

    fn grouped(mut self, option: &'static str, value: QueryArg) -> Result<Self, Error> {
        if !matches!(self.source, Source::Table | Source::Derived(_)) {
            return Err(Error::Composition(format!(
                "Call query() before {option}: this read has no projection of its own"
            )));
        }
        self.options.push((option, value));
        Ok(self)
    }

    /// Name a reusable common table expression. Clones share a single definition.
    pub fn cte(&self, name: &str, materialized: Option<bool>) -> Result<Self, Error> {
        if !crate::symbol(name) {
            return Err(Error::Composition("Invalid CTE name".into()));
        }
        if let Some(limit) = self.table.compiler().max_name_length() {
            if name.len() > limit {
                return Err(Error::Composition(format!(
                    "CTE names must be at most {limit} bytes"
                )));
            }
        }
        if materialized.is_some()
            && matches!(
                self.table.dialect,
                crate::Dialect::Mysql | crate::Dialect::Mssql
            )
        {
            return Err(Error::UnsupportedFeature(
                "This adapter does not support CTE materialization hints".into(),
            ));
        }
        Ok(Self {
            table: self.table.clone(),
            options: Vec::new(),
            bindings: Vec::new(),
            source: Source::Cte(name.into(), materialized, std::sync::Arc::new(self.clone())),
        })
    }

    /// Python `_combine`. The Rust type of `other` replaces the TypeError for a
    /// value that is not a query. The session of a Rust table is its
    /// `QueryEnvironment` and its dialect: Python compares `self.db is other.db`.
    pub(crate) fn combine(self, other: Self, operation: &'static str) -> Result<Self, Error> {
        if !self.table.environment.same(&other.table.environment)
            || self.table.dialect != other.table.dialect
        {
            return Err(Error::Composition(
                "Set operations require queries on the same session".into(),
            ));
        }
        if self.table.raw_sql != other.table.raw_sql {
            return Err(Error::Composition(
                "Set operations require the same translation mode".into(),
            ));
        }
        Ok(SqlQuery {
            table: self.table.clone(),
            options: Vec::new(),
            bindings: Vec::new(),
            source: Source::Set(operation, Box::new(self), Box::new(other)),
        })
    }

    /// The rows of both queries without duplicates (`UNION`); short form `self + other`.
    pub fn union(self, other: Self) -> Result<Self, Error> {
        self.combine(other, "UNION")
    }

    /// Python `unionAll`. The rows of both queries with all duplicates
    /// (`UNION ALL`); short form `self | other`.
    pub fn union_all(self, other: Self) -> Result<Self, Error> {
        self.combine(other, "UNION ALL")
    }

    /// The rows that both queries return (`INTERSECT`); short form `self & other`.
    pub fn intersect(self, other: Self) -> Result<Self, Error> {
        self.combine(other, "INTERSECT")
    }

    /// Python `except_`. The rows of this query that `other` does not return
    /// (`EXCEPT`); short form `self - other`.
    pub fn except(self, other: Self) -> Result<Self, Error> {
        self.combine(other, "EXCEPT")
    }

    /// Return a fresh query for this call. Validate substitutions against the
    /// compiled public parameters before changing any branch of a composition.
    pub fn with_params(&self, values: BTreeMap<String, Value>) -> Result<Self, Error> {
        self.compiled()?.rebind(&values)?;
        let mut result = self.clone();
        result.replace_params(&values);
        Ok(result)
    }

    fn replace_params(&mut self, values: &BTreeMap<String, Value>) {
        for (key, arg) in &mut self.options {
            match (*key, arg) {
                ("sqlparams", QueryArg::Bindings(p)) => {
                    for (k, v) in p {
                        if let Some(new) = values.get(*k) {
                            *v = new.clone();
                        }
                    }
                }
                ("sqlparams", QueryArg::Json(Value::Object(p))) => {
                    for (k, v) in p {
                        if let Some(new) = values.get(k) {
                            *v = new.clone();
                        }
                    }
                }
                (name, QueryArg::Json(v))
                    if !matches!(
                        name,
                        "columns"
                            | "where"
                            | "having"
                            | "limit"
                            | "offset"
                            | "group_by"
                            | "order_by"
                            | "distinct"
                            | "rollup"
                            | "cube"
                            | "grouping_sets"
                            | "for_update"
                            | "bagFields"
                            | "addPkeyColumn"
                            | "exclude_draft"
                            | "excludeDraft"
                            | "ignore_partition"
                            | "ignorePartition"
                            | "exclude_logical_deleted"
                            | "excludeLogicalDeleted"
                            | "sqlparams"
                    ) =>
                {
                    if let Some(new) = values.get(name) {
                        *v = new.clone();
                    }
                }
                _ => (),
            }
        }
        for (k, v) in &mut self.bindings {
            if let Some(new) = values.get(k) {
                *v = new.clone();
            }
        }
        match &mut self.source {
            Source::Derived(q) => q.replace_params(values),
            Source::Set(_, a, b) => {
                a.replace_params(values);
                b.replace_params(values);
            }
            Source::Cte(_, _, q) => std::sync::Arc::make_mut(q).replace_params(values),
            _ => (),
        }
    }

    /// The named SELECT plan before the adapter prepares literal values.
    pub fn plan(&self) -> Result<SelectPlan, Error> {
        match self.source {
            Source::Table => self.table.compile_scope(
                self.options.clone(),
                &self.bindings,
                false,
                None,
                ScopeRole::Application,
                false,
            ),
            _ => self.table.compiler().compose_select(self, false),
        }
    }

    /// The compiled query.
    pub fn compiled(&self) -> Result<CompiledQuery, Error> {
        self.compile_live(false)
    }

    /// Compile count. Base GROUP BY and DISTINCT return rows to count.
    pub fn count(&self) -> Result<CompiledQuery, Error> {
        self.compile_live(true)
    }

    pub(crate) fn read_plan(&self, count: bool) -> Result<SelectPlan, Error> {
        match (&self.source, count) {
            (_, false) => self.plan(),
            (Source::Table, true) => self.table.compile_scope(
                self.options.clone(),
                &self.bindings,
                false,
                None,
                ScopeRole::Application,
                true,
            ),
            (_, true) => self.table.compiler().compose_select(self, true),
        }
    }

    fn compile_live(&self, count: bool) -> Result<CompiledQuery, Error> {
        Ok(self.compile_application(count)?.0)
    }

    pub(crate) fn compile_application(
        &self,
        count: bool,
    ) -> Result<(CompiledQuery, Option<crate::select::computed::Plan>), Error> {
        // The raw bridge owns a model-wide cache. Direct Rust clients keep
        // their plans on the table and always prepare fresh driver arguments.
        let shape = if matches!(self.source, Source::Table)
            && self.bindings.is_empty()
            && self.table.methods.is_none()
        {
            crate::raw::reuse::Shape::table(&self.options, count, &self.table.environment)
        } else {
            None
        };
        let cache = &self.table.read_plans;
        if let Some(p) = shape.as_ref().and_then(|key| cache.get(key)) {
            return self.prepare_read(p, count);
        }
        let plan = self.read_plan(count)?;
        let saved = shape
            .filter(|key| key.admits(&plan))
            .map(|k| (k, plan.clone()));
        let result = self.prepare_read(plan, count)?;
        if let Some((key, p)) = saved {
            cache.put(key, p);
        }
        Ok(result)
    }

    pub(crate) fn prepare_read(
        &self,
        mut plan: SelectPlan,
        count: bool,
    ) -> Result<(CompiledQuery, Option<crate::select::computed::Plan>), Error> {
        let computed = plan.columns.first().and_then(|c| c.computed.clone());
        // #ENV is a compilation-time literal. A SELECT retains its original
        // literals even if partition changes require a fresh WHERE clause.
        // Python SqlQuery.count invalidates literal expansions on an env change.
        let mut context = BTreeMap::new();
        let mut literals = crate::policies::Env::new();
        for (key, value) in std::mem::take(&mut plan.context) {
            use crate::environment::ContextKey;
            match key {
                ContextKey::Literal(name) if !count => {
                    if let Some(value) = value {
                        literals.insert(name, value);
                    }
                }
                ContextKey::Live(name) | ContextKey::Literal(name) => {
                    context.insert(name, value);
                }
            }
        }
        let mut result =
            plan.prepare_arguments(self.table.dialect, Some(&self.table.environment))?;
        if !context.is_empty() {
            let live = result
                .live
                .get_or_insert_with(|| crate::environment::LiveBindings {
                    keys: Default::default(),
                    environment: self.table.environment.clone(),
                    replay: None,
                });
            let mut snapshot = Snapshot::default();
            if !count {
                snapshot.environment.freeze_literals(literals);
            }
            live.retain(snapshot.own(self), count, context);
        }
        Ok((result, computed))
    }

    pub(crate) fn at_snapshot(
        &self,
        count: bool,
        env: crate::policies::Env,
    ) -> Result<CompiledQuery, Error> {
        let mut snapshot = Snapshot::default();
        if !count {
            snapshot
                .environment
                .freeze_literals(self.table.environment.literals(&env).clone());
        }
        snapshot.environment.update(env);
        snapshot
            .own(self)
            .read_plan(count)?
            .prepare_arguments(self.table.dialect, Some(&snapshot.environment))
    }
}

// The operators are the short form of the named methods, as in Python.

/// `a + b` is `a.union(b)`.
impl<'t> std::ops::Add for SqlQuery<'t> {
    type Output = Result<SqlQuery<'t>, Error>;
    fn add(self, other: Self) -> Self::Output {
        self.union(other)
    }
}

/// `a | b` is `a.union_all(b)`.
impl<'t> std::ops::BitOr for SqlQuery<'t> {
    type Output = Result<SqlQuery<'t>, Error>;
    fn bitor(self, other: Self) -> Self::Output {
        self.union_all(other)
    }
}

/// `a & b` is `a.intersect(b)`.
impl<'t> std::ops::BitAnd for SqlQuery<'t> {
    type Output = Result<SqlQuery<'t>, Error>;
    fn bitand(self, other: Self) -> Self::Output {
        self.intersect(other)
    }
}

/// `a - b` is `a.except(b)`.
impl<'t> std::ops::Sub for SqlQuery<'t> {
    type Output = Result<SqlQuery<'t>, Error>;
    fn sub(self, other: Self) -> Self::Output {
        self.except(other)
    }
}

/// Python ColumnOrigin. The scope distinguishes two instances of the same table
/// reached by different joins.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct ColumnOrigin {
    source: String,
    scope: Vec<String>,
}

type Origins = Vec<Vec<Option<ColumnOrigin>>>;

/// Python `_Rows`.
#[derive(Clone)]
struct Rows {
    dependencies: crate::SelectDependencies,
    bags: Vec<(String, bool)>,
    sql: String,
    fields: Vec<ResultColumn>,
    origins: Origins,
}

/// The rows that an inner query exposes to a derived SELECT:
/// Python `_DerivedContext.set_projection`.
pub(crate) struct Derived {
    fields: Vec<ResultColumn>,
    slots: IndexMap<String, usize>,
    origins: Origins,
    relations: RefCell<HashMap<String, Option<ProjectedRelation>>>,
}

impl Derived {
    pub(crate) fn from_child(
        table: &Table,
        model: &TableModel,
        plan: &SelectPlan,
    ) -> Result<Self, Error> {
        let fields = plan.columns.clone();
        let names: HashSet<_> = fields.iter().map(|c| &c.name).collect();
        if fields.is_empty() || fields.len() != names.len() || plan.projected_terms != fields.len()
        {
            return Err(Error::Composition(
                "Relation query requires uniquely named columns".into(),
            ));
        }
        let branch = fields
            .iter()
            .map(|f| {
                f.path
                    .as_deref()
                    .and_then(|path| origin(table, model, path, vec![model.fullname.clone()]))
            })
            .collect();
        Ok(Self::new(Rows {
            dependencies: plan.dependencies.clone(),
            bags: vec![],
            sql: String::new(),
            fields,
            origins: vec![branch],
        }))
    }

    fn new(rows: Rows) -> Self {
        let slots = rows
            .fields
            .iter()
            .enumerate()
            .map(|(i, field)| (field.name.clone(), i))
            .collect();
        Self {
            fields: rows.fields,
            slots,
            origins: rows.origins,
            relations: RefCell::default(),
        }
    }

    /// Only a physical root column shared by every branch can identify
    /// the owner of an inverse relationship, including after renaming.
    pub(crate) fn root_field(&self, model: &TableModel, name: &str) -> Result<String, Error> {
        ident(self.root_label(model, name).ok_or_else(|| {
            Error::Composition(format!(
                "Project {}.{name} to navigate this relation",
                model.fullname
            ))
        })?)
    }

    /// The logical name is used by generated ordering, before dialect quoting.
    pub(crate) fn root_label(&self, model: &TableModel, name: &str) -> Option<&str> {
        let source = format!("{}.{name}", model.fullname);
        for (i, column) in self.fields.iter().enumerate() {
            if !self.origins.is_empty()
                && self.origins.iter().all(|branch| {
                    branch[i]
                        .as_ref()
                        .is_some_and(|o| o.scope.len() == 1 && o.source == source)
                })
            {
                return Some(&column.name);
            }
        }
        None
    }

    pub(crate) fn selected_origin(&self, field: &str, selection: &str) -> Option<ColumnOrigin> {
        let slot = self.slot(field)?;
        let mut origin = self.origins.first()?[slot].clone()?;
        origin.scope.insert(0, selection.into());
        Some(origin)
    }

    pub fn fields(&self) -> &[ResultColumn] {
        &self.fields
    }

    pub fn slot(&self, name: &str) -> Option<usize> {
        self.slots.get(name).copied()
    }

    pub fn exposes(&self, name: &str) -> bool {
        self.slots.contains_key(name)
    }

    pub fn exposed(&self, name: &str) -> Option<&ResultColumn> {
        self.slot(name).map(|i| &self.fields[i])
    }

    /// Python `_DerivedContext._relation`.
    pub fn relation(&self, table: &Table, field: &str) -> Result<ProjectedRelation, Error> {
        let slot = self.slot(field).ok_or_else(|| {
            Error::Composition(format!("Column {field} is not exposed by the inner query"))
        })?;
        let cached = self.relations.borrow().get(field).cloned();
        let relation = match cached {
            Some(relation) => relation,
            None => {
                let relation = common_relation(table, &self.origins, slot)?;
                self.relations
                    .borrow_mut()
                    .insert(field.to_owned(), relation.clone());
                relation
            }
        };
        relation.ok_or_else(|| {
            Error::Composition(format!(
                "No unambiguous projected relation for @{field}: each branch must \
                 expose the same target key, join predicate and its source columns"
            ))
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// A projected local column: the slots that carry it, its type and collation.
    Local {
        slots: BTreeSet<usize>,
        dtype: Option<String>,
    },
    /// A physical column of the target table.
    Target(String),
    Word(String),
}

/// Python ProjectedRelation: a forward join proven from the columns that every
/// set operand exposes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectedRelation {
    pub target: String,
    tokens: Vec<Token>,
}

impl ProjectedRelation {
    fn common(&self, other: Option<&Self>) -> Option<Self> {
        let other = other?;
        if self.target != other.target || self.tokens.len() != other.tokens.len() {
            return None;
        }
        let mut tokens = Vec::new();
        for (left, right) in self.tokens.iter().zip(&other.tokens) {
            match (left, right) {
                (
                    Token::Local { slots, dtype },
                    Token::Local {
                        slots: other_slots,
                        dtype: other_dtype,
                    },
                ) => {
                    let slots: BTreeSet<_> = slots.intersection(other_slots).copied().collect();
                    if slots.is_empty() || dtype != other_dtype {
                        return None;
                    }
                    tokens.push(Token::Local {
                        slots,
                        dtype: dtype.clone(),
                    });
                }
                _ if left == right => tokens.push(left.clone()),
                _ => return None,
            }
        }
        Some(Self {
            target: self.target.clone(),
            tokens,
        })
    }

    pub fn sql(
        &self,
        fields: &[ResultColumn],
        outer_alias: &str,
        target_alias: &str,
    ) -> Result<String, Error> {
        let mut parts = Vec::new();
        for token in &self.tokens {
            parts.push(match token {
                Token::Local { slots, .. } => {
                    let slot = *slots.first().expect("a local token has a slot");
                    format!("{}.{}", ident(outer_alias)?, ident(&fields[slot].name)?)
                }
                Token::Target(sqlname) => format!("{}.{}", ident(target_alias)?, ident(sqlname)?),
                Token::Word(word) => word.clone(),
            });
        }
        Ok(parts.join(" "))
    }
}

/// Python `_relation_at`: preserve only predicates proven by the projected columns.
fn relation_at(
    table: &Table,
    origins: &[Option<ColumnOrigin>],
    slot: usize,
) -> Result<Option<ProjectedRelation>, Error> {
    let Some(anchor) = &origins[slot] else {
        return Ok(None);
    };
    let (owner, name) = anchor
        .source
        .rsplit_once('.')
        .expect("a column origin has a table and a column");
    let Some(edge) = table.relations.forward_edge(owner, name) else {
        return Ok(None);
    };
    let owner = table.relation_target(owner)?;
    let target = table.relation_target(&edge.target.table)?;
    let local = |field: &str| {
        let slots = if field == name {
            BTreeSet::from([slot])
        } else {
            let wanted = ColumnOrigin {
                source: format!("{}.{field}", owner.fullname),
                scope: anchor.scope.clone(),
            };
            origins
                .iter()
                .enumerate()
                .filter_map(|(i, o)| (o.as_ref() == Some(&wanted)).then_some(i))
                .collect()
        };
        (!slots.is_empty()).then(|| Token::Local {
            slots,
            dtype: owner
                .dtypes
                .get(field)
                .or_else(|| owner.virtual_dtypes.get(field))
                .cloned(),
        })
    };
    let mut tokens = Vec::new();
    if let Some(condition) = edge.condition {
        // Only predicates whose references are proven by the projected slots.
        static TOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"\s+|'(?:[^']|'')*'|@\w+\.\w+|\$\w+|<=|>=|<>|!=|[=<>(),]|\d+(?:\.\d+)?|\w+",
            )
            .unwrap()
        });
        let mut pos = 0;
        for m in TOKEN.find_iter(condition) {
            if m.start() != pos {
                return Ok(None);
            }
            pos = m.end();
            let word = m.as_str();
            if word.trim().is_empty() {
                continue;
            }
            let token = if let Some(field) = word.strip_prefix('$') {
                let Some(t) = local(field) else {
                    return Ok(None);
                };
                t
            } else if let Some(path) = word.strip_prefix('@') {
                let Some((head, field)) = path.split_once('.') else {
                    return Ok(None);
                };
                if head != edge.label {
                    return Ok(None);
                }
                let Some(column) = target.columns.get(field) else {
                    return Ok(None);
                };
                Token::Target(column.clone())
            } else if word.starts_with('\'') && word.contains(['@', '$', '#']) {
                return Ok(None);
            } else if word.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                let upper = word.to_uppercase();
                if !matches!(
                    upper.as_str(),
                    "AND"
                        | "OR"
                        | "NOT"
                        | "IS"
                        | "NULL"
                        | "TRUE"
                        | "FALSE"
                        | "BETWEEN"
                        | "LOWER"
                        | "UPPER"
                        | "COALESCE"
                ) {
                    return Ok(None);
                }
                Token::Word(upper)
            } else {
                Token::Word(word.into())
            };
            tokens.push(token);
        }
        if pos != condition.len() {
            return Ok(None);
        }
    } else {
        let left = edge.origin.keys();
        let right = edge.target.keys();
        if left.len() != right.len() {
            return Ok(None);
        }
        for (field, distant) in left.iter().zip(right) {
            let Some(left) = local(field) else {
                return Ok(None);
            };
            let Some(right) = target.columns.get(distant) else {
                return Ok(None);
            };
            let right = Token::Target(right.clone());
            if !tokens.is_empty() {
                tokens.push(Token::Word("AND".into()))
            }
            let word = |s: &str| Token::Word(s.into());
            if edge.insensitive {
                tokens.extend([
                    word("LOWER"),
                    word("("),
                    left,
                    word(")"),
                    word("="),
                    word("LOWER"),
                    word("("),
                    right,
                    word(")"),
                ]);
            } else {
                tokens.extend([left, word("="), right]);
            }
        }
    }
    Ok(Some(ProjectedRelation {
        target: edge.target.table.clone(),
        tokens,
    }))
}

/// Python `common_relation`.
fn common_relation(
    table: &Table,
    origins: &Origins,
    slot: usize,
) -> Result<Option<ProjectedRelation>, Error> {
    let mut result = relation_at(table, &origins[0], slot)?;
    for branch in &origins[1..] {
        let Some(relation) = &result else {
            break;
        };
        result = relation.common(relation_at(table, branch, slot)?.as_ref());
    }
    Ok(result)
}

/// Python `_origin`: trace a direct model field, keeping distinct instances
/// reached by different joins.
fn origin(
    table: &Table,
    model: &TableModel,
    path: &str,
    scope: Vec<String>,
) -> Option<ColumnOrigin> {
    let mut model = model;
    let mut path = path.to_owned();
    let mut scope = scope;
    let mut seen = HashSet::new();
    loop {
        let current = path.strip_prefix('$').unwrap_or(&path).to_owned();
        match current.split_once('.') {
            Some((head, rest)) => {
                let edge = table
                    .relations
                    .lookup(&model.fullname, head.trim_start_matches('@'))
                    .ok()?;
                model = table.relation_target(&edge.target.table).ok()?;
                scope.push(head.to_owned());
                path = rest.to_owned();
            }
            None if model.columns.contains_key(&current)
                || matches!(model.formulas.get(&current), Some(Formula::Composite(_))) =>
            {
                return Some(ColumnOrigin {
                    source: format!("{}.{current}", model.fullname),
                    scope,
                })
            }
            None => match model.formulas.get(&current) {
                Some(Formula::Alias(_))
                    if table
                        .relations
                        .forward_edge(&model.fullname, &current)
                        .is_some() =>
                {
                    return Some(ColumnOrigin {
                        source: format!("{}.{current}", model.fullname),
                        scope,
                    })
                }
                Some(Formula::Alias(relation_path)) => {
                    if !seen.insert((model.fullname.clone(), current)) {
                        return None;
                    }
                    path = relation_path.clone();
                }
                _ => return None,
            },
        }
    }
}

/// Python `_origins`.
fn origins(
    table: &Table,
    fields: &[ResultColumn],
    derived: Option<&Derived>,
    serial: usize,
) -> Result<Origins, Error> {
    let paths: Vec<_> = fields.iter().map(|f| f.path.as_deref()).collect();
    let Some(derived) = derived else {
        let branch = paths
            .iter()
            .zip(fields)
            .map(|(path, f)| {
                f.selected.clone().or_else(|| {
                    path.and_then(|p| origin(table, &table.model, p, vec![serial.to_string()]))
                })
            })
            .collect();
        return Ok(vec![branch]);
    };
    let mut new_origins = Vec::new();
    for (path, field) in paths.iter().zip(fields) {
        if let Some(selected) = &field.selected {
            new_origins.push(Some(selected.clone()));
            continue;
        }
        new_origins.push(match path {
            Some(path) if path.starts_with('@') => {
                let (head, tail) = path.split_once('.').expect("a relation path has a tail");
                let target = table.relation_target(&derived.relation(table, &head[1..])?.target)?;
                origin(
                    table,
                    target,
                    tail,
                    vec![serial.to_string(), head.to_owned()],
                )
            }
            _ => None,
        });
    }
    let mut result = IndexSet::new();
    for branch in &derived.origins {
        result.insert(
            paths
                .iter()
                .zip(&new_origins)
                .map(|(path, new)| match path.and_then(|p| derived.slot(p)) {
                    Some(slot) => branch[slot].clone(),
                    None => new.clone(),
                })
                .collect::<Vec<_>>(),
        );
    }
    Ok(result.into_iter().collect())
}

/// Python `_type_family`.
fn type_family(dtype: Option<&str>) -> Option<&'static str> {
    Some(match dtype? {
        "I" | "L" | "F" | "N" | "R" | "serial" | "serial4" => "numeric",
        "A" | "T" | "C" => "text",
        "D" | "DH" | "DHZ" | "DT" => "datetime",
        "H" | "HZ" => "time",
        "B" => "boolean",
        "jsonb" => "jsonb",
        _ => return None,
    })
}

/// Python `_set_fields`.
fn set_fields(left: &[ResultColumn], right: &[ResultColumn]) -> Result<Vec<ResultColumn>, Error> {
    if left.len() != right.len() {
        return Err(Error::Composition(
            "Set operation branches must expose the same number of columns".into(),
        ));
    }
    let mut result = Vec::new();
    for (a, b) in left.iter().zip(right) {
        // Only declared dtypes can reject a set operation.
        let family = |column: &ResultColumn| {
            (column.typing != Typing::Inferred)
                .then(|| type_family(column.dtype.as_deref()))
                .flatten()
        };
        let (left_type, right_type) = (family(a), family(b));
        if left_type.is_some() && right_type.is_some() && left_type != right_type {
            return Err(Error::Composition(format!(
                "Incompatible types for set column {}: {} and {}",
                a.name,
                a.dtype.as_deref().unwrap_or_default(),
                b.dtype.as_deref().unwrap_or_default()
            )));
        }
        if a.encrypted != b.encrypted {
            return Err(Error::Composition(format!(
                "Incompatible encryption modes for set column {}",
                a.name
            )));
        }
        if a.source.is_some() && a.source == b.source && a.dtype == b.dtype {
            result.push(a.clone());
        } else {
            result.push(ResultColumn {
                name: a.name.clone(),
                dtype: if a.dtype == b.dtype {
                    a.dtype.clone()
                } else {
                    None
                },
                encrypted: a.encrypted.clone(),
                typing: a.typing.max(b.typing),
                ..Default::default()
            });
        }
    }
    Ok(result)
}

/// The caller parameters of a query: Python `query._params`.
fn caller_parameters(options: &Kwargs<QueryArg>) -> HashSet<String> {
    let mut names = HashSet::new();
    for (key, value) in options {
        match (*key, value) {
            ("sqlparams", QueryArg::Bindings(bindings)) => {
                names.extend(bindings.iter().map(|(name, _)| (*name).to_owned()))
            }
            ("sqlparams", QueryArg::Json(Value::Object(map))) => names.extend(map.keys().cloned()),
            _ => (),
        }
    }
    names
}

/// Python `_Scopes`: compile a tree of SELECT scopes. Bind values only after
/// rendering the complete tree.
struct Scopes<'c, C: QueryCompiler + ?Sized> {
    compiler: &'c C,
    params: IndexMap<String, Value>,
    environment: BTreeSet<String>,
    context: crate::environment::ContextValues,
    inputs: BTreeSet<String>,
    scoped: crate::ScopeBindings,
    warnings: Vec<crate::UnusedQueryParameterWarning>,
    serial: usize,
    ctes: IndexMap<String, (usize, Rows, String)>,
    recursions: BTreeMap<String, String>,
}

impl<C: QueryCompiler + ?Sized> Scopes<'_, C> {
    /// Render one scope. A part is a set operand or the inner query of a query on a query.
    fn render(&mut self, query: &SqlQuery<'_>, part: bool) -> Result<Rows, Error> {
        let inner = match &query.source {
            Source::Set(operation, first, second) => {
                let (left, right) = (self.render(first, true)?, self.render(second, true)?);
                if *operation == "RRF" {
                    return search::fuse(left, right);
                }
                let fields = set_fields(&left.fields, &right.fields)?;
                if left.bags != right.bags {
                    return Err(Error::UnsupportedFeature(
                        "Set operation branches must use identical Bag conversions".into(),
                    ));
                }
                let mut origins = IndexSet::new();
                origins.extend(left.origins);
                origins.extend(right.origins);
                return Ok(Rows {
                    dependencies: crate::SelectDependencies::composed(
                        operation,
                        vec![left.dependencies, right.dependencies],
                    ),
                    bags: left.bags,
                    sql: format!(
                        "{} {operation} {}",
                        self.compiler.set_operand(&left.sql),
                        self.compiler.set_operand(&right.sql)
                    ),
                    fields,
                    origins: origins.into_iter().collect(),
                });
            }
            Source::Cte(name, hint, body) => {
                let key = casefold(name);
                let id = std::sync::Arc::as_ptr(body) as usize;
                let duplicate = || Error::Composition(format!("Duplicate CTE name: {name}"));
                if let Some((owner, rows, _)) = self.ctes.get(&key) {
                    if id != *owner {
                        return Err(duplicate());
                    }
                    return Ok(rows.clone());
                }
                if std::iter::once(&query.table.model)
                    .chain(query.table.related.values().filter_map(|m| m.as_ref().ok()))
                    .any(|m| {
                        // Raw reads qualify tables with their resolved schema,
                        // even when the package did not declare one explicitly.
                        let unqualified = if query.table.raw_sql {
                            m.schema.is_empty()
                        } else {
                            m.implicit_schema
                        };
                        unqualified && casefold(&m.name) == key
                    })
                {
                    return Err(Error::Composition(format!(
                        "CTE name shadows an unqualified model table: {name}"
                    )));
                }
                let mut rows = self.render(body, true)?;
                if self.ctes.contains_key(&key) {
                    return Err(duplicate());
                }
                let hint = match hint {
                    None => "",
                    Some(true) => " MATERIALIZED",
                    Some(false) => " NOT MATERIALIZED",
                };
                let quoted = ident(name)?;
                let sql = format!("{quoted} AS{hint} ({})", rows.sql);
                rows.sql = format!("SELECT * FROM {quoted}");
                self.ctes.insert(key, (id, rows.clone(), sql));
                return Ok(rows);
            }
            Source::Cached(rows) => return Ok((**rows).clone()),
            Source::Table => None,
            Source::Derived(source) => Some(self.render(source, true)?),
        };
        if inner.as_ref().is_some_and(|rows| !rows.bags.is_empty()) {
            return Err(Error::UnsupportedFeature(
                "Apply Bag conversions in the outermost derived projection".into(),
            ));
        }
        let inputs = inner.as_ref().map(|r| r.dependencies.clone());
        let inner_sql = inner.as_ref().map(|rows| rows.sql.clone());
        let derived = inner.map(Derived::new);
        let plan = query.table.compile_scope(
            query.options.clone(),
            &query.bindings,
            false,
            derived.as_ref(),
            if part {
                ScopeRole::Operand
            } else {
                ScopeRole::Result
            },
            false,
        )?;
        self.serial += 1;
        let prefix = format!("read{}_", self.serial);
        let mut callers = caller_parameters(&query.options);
        callers.extend(query.bindings.iter().map(|(name, _)| name.clone()));
        let dynamic: HashSet<_> = plan
            .environment_keys
            .iter()
            .map(|key| format!("env_{key}"))
            .filter(|name| !callers.contains(name))
            .collect();
        self.environment.extend(
            plan.environment_keys
                .iter()
                .filter(|key| dynamic.contains(&format!("env_{key}")))
                .cloned(),
        );
        self.inputs.extend(plan.input_parameters.iter().cloned());
        let mut public = HashSet::new();
        let mut sql = String::new();
        let mut pos = 0;
        for m in crate::sql_parameters::parameter_matches(&plan.sql, query.table.dialect, None) {
            let name = &plan.sql[m.start + 1..m.end];
            let bound = if dynamic.contains(name) {
                name.to_owned()
            } else {
                format!("{prefix}{name}")
            };
            if !dynamic.contains(name)
                && !plan.local_parameters.iter().any(|k| k == name)
                && public.insert(name.to_owned())
            {
                self.inputs.insert(name.into());
                if !plan.params.contains_key(name) {
                    self.scoped.missing.insert(name.into());
                }
                self.scoped
                    .targets
                    .entry(name.into())
                    .or_default()
                    .push(bound.clone());
            }
            self.params.insert(
                bound.clone(),
                plan.params.get(name).cloned().unwrap_or(Value::Null),
            );
            sql.push_str(&plan.sql[pos..m.start]);
            sql.push(':');
            sql.push_str(&bound);
            pos = m.end;
        }
        self.scoped.fixed.extend(
            plan.input_parameters
                .iter()
                .filter(|n| !public.contains(*n))
                .cloned(),
        );
        sql.push_str(&plan.sql[pos..]);
        let fields = self.fields(&plan)?;
        self.warnings.extend(plan.warnings);
        self.recursions.extend(plan.recursions);
        for (key, value) in plan.context {
            if self.context.get(&key).is_some_and(|old| old != &value) {
                return Err(Error::Composition(format!(
                    "Environment key {key:?} changed during compilation"
                )));
            }
            self.context.insert(key, value);
        }

        if let Some(inner_sql) = inner_sql {
            sql = sql.replace(DERIVED_FROM, &format!("({inner_sql})"));
        }
        let origins = origins(&query.table, &fields, derived.as_ref(), self.serial)?;
        let mut dependencies = plan.dependencies;
        dependencies.inputs.extend(inputs);
        Ok(Rows {
            dependencies,
            bags: plan.evaluate_bag_columns,
            sql,
            fields,
            origins,
        })
    }

    /// Python `_fields`: every exposed column needs a unique name of bounded length.
    fn fields(&self, plan: &SelectPlan) -> Result<Vec<ResultColumn>, Error> {
        if plan.columns.is_empty() {
            return Err(Error::Composition(
                "Each exposed column in a composed query needs a name".into(),
            ));
        }
        let names: HashSet<_> = plan.columns.iter().map(|c| c.name.as_str()).collect();
        if plan.projected_terms != plan.columns.len() || names.len() != plan.columns.len() {
            return Err(Error::Composition(
                "Composed query requires unique column names".into(),
            ));
        }
        if let Some(limit) = self.compiler.max_name_length() {
            if names.iter().any(|name| name.len() > limit) {
                return Err(Error::Composition(format!(
                    "Composed query requires column names of at most {limit} bytes"
                )));
            }
        }
        Ok(plan.columns.clone())
    }
}

/// Python `compile_composition`.
pub(crate) fn compile_composition<C: QueryCompiler + ?Sized>(
    compiler: &C,
    query: &SqlQuery<'_>,
    count: bool,
) -> Result<SelectPlan, Error> {
    let mut scopes = Scopes {
        compiler,
        params: IndexMap::new(),
        environment: BTreeSet::new(),
        context: Default::default(),
        inputs: BTreeSet::new(),
        scoped: Default::default(),
        warnings: Vec::new(),
        serial: 0,
        ctes: IndexMap::new(),
        recursions: BTreeMap::new(),
    };
    let mut rows = scopes.render(query, false)?;
    // Only carry an origin across a set when the branches agree.
    for (i, field) in rows.fields.iter_mut().enumerate() {
        field.path = None;
        field.selected = rows
            .origins
            .first()
            .and_then(|b| b[i].clone())
            .filter(|o| rows.origins.iter().all(|b| b[i].as_ref() == Some(o)));
    }
    if count {
        rows.dependencies = crate::SelectDependencies::composed("count", vec![rows.dependencies]);
        rows.sql = format!(
            "SELECT COUNT(*) AS gnr_row_count FROM ({}) AS counted",
            rows.sql
        );
        rows.fields = vec![ResultColumn {
            name: "gnr_row_count".into(),
            dtype: Some("L".into()),
            ..Default::default()
        }];
    }
    if !scopes.ctes.is_empty() {
        let definitions = scopes
            .ctes
            .values()
            .map(|(_, _, sql)| sql.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        rows.sql = format!("WITH {definitions} {}", rows.sql);
    }
    let mut plan = SelectPlan {
        clauses: None,
        recursions: scopes.recursions,
        dependencies: rows.dependencies,
        scoped: Some(scopes.scoped),
        warnings: scopes.warnings,
        for_update: None,
        lock_table: None,
        lock_column: None,
        evaluate_bag_columns: if count { Vec::new() } else { rows.bags },
        sql: rows.sql,
        params: scopes.params,
        input_parameters: scopes.inputs.into_iter().collect(),
        // Python compile_composition leaves the default local_parameters.
        local_parameters: Vec::new(),
        environment_keys: scopes.environment,
        context: scopes.context,
        projected_terms: rows.fields.len(),
        columns: rows.fields,
    };
    plan.declare_recursions(query.table.dialect);
    Ok(plan)
}

#[derive(serde::Deserialize)]
pub(crate) struct CacheField {
    pub(crate) computed: Option<crate::select::computed::Plan>,
    name: String,
    dtype: Option<String>,
    source: Option<String>,
    #[serde(default)]
    ui: BTreeMap<String, String>,
    origin: Option<ColumnOrigin>,
    /// The dtype comes from expression inference, not from a declaration.
    #[serde(default)]
    inferred: bool,
}

impl Table {
    pub(crate) fn cache_origin(&self, field: &ResultColumn) -> Option<ColumnOrigin> {
        field.selected.clone().or_else(|| {
            field
                .path
                .as_deref()
                .and_then(|p| origin(self, &self.model, p, vec!["0".into()]))
        })
    }

    /// The catalog supplies identifiers and logical origins, never a SQL fragment.
    pub(crate) fn cache_source(
        &self,
        physical: &str,
        sort: Option<&str>,
        columns: Vec<CacheField>,
    ) -> Result<SqlQuery<'_>, Error> {
        let mut fields = Vec::new();
        let mut branch = Vec::new();
        let mut names = HashSet::new();
        let mut projection = Vec::new();
        for field in columns {
            if !names.insert(field.name.clone()) {
                return Err(Error::Composition("Duplicate cache column".into()));
            }
            projection.push(format!("r.{}", ident(&field.name)?));
            branch.push(field.origin);
            fields.push(ResultColumn {
                name: field.name,
                computed: field.computed,
                dtype: field.dtype,
                source: field.source,
                ui: field.ui,
                typing: if field.inferred {
                    Typing::Inferred
                } else {
                    Typing::Known
                },
                ..Default::default()
            });
        }
        if !names.contains("_rowidx") || !physical.starts_with('p') {
            return Err(Error::Composition("Invalid cached projection".into()));
        }
        let mut sql = format!(
            "SELECT {} FROM \"_asql_\".{} AS r",
            projection.join(", "),
            ident(physical)?
        );
        if let Some(s) = sort {
            if !s.starts_with('s') {
                return Err(Error::Identifier);
            }
            sql=format!("SELECT {}, s._sortidx FROM \"_asql_\".{} AS r JOIN \"_asql_\".{} AS s ON s._rowidx=r._rowidx",projection.join(", "),ident(physical)?,ident(s)?);
            fields.push(ResultColumn {
                name: "_sortidx".into(),
                dtype: Some("L".into()),
                ..Default::default()
            });
            branch.push(None);
        }
        let mut q = self.sql_query(vec![]);
        q.source = Source::Cached(Arc::new(Rows {
            sql,
            fields,
            bags: vec![],
            origins: vec![branch],
            dependencies: crate::SelectDependencies::composed("cache", vec![]),
        }));
        Ok(q)
    }
}
impl SqlQuery<'_> {
    pub(crate) fn cache_origins(&self, fields: &[ResultColumn]) -> Vec<Option<ColumnOrigin>> {
        fields.iter().map(|f| self.table.cache_origin(f)).collect()
    }
}

impl SqlQuery<'_> {
    /// Keep filters, ordering and pagination inside the physical key selection.
    pub(crate) fn selection_keys(&self) -> Result<(SelectPlan, String), Error> {
        if !matches!(self.source, Source::Table)
            || self.options.iter().any(|(name, _)| {
                matches!(
                    *name,
                    "group_by" | "having" | "rollup" | "cube" | "grouping_sets"
                )
            })
        {
            return Err(Error::UnsupportedFeature(
                "Composed or grouped queries are read-only".into(),
            ));
        }
        let model = &self.table.model;
        if model.physical_keys.is_empty() {
            return Err(Error::Query("A write requires a primary key".into()));
        }
        let mut cols = Vec::new();
        let mut names = Vec::new();
        for key in &model.physical_keys {
            cols.push(format!("${key}"));
            names.push(ident(
                model
                    .columns
                    .get(key)
                    .ok_or_else(|| Error::UnknownColumn(key.clone()))?,
            )?);
        }
        let mut q = self.clone();
        q.options.retain(|(k, _)| {
            !matches!(*k, "columns" | "addPkeyColumn" | "bagFields" | "for_update")
        });
        q.options
            .push(("columns", QueryArg::Json(Value::String(cols.join(",")))));
        let plan = q.plan()?;
        let key = if names.len() == 1 {
            names.remove(0)
        } else {
            format!("({})", names.join(","))
        };
        let predicate = format!("{key} IN ({})", plan.sql);
        Ok((plan, predicate))
    }
}
