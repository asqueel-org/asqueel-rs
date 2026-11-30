//! Compose reads: a query on the rows of a query, and the set operators.
//!
//! Port of Python `read_composition.py` and `projected_relations.py`. The
//! algorithm is the same on every backend. The `QueryCompiler` of the table
//! supplies the SQL that differs: set operands, output names and name length.
use crate::compiler::QueryCompiler;
use crate::query::QueryArg;
use crate::select::{ResultColumn, DERIVED_FROM};
use crate::{ident, CompiledQuery, Error, Formula, Kwargs, SelectPlan, Table, TableModel};
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Python SqlQuery: a query on a model table, on the rows of another query,
/// or a set operation of two queries. Compilation happens on request.
#[derive(Clone)]
pub struct SqlQuery<'t> {
    table: &'t Table,
    options: Kwargs<QueryArg>,
    source: Source<'t>,
}

#[derive(Clone)]
enum Source<'t> {
    Table,
    Derived(Box<SqlQuery<'t>>),
    Set(&'static str, Box<SqlQuery<'t>>, Box<SqlQuery<'t>>),
}

impl Table {
    /// A query on this table, compiled on request. Options are those of `Table::query`.
    pub fn sql_query(&self, options: Kwargs<QueryArg>) -> SqlQuery<'_> {
        SqlQuery {
            table: self,
            options,
            source: Source::Table,
        }
    }
}

impl<'t> SqlQuery<'t> {
    /// Select from the exposed rows of this query.
    pub fn query(&self, options: Kwargs<QueryArg>) -> SqlQuery<'t> {
        SqlQuery {
            table: self.table,
            options,
            source: Source::Derived(Box::new(self.clone())),
        }
    }

    /// Python `_combine`. The Rust type of `other` replaces the TypeError for a
    /// value that is not a query. The session of a Rust table is its
    /// `QueryEnvironment` and its dialect: Python compares `self.db is other.db`.
    fn combine(self, other: Self, operation: &'static str) -> Result<Self, Error> {
        if !self.table.environment.same(&other.table.environment)
            || self.table.dialect != other.table.dialect
        {
            return Err(Error::Composition(
                "Set operations require queries on the same session".into(),
            ));
        }
        Ok(SqlQuery {
            table: self.table,
            options: Vec::new(),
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

    /// The named SELECT plan before the adapter prepares literal values.
    pub fn plan(&self) -> Result<SelectPlan, Error> {
        match self.source {
            Source::Table => self.table.plan_query(self.options.clone()),
            _ => self.table.compiler().compose_select(self, false),
        }
    }

    /// The compiled query.
    pub fn compiled(&self) -> Result<CompiledQuery, Error> {
        Ok(self
            .plan()?
            .prepare_arguments(self.table.dialect, Some(&self.table.environment)))
    }

    /// The query that counts the rows of a composed query.
    pub fn count(&self) -> Result<CompiledQuery, Error> {
        if let Source::Table = self.source {
            return Err(Error::UnsupportedFeature(
                "count of a base-table query is not available in this release".into(),
            ));
        }
        Ok(self
            .table
            .compiler()
            .compose_select(self, true)?
            .prepare_arguments(self.table.dialect, Some(&self.table.environment)))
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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ColumnOrigin {
    source: String,
    scope: Vec<String>,
}

type Origins = Vec<Vec<Option<ColumnOrigin>>>;

/// Python `_Rows`.
struct Rows {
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

/// Python `_relation_at`. The Rust model has single-column forward relations
/// without collation or case-insensitive joins.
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
    if let Some(key) = edge.custom_condition {
        return Err(Error::UnsupportedFeature(format!(
            "{}: a projected relation with {key}= is not available in this release",
            anchor.source
        )));
    }
    let owner = table.relation_target(owner)?;
    let target = table.relation_target(&edge.target.table)?;
    // The navigated slot is always its own key: repeated projections of one FK
    // might represent different FKs in another operand.
    let local = Token::Local {
        slots: BTreeSet::from([slot]),
        dtype: owner.dtypes.get(name).cloned(),
    };
    let Some(distant) = target.columns.get(&edge.target.column) else {
        return Ok(None);
    };
    Ok(Some(ProjectedRelation {
        target: edge.target.table.clone(),
        tokens: vec![
            local,
            Token::Word("=".into()),
            Token::Target(distant.clone()),
        ],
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
            None if model.columns.contains_key(&current) => {
                return Some(ColumnOrigin {
                    source: format!("{}.{current}", model.fullname),
                    scope,
                })
            }
            None => match model.formulas.get(&current) {
                // The Rust model declares no relation on an alias column.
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
            .map(|path| path.and_then(|p| origin(table, &table.model, p, vec![serial.to_string()])))
            .collect();
        return Ok(vec![branch]);
    };
    let mut new_origins = Vec::new();
    for path in &paths {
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
        let (left_type, right_type) = (
            type_family(a.dtype.as_deref()),
            type_family(b.dtype.as_deref()),
        );
        if left_type.is_some() && right_type.is_some() && left_type != right_type {
            return Err(Error::Composition(format!(
                "Incompatible types for set column {}: {} and {}",
                a.name,
                a.dtype.as_deref().unwrap_or_default(),
                b.dtype.as_deref().unwrap_or_default()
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
                source: None,
                path: None,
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
    inputs: BTreeSet<String>,
    serial: usize,
}

impl<C: QueryCompiler + ?Sized> Scopes<'_, C> {
    /// Render one scope. A part is a set operand or the inner query of a query on a query.
    fn render(&mut self, query: &SqlQuery<'_>, part: bool) -> Result<Rows, Error> {
        let mut options = query.options.clone();
        let limited = |key: &str| {
            options.iter().any(|(name, value)| {
                *name == key
                    && match value {
                        QueryArg::Json(value) => crate::policies::truthy(value),
                        QueryArg::Bindings(bindings) => !bindings.is_empty(),
                    }
            })
        };
        if part && !limited("limit") && !limited("offset") {
            // The order of a part does not reach the result: render it without
            // ORDER BY, also without the table order. Limit and offset keep it.
            options.retain(|(name, _)| *name != "order_by");
            options.push(("order_by", QueryArg::from("")));
        }
        let inner = match &query.source {
            Source::Set(operation, first, second) => {
                let (left, right) = (self.render(first, true)?, self.render(second, true)?);
                let fields = set_fields(&left.fields, &right.fields)?;
                let mut origins = IndexSet::new();
                origins.extend(left.origins);
                origins.extend(right.origins);
                return Ok(Rows {
                    sql: format!(
                        "{} {operation} {}",
                        self.compiler.set_operand(&left.sql),
                        self.compiler.set_operand(&right.sql)
                    ),
                    fields,
                    origins: origins.into_iter().collect(),
                });
            }
            Source::Table => None,
            Source::Derived(source) => Some(self.render(source, true)?),
        };
        let inner_sql = inner.as_ref().map(|rows| rows.sql.clone());
        let derived = inner.map(Derived::new);
        let plan = query
            .table
            .compile_scope(options, false, derived.as_ref(), true)?;
        self.serial += 1;
        let prefix = format!("read{}_", self.serial);
        let callers = caller_parameters(&query.options);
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
        let mut sql = String::new();
        let mut pos = 0;
        for m in crate::sql_parameters::parameter_matches(&plan.sql, query.table.dialect) {
            let name = &plan.sql[m.start + 1..m.end];
            let bound = if dynamic.contains(name) {
                name.to_owned()
            } else {
                format!("{prefix}{name}")
            };
            self.params.insert(
                bound.clone(),
                plan.params.get(name).cloned().unwrap_or(Value::Null),
            );
            sql.push_str(&plan.sql[pos..m.start]);
            sql.push(':');
            sql.push_str(&bound);
            pos = m.end;
        }
        sql.push_str(&plan.sql[pos..]);
        let fields = self.fields(&plan)?;
        if let Some(inner_sql) = inner_sql {
            sql = sql.replace(DERIVED_FROM, &format!("({inner_sql})"));
        }
        let origins = origins(query.table, &fields, derived.as_ref(), self.serial)?;
        Ok(Rows {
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
        inputs: BTreeSet::new(),
        serial: 0,
    };
    let mut rows = scopes.render(query, false)?;
    if count {
        rows.sql = format!(
            "SELECT COUNT(*) AS gnr_row_count FROM ({}) AS counted",
            rows.sql
        );
        rows.fields = vec![ResultColumn {
            name: "gnr_row_count".into(),
            dtype: Some("L".into()),
            source: None,
            path: None,
        }];
    }
    Ok(SelectPlan {
        sql: rows.sql,
        params: scopes.params,
        input_parameters: scopes.inputs.into_iter().collect(),
        environment_keys: scopes.environment,
        projected_terms: rows.fields.len(),
        columns: rows.fields,
    })
}
