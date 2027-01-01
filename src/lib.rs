//! Compile model-driven SELECTs and fetch their rows on PostgreSQL and SQLite.
use genro_bag::{Bag, BagNode};
use serde::Serialize;
use serde_json::{Map, Value};
use sql_lexer::word;
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Error, PartialEq)]
pub enum Error {
    #[error("{reason}")]
    MissingModelInput {
        table: String,
        method: String,
        reason: Box<Error>,
    },
    #[error("query: {0}")]
    Query(String),
    #[error("unknown logical table {0:?}")]
    UnknownTable(String),
    #[error("Unknown column {0}")]
    UnknownColumn(String),
    #[error("Cyclic formula/alias reference {0:?}")]
    CyclicFormula(String),
    #[error("unsupported query expression {0:?}")]
    Expression(String),
    #[error("expected a SQLite scalar for parameter {0:?}")]
    Parameter(String),
    #[error("duplicate logical column {0:?}")]
    DuplicateColumn(String),
    #[error("{0}")]
    Relation(String),
    #[error("{0}")]
    InvalidModel(String),
    #[error("@{0}: a path through the many relation @{0} is not available in this release")]
    ManyRelation(String),
    #[error("{0}")]
    UnsupportedFeature(String),
    #[error("invalid physical identifier")]
    Identifier,
    #[error("{0}")]
    Composition(String),
}

/// Named SQL, supplied values, and the caller inputs consumed during model expansion.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ScopeBindings {
    targets: BTreeMap<String, Vec<String>>,
    missing: std::collections::BTreeSet<String>,
    fixed: std::collections::BTreeSet<String>,
}

/// A query keyword that was not consumed in its own SELECT scope.
/// Values are deliberately omitted, including for environment bindings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnusedQueryParameterWarning {
    pub name: String,
    pub input_parameters: Vec<String>,
}

impl std::fmt::Display for UnusedQueryParameterWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "query keyword '{}' is not used by the query; its parameters are: {}",
            self.name,
            self.input_parameters.join(", ")
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SelectPlan {
    /// Resolved source clauses before optional PostgreSQL rewrites.
    #[serde(skip)]
    pub(crate) clauses: Option<Box<Value>>,
    /// SQL Server recursive CTEs that the complete statement still has to declare.
    #[serde(skip)]
    pub(crate) recursions: BTreeMap<String, String>,
    #[serde(skip)]
    pub dependencies: SelectDependencies,
    /// Unused direct keywords in scope order, sorted by name within a scope.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<UnusedQueryParameterWarning>,
    #[serde(skip)]
    scoped: Option<ScopeBindings>,
    /// Python plan.for_update, lock_table and lock_column: the SQLite
    /// adapter takes the write reservation with them before the query.
    #[serde(skip)]
    pub(crate) for_update: Option<String>,
    #[serde(skip)]
    pub(crate) lock_table: Option<String>,
    #[serde(skip)]
    pub(crate) lock_column: Option<String>,
    /// (output column, expand leaves) in Python handleBagColumns order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evaluate_bag_columns: Vec<(String, bool)>,
    pub sql: String,
    pub params: indexmap::IndexMap<String, Value>,
    pub input_parameters: Vec<String>,
    /// Python plan.local_parameters: the names the compiler allocated.
    #[serde(skip)]
    pub(crate) local_parameters: Vec<String>,
    pub environment_keys: std::collections::BTreeSet<String>,
    /// Session values used in the SQL structure, as distinct from live scalar bindings.
    #[serde(skip)]
    context: environment::ContextValues,
    /// Result metadata of each projected column, as in Python plan.result_columns.
    #[serde(skip)]
    pub columns: Vec<ResultColumn>,
    /// The number of projected terms before duplicate aliases merge.
    #[serde(skip)]
    pub(crate) projected_terms: usize,
}

impl SelectPlan {
    /// Internally scoped parameters, excluded from caller rebinding.
    pub fn local_parameters(&self) -> &[String] {
        &self.local_parameters
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CompiledQuery {
    #[serde(skip)]
    pub dependencies: SelectDependencies,
    /// The warnings emitted by the named plan, retained across rebindings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<UnusedQueryParameterWarning>,
    /// Public input to each independently scoped SQL binding, in branch order.
    #[serde(skip)]
    pub parameter_targets: BTreeMap<String, Vec<String>>,
    #[serde(skip)]
    expansion: Option<(Dialect, std::sync::Arc<SelectPlan>)>,
    /// Python plan.for_update, lock_table and lock_column: the SQLite
    /// adapter takes the write reservation with them before the query.
    #[serde(skip)]
    for_update: Option<String>,
    #[serde(skip)]
    lock_table: Option<String>,
    #[serde(skip)]
    lock_column: Option<String>,
    #[serde(skip)]
    live: Option<environment::LiveBindings>,
    /// (output column, expand leaves) in Python handleBagColumns order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evaluate_bag_columns: Vec<(String, bool)>,
    pub sql: String,
    pub params: BTreeMap<String, Value>,
    /// Python CompiledQuery.input_parameters: caller placeholders and consumed inputs.
    #[serde(skip)]
    pub input_parameters: Vec<String>,
    /// Public placeholders that can be rebound at execution.
    #[serde(skip)]
    pub value_parameters: Vec<String>,
    #[serde(skip)]
    pub collection_parameters: Vec<String>,
    /// Placeholders without a value. The driver binds them as NULL; the names
    /// let execution tell an omission from an explicit NULL.
    #[serde(skip)]
    pub missing_parameters: Vec<String>,
}

impl CompiledQuery {
    /// Python CompiledQuery.require_parameters.
    pub fn require_parameters(&self, supplied: &[&str]) -> Result<(), Error> {
        let missing: Vec<_> = self
            .missing_parameters
            .iter()
            .filter(|name| !supplied.contains(&name.as_str()))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Err(Error::Query(format!(
                "Missing query parameters: {}",
                missing.join(", ")
            )));
        }
        Ok(())
    }

    /// Driver-facing lock mode. An empty string represents a plain FOR UPDATE.
    pub fn for_update(&self) -> Option<&str> {
        self.for_update.as_deref()
    }

    /// Quoted physical identifiers for obtaining the SQLite write reservation
    /// inside an existing transaction.
    pub fn lock_target(&self) -> Option<(&str, &str)> {
        self.lock_table.as_deref().zip(self.lock_column.as_deref())
    }
}

/// The physical schema and table name come from the application's model.
/// Column references in queries always use their logical names.
#[derive(Clone)]
pub struct Table {
    read_plans: raw::reuse::TablePlans,
    methods: Option<BTreeMap<String, BTreeMap<String, Value>>>,
    environment: QueryEnvironment,
    dialect: Dialect,
    raw_sql: bool,
    model: TableModel,
    related: BTreeMap<String, Result<TableModel, String>>,
    relations: relations::Relations,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dialect {
    DuckDb,
    Mysql,
    Mssql,
    Postgres,
    Sqlite,
}

#[derive(Clone)]
enum Formula {
    Composite(Vec<String>),
    Subquery(Map<String, Value>),
    BagItem {
        bag: String,
        path: String,
        dtype: String,
    },
    UnsupportedVirtual(String),
    Alias(String),
    Sql(Option<String>, Map<String, Value>),
    Method,
}

#[cfg(not(target_arch = "wasm32"))]
mod bag_columns;
#[cfg(not(target_arch = "wasm32"))]
pub use bag_columns::{BagRow, IntoBagRow};
mod environment;
pub use environment::QueryEnvironment;
mod policies;
#[derive(Clone)]
struct TableModel {
    remote_store: bool,
    virtual_relations: BTreeMap<String, relations::VirtualRelation>,
    pkey: Option<String>,
    physical_keys: Vec<String>,
    probe_indexes: Vec<Vec<String>>,
    policies: policies::Policies,
    dtypes: BTreeMap<String, String>,
    embedding_fields: Map<String, Value>,
    vector_sizes: BTreeMap<String, usize>,
    search_languages: BTreeMap<String, String>,
    catalog_language: Option<String>,
    star_columns: Vec<String>,
    all_columns: Vec<String>,
    order_by: Option<String>,
    fullname: String,
    schema: String,
    implicit_schema: bool,
    name: String,
    columns: BTreeMap<String, String>,
    computed: BTreeMap<String, select::computed::Definition>,
    formulas: BTreeMap<String, Formula>,
    virtual_dtypes: BTreeMap<String, String>,
    /// Virtual columns whose dtype is a default, not a declaration.
    undeclared: std::collections::BTreeSet<String>,
    /// The `name_long` or `name_short` of the table.
    caption: Option<String>,
    labels: BTreeMap<String, BTreeMap<String, String>>,
    encryption: BTreeMap<String, String>,
}

fn ident(text: &str) -> Result<String, Error> {
    if text.is_empty() || text.contains('\0') {
        return Err(Error::Identifier);
    }
    Ok(format!("\"{}\"", text.replace('"', "\"\"")))
}

/// Expression grammar WORD. Model identifiers use the narrower symbol rule.
fn symbol(name: &str) -> bool {
    let mut chars = name.bytes();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

impl TableModel {
    fn new<'a>(
        fullname: String,
        schema: &str,
        physical_name: &str,
        columns: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, Error> {
        ident(schema)?;
        ident(physical_name)?;
        let mut mapping = BTreeMap::new();
        let mut all_columns = Vec::new();
        for (logical, physical) in columns {
            all_columns.push(logical.to_owned());
            if !symbol(logical) {
                return Err(Error::Expression(logical.into()));
            }
            ident(physical)?;
            if mapping.insert(logical.into(), physical.into()).is_some() {
                return Err(Error::DuplicateColumn(logical.into()));
            }
        }
        Ok(Self {
            fullname,
            pkey: None,
            physical_keys: Vec::new(),
            probe_indexes: Vec::new(),
            remote_store: false,
            virtual_relations: Default::default(),
            policies: Default::default(),
            dtypes: Default::default(),
            embedding_fields: Default::default(),
            vector_sizes: Default::default(),
            search_languages: Default::default(),
            catalog_language: None,
            order_by: None,
            schema: schema.into(),
            implicit_schema: schema.is_empty(),
            name: physical_name.into(),
            star_columns: all_columns.clone(),
            all_columns,
            columns: mapping,
            computed: BTreeMap::new(),
            formulas: BTreeMap::new(),
            virtual_dtypes: BTreeMap::new(),
            undeclared: Default::default(),
            caption: None,
            labels: Default::default(),
            encryption: Default::default(),
        })
    }

    /// The dtype of a column, without the default of an undeclared formula.
    fn declared_dtype(&self, name: &str) -> Option<&String> {
        self.dtypes
            .get(name)
            .or_else(|| self.virtual_dtypes.get(name))
            .filter(|_| !self.undeclared.contains(name))
    }

    fn from_nodes(pkg: &BagNode, table: &BagNode, default_schema: &str) -> Result<Self, Error> {
        let (schema, name) = declaration::table_name(pkg, table, default_schema);
        let columns = declaration::members(table, "columns").iter().map(|node| {
            let logical = node.label.as_str();
            (
                logical,
                declaration::attr(node, "sqlname").unwrap_or(logical),
            )
        });
        let mut model = Self::new(
            format!("{}.{}", pkg.label, table.label),
            schema,
            &name,
            columns,
        )?;
        // A declared regular index may make a correlated lookup cheaper.
        // Ignore partial and expression indexes. Preserve logical key order.
        for index in declaration::members(table, "indexes") {
            if index.attrs.contains_key("where")
                || declaration::attr(index, "method")
                    .is_some_and(|s| !s.eq_ignore_ascii_case("btree"))
            {
                continue;
            }
            let Some(cols) = index.attrs.get("columns").and_then(declaration::json_data) else {
                continue;
            };
            let names: Vec<String> = match cols {
                Value::String(s) => s.split(',').map(|n| n.trim().to_owned()).collect(),
                Value::Array(values) => values
                    .iter()
                    .map_while(|v| v.as_str().map(str::to_owned))
                    .collect(),
                _ => continue,
            };
            if !names.is_empty() && names.iter().all(|n| model.columns.contains_key(n)) {
                model.probe_indexes.push(names);
            }
        }
        model.remote_store =
            !matches!(declaration::attr(pkg, "storename"), None | Some("_main_db"));
        model.implicit_schema = [table, pkg]
            .iter()
            .all(|n| declaration::attr(n, "sqlschema").is_none_or(str::is_empty));
        model.pkey = declaration::attr(table, "pkey").map(str::to_owned);
        model.physical_keys = declaration::physical_keys(table);
        for node in declaration::children(table).iter().filter(|n| {
            matches!(
                n.node_tag.as_deref(),
                Some("virtualRelation" | "recursiveRelation")
            )
        }) {
            if let Some(name) = declaration::attr(node, "name") {
                let attrs = node
                    .attrs
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), declaration::json_data(v)?)))
                    .collect();
                let relation = relations::VirtualRelation::from_node(node);
                if relation.recursive {
                    declaration::validation::recursive_relation(&attrs)
                } else {
                    declaration::validation::virtual_relation(&attrs)
                }
                .map_err(Error::InvalidModel)?;
                let recursive = relation.recursive;
                let previous = model.virtual_relations.insert(name.to_owned(), relation);
                if previous.is_some_and(|old| old.recursive || recursive) {
                    return Err(Error::InvalidModel(format!(
                        "Duplicate relation: {}.@{name}",
                        model.fullname
                    )));
                }
            }
        }
        model.policies = policies::Policies::from_node(table);
        model.caption = ["name_long", "name_short"]
            .iter()
            .find_map(|key| declaration::attr(table, key))
            .map(str::to_owned);
        if let Some(Value::Object(fields)) = table
            .attrs
            .get("embedding_fields")
            .and_then(declaration::json_data)
        {
            model.embedding_fields = fields;
        }
        model.catalog_language = declaration::attr(table, "fts_catalog").map(str::to_owned);
        if let Some(Value::Object(fields)) = table
            .attrs
            .get("fts_local")
            .and_then(declaration::json_data)
        {
            for (name, language) in fields {
                if let Some(language) = language.as_str() {
                    model.search_languages.insert(name, language.into());
                }
            }
        }
        for node in ["columns", "virtual_columns", "composites"]
            .into_iter()
            .flat_map(|group| declaration::members(table, group))
        {
            for key in ["name_long", "name_short"] {
                if let Some(label) = declaration::attr(node, key) {
                    model
                        .labels
                        .entry(node.label.clone())
                        .or_default()
                        .insert(key.into(), label.into());
                }
            }
        }
        model.order_by = declaration::attr(table, "order_by").map(str::to_owned);
        model.star_columns.clear();
        for node in declaration::members(table, "columns") {
            let dtype = declaration::column_dtype(node).to_owned();
            if let Some(mode) = declaration::attr(node, "encrypted") {
                model.encryption.insert(node.label.clone(), mode.into());
            }
            if dtype == "VEC" {
                if let Some(size) = declaration::attr(node, "size").and_then(|s| s.parse().ok()) {
                    model.vector_sizes.insert(node.label.clone(), size);
                }
            }
            if dtype != "X" {
                model.star_columns.push(node.label.clone());
            }
            model.dtypes.insert(node.label.clone(), dtype);
        }
        for node in declaration::members(table, "composites") {
            model.virtual_dtypes.insert(node.label.clone(), "JS".into());
            let fields = declaration::declared_members(node, "columns");
            model
                .formulas
                .insert(node.label.clone(), Formula::Composite(fields));
        }
        for node in declaration::members(table, "virtual_columns") {
            let dtype =
                declaration::attr(node, "dtype").or_else(|| match node.node_tag.as_deref() {
                    Some("formulaColumn") => Some("A"),
                    Some("aliasColumn") => None,
                    _ => Some(declaration::column_dtype(node)),
                });
            if let Some(dtype) = dtype {
                model
                    .virtual_dtypes
                    .insert(node.label.clone(), dtype.to_owned());
            }
            if matches!(
                node.node_tag.as_deref(),
                Some("formulaColumn" | "subQueryColumn")
            ) && declaration::attr(node, "dtype").is_none()
            {
                model.undeclared.insert(node.label.clone());
            }
            if node.node_tag.as_deref() == Some("computedColumn") {
                let name = &node.label;
                let method = declaration::attr(node, "method")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("computedColumn_{name}"));
                let values = match node
                    .attrs
                    .get("depends_on")
                    .and_then(declaration::json_data)
                {
                    None | Some(Value::Null) => vec![],
                    Some(Value::String(s)) => s
                        .split(',')
                        .map(|item| Value::String(item.to_owned()))
                        .collect(),
                    Some(Value::Array(v)) => v,
                    _ => {
                        return Err(Error::Query(format!(
                            "Invalid computedColumn dependencies for {name}"
                        )))
                    }
                };
                let mut inputs = Vec::new();
                for v in values {
                    let dep = v
                        .as_str()
                        .unwrap_or("")
                        .trim()
                        .strip_prefix('$')
                        .unwrap_or_else(|| v.as_str().unwrap_or("").trim());
                    if !symbol(dep) {
                        return Err(Error::Query(format!(
                            "Invalid computedColumn dependency {v} for {name}"
                        )));
                    }
                    inputs.push(dep.to_owned());
                }
                model.computed.insert(
                    name.clone(),
                    select::computed::Definition { method, inputs },
                );
            } else if node.attrs.get("static") == Some(&true.into()) {
                model.star_columns.push(node.label.clone());
                model.all_columns.push(node.label.clone());
            }
            if node.node_tag.as_deref() == Some("aliasColumn") {
                let path = declaration::attr(node, "relation_path")
                    .ok_or_else(|| Error::Expression(node.label.clone()))?;
                model
                    .formulas
                    .insert(node.label.clone(), Formula::Alias(path.into()));
            } else if node.node_tag.as_deref() == Some("bagItemColumn") {
                let text = |key| declaration::attr(node, key).unwrap_or("").to_owned();
                model.formulas.insert(
                    node.label.clone(),
                    Formula::BagItem {
                        bag: text("bagcolumn"),
                        path: text("itempath"),
                        dtype: dtype.unwrap_or_default().into(),
                    },
                );
            } else if matches!(
                node.node_tag.as_deref(),
                Some("formulaColumn" | "subQueryColumn")
            ) {
                let mut attrs = Map::new();
                for (key, value) in &node.attrs {
                    if key.starts_with("var_")
                        || key.starts_with("select_")
                        || key.starts_with("exists_")
                        || matches!(
                            key.as_str(),
                            "select" | "exists" | "query" | "aggr" | "mode"
                        )
                    {
                        attrs.insert(
                            key.clone(),
                            declaration::json_data(value)
                                .ok_or_else(|| Error::Parameter(key.clone()))?,
                        );
                    }
                }
                // Imported trees can bypass ModelBuilder validation. Never
                // discard an explicit formula in favor of a default subquery.
                if node.node_tag.as_deref() == Some("formulaColumn") {
                    attrs.retain(|k, v| !matches!(k.as_str(), "select" | "exists") || !v.is_null());
                    let select = attrs.contains_key("select");
                    let exists = attrs.contains_key("exists");
                    if (select || exists)
                        && node
                            .attrs
                            .get("sql_formula")
                            .and_then(declaration::json_data)
                            .is_some_and(|v| !v.is_null())
                    {
                        return Err(Error::InvalidModel(format!(
                            "{}: sql_formula cannot be combined with select or exists",
                            node.label
                        )));
                    }
                    if select && exists {
                        return Err(Error::InvalidModel(format!(
                            "{}: specify exactly one of sql_formula, select, exists",
                            node.label
                        )));
                    }
                }
                let formula = if node.node_tag.as_deref() == Some("subQueryColumn") {
                    Formula::Subquery(attrs)
                } else if node.attrs.get("sql_formula") == Some(&true.into()) {
                    // Python formula_definition calls sql_formula_<name>(attr) on the table.
                    // Decision host-calls: the core runs no host code, so this is an error.
                    Formula::Method
                } else {
                    Formula::Sql(
                        if attrs.contains_key("select") || attrs.contains_key("exists") {
                            Some("#default".into())
                        } else {
                            declaration::attr(node, "sql_formula").map(str::to_owned)
                        },
                        attrs,
                    )
                };
                model.formulas.insert(node.label.clone(), formula);
            } else {
                // embed_field_parameters tests membership in all virtual columns.
                let tag = node.node_tag.as_deref().unwrap_or("virtual column");
                model
                    .formulas
                    .insert(node.label.clone(), Formula::UnsupportedVirtual(tag.into()));
            }
        }
        Ok(model)
    }

    fn qualified_name(&self) -> Result<String, Error> {
        if self.schema.is_empty() {
            return ident(&self.name);
        }
        Ok(format!("{}.{}", ident(&self.schema)?, ident(&self.name)?))
    }

    fn column(&self, logical: &str) -> Result<String, Error> {
        let physical = self
            .columns
            .get(logical)
            .ok_or_else(|| Error::UnknownColumn(format!("{}.{logical}", self.fullname)))?;
        ident(physical)
    }
}

fn source_dialect(source: &Bag) -> Result<(Dialect, &'static str), Error> {
    let implementation = source
        .get_node("db")
        .and_then(|db| declaration::attr(db, "implementation"));
    // Match package_sqlschema in Asqueel's common.py. This is a model
    // default, independent of the database connection's search path.
    Ok(match implementation.unwrap_or("sqlite").split(':').next() {
        Some("postgres" | "postgres3") => (Dialect::Postgres, "public"),
        Some("sqlite") => (Dialect::Sqlite, "main"),
        Some("duckdb") => (Dialect::DuckDb, "public"),
        Some("mysql") => (Dialect::Mysql, "public"),
        // SQL Server reserves public for a database role (error 2714).
        Some("mssql") => (Dialect::Mssql, "dbo"),
        _ => return Err(Error::UnsupportedFeature("Unknown SQL dialect".into())),
    })
}

impl Table {
    pub fn new(schema: &str, physical_name: &str, columns: &[(&str, &str)]) -> Result<Self, Error> {
        Ok(Self {
            environment: Default::default(),
            dialect: Dialect::Sqlite,
            raw_sql: false,
            read_plans: Default::default(),
            methods: None,
            model: TableModel::new(
                format!("{schema}.{physical_name}"),
                schema,
                physical_name,
                columns.iter().copied(),
            )?,
            related: BTreeMap::new(),
            relations: relations::Relations::default(),
        })
    }

    /// Keep correlated aggregates independent for a downstream SQL parser.
    /// Reuse this table across queries. The dialect, model, environment and
    /// parameter binding remain unchanged. Parol parses Asqueel expressions
    /// in both modes. Raw mode emits SQL without a downstream optimization pass.
    #[must_use]
    pub fn into_raw_sql(mut self) -> Self {
        self.read_plans = Default::default();
        self.raw_sql = true;
        self
    }

    /// The read compiler of the table's backend, as Python adapter.read_compiler.
    pub fn compiler(&self) -> &'static dyn QueryCompiler {
        match self.dialect {
            Dialect::Postgres if self.raw_sql => &compiler::RAW_POSTGRES,
            Dialect::Postgres => &compiler::POSTGRES,
            Dialect::Sqlite | Dialect::DuckDb | Dialect::Mysql | Dialect::Mssql => &compiler::BASE,
        }
    }

    fn relation_target(&self, name: &str) -> Result<&TableModel, Error> {
        if name == self.model.fullname {
            return Ok(&self.model);
        }
        self.related
            .get(name)
            .ok_or_else(|| Error::UnknownTable(name.to_owned()))?
            .as_ref()
            .map_err(|reason| Error::Relation(reason.clone()))
    }

    /// Resolve physical columns, declarative formulas and both directions of declared single-column relations.
    pub fn from_source(source: &Bag, name: &str) -> Result<Self, Error> {
        declaration::validate_source(source).map_err(Error::InvalidModel)?;
        Self::from_checked_source(source, name)
    }

    fn from_checked_source(source: &Bag, name: &str) -> Result<Self, Error> {
        let (dialect, default_schema) = source_dialect(source)?;
        let prepared = declaration::prepare(source, dialect)?;
        declaration::validate_prepared(&prepared).map_err(Error::InvalidModel)?;
        Self::from_prepared(&prepared, name, dialect, default_schema)
    }

    fn from_prepared(
        source: &Bag,
        name: &str,
        dialect: Dialect,
        default_schema: &str,
    ) -> Result<Self, Error> {
        let (pkg, table) = declaration::lookup_table(source, name)
            .ok_or_else(|| Error::UnknownTable(name.into()))?;
        let packages = declaration::packages(source);
        let model = TableModel::from_nodes(pkg, table, default_schema)?;
        // Index each remaining table once. Edges carry names, so cycles and
        // self-relations need no recursive model copies. Report errors on use.
        let mut related = BTreeMap::new();
        for package in packages {
            for node in declaration::members(package, "tables") {
                let key = format!("{}.{}", package.label, node.label);
                if key != name {
                    let target = TableModel::from_nodes(package, node, default_schema);
                    related.insert(key, target.map_err(|err| err.to_string()));
                }
            }
        }
        let mut relations = relations::Relations::build(packages)?;
        let mut table = Self {
            environment: Default::default(),
            dialect,
            raw_sql: false,
            read_plans: Default::default(),
            methods: None,
            model,
            related,
            relations: Default::default(),
        };
        relations.inherit_aliases(packages, &mut table)?;
        table.relations = relations;
        Ok(table)
    }
}

mod application_inputs;
#[cfg(not(target_arch = "wasm32"))]
pub mod cached_fetch;
pub use application_inputs::ApplicationInputs;
mod casefold;
mod compiler;
mod composition;
mod embedding_jobs;
pub use compiler::{BaseQueryCompiler, PostgresQueryCompiler, QueryCompiler};
#[cfg(not(target_arch = "wasm32"))]
pub use composition::QueryCursor;
pub use composition::{QueryDescription, SqlQuery};
pub use select::dependencies::{Clause, FieldUse, ManyUse, Reference, SelectDependencies};
pub mod declaration;
pub use declaration::SqlModelCatalog;
#[cfg(not(target_arch = "wasm32"))]
mod fetch;
#[cfg(not(target_arch = "wasm32"))]
pub mod hooks;
#[cfg(not(target_arch = "wasm32"))]
mod postgres_fetch;
mod query;
pub mod raw;
#[cfg(not(target_arch = "wasm32"))]
pub mod record_bag;
mod record_plan;
mod relations;
mod representation;
mod sql_lexer;
mod sql_parameters;
pub use query::QueryArg;
#[cfg(not(target_arch = "wasm32"))]
pub mod deferred;
#[cfg(not(target_arch = "wasm32"))]
mod postgres_session;
mod select;
pub use select::computed::Plan as ComputedPlan;
pub use select::ResultColumn;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
mod sqlite;
#[cfg(not(target_arch = "wasm32"))]
mod sqlite_regexp;
#[cfg(not(target_arch = "wasm32"))]
mod sqlite_session;
mod sqlserver_regexp;
#[cfg(not(target_arch = "wasm32"))]
pub use postgres_session::{PostgresDriver, PostgresSession};
#[cfg(not(target_arch = "wasm32"))]
pub use session::{Session, SessionError};
#[cfg(not(target_arch = "wasm32"))]
pub use sqlite_regexp::register_sqlite_regexp;
#[cfg(not(target_arch = "wasm32"))]
pub use sqlite_session::{SqliteDriver, SqliteSession};

#[cfg(not(target_arch = "wasm32"))]
pub use fetch::{FetchConnection, FetchError};
#[cfg(not(target_arch = "wasm32"))]
pub use sqlite::FetchRow;

pub use genro_toolbox::{kw, Kwargs};

pub mod prelude {
    pub use crate::{declaration::ModelBuilder, kw, QueryEnvironment, SqlModelCatalog, Table};
}

include!(concat!(env!("OUT_DIR"), "/asql_modules.rs"));
mod asql_grammar;
