//! Compile model-driven SELECTs and fetch their rows on PostgreSQL and SQLite.
use genro_bag::{Bag, BagNode};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Error, PartialEq)]
pub enum Error {
    #[error("query: {0}")]
    Query(String),
    #[error("unknown logical table {0:?}")]
    UnknownTable(String),
    #[error("Unknown column {0}")]
    UnknownColumn(String),
    #[error("formula method {method}: {reason}")]
    FormulaMethod { method: String, reason: String },
    #[error("cyclic formula reference {0:?}")]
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
#[derive(Debug, PartialEq, Serialize)]
pub struct SelectPlan {
    pub sql: String,
    pub params: indexmap::IndexMap<String, Value>,
    pub input_parameters: Vec<String>,
    pub environment_keys: std::collections::BTreeSet<String>,
    /// Result metadata of each projected column, as in Python plan.result_columns.
    #[serde(skip)]
    pub(crate) columns: Vec<select::ResultColumn>,
    /// The number of projected terms before duplicate aliases merge.
    #[serde(skip)]
    pub(crate) projected_terms: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CompiledQuery {
    #[serde(skip)]
    live: Option<environment::LiveBindings>,
    pub sql: String,
    pub params: BTreeMap<String, Value>,
}

/// The physical schema and table name come from the application's model.
/// Column references in queries always use their logical names.
pub struct Table {
    environment: QueryEnvironment,
    dialect: Dialect,
    pkey: Option<String>,
    model: TableModel,
    related: BTreeMap<String, Result<TableModel, String>>,
    relations: relations::Relations,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Dialect {
    Postgres,
    Sqlite,
}

type FormulaMethod = Box<dyn Fn(&mut Map<String, Value>) -> Result<String, String> + Send + Sync>;

enum Formula {
    UnsupportedVirtual(String),
    Alias(String),
    Sql(Option<String>),
    Method {
        attrs: Map<String, Value>,
        callback: Option<FormulaMethod>,
    },
    /// A formulaColumn declared with a `select` mapping: a correlated scalar subquery.
    Select(select::SubqueryDefinition),
    Invalid(String),
}

mod environment;
pub use environment::QueryEnvironment;
mod policies;
struct TableModel {
    policies: policies::Policies,
    dtypes: BTreeMap<String, String>,
    star_columns: Vec<String>,
    order_by: Option<String>,
    fullname: String,
    schema: String,
    name: String,
    columns: BTreeMap<String, String>,
    formulas: BTreeMap<String, Formula>,
    virtual_dtypes: BTreeMap<String, String>,
}

fn ident(text: &str) -> Result<String, Error> {
    if text.is_empty() || text.contains('\0') {
        return Err(Error::Identifier);
    }
    Ok(format!("\"{}\"", text.replace('"', "\"\"")))
}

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
        for (logical, physical) in columns {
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
            policies: Default::default(),
            dtypes: Default::default(),
            order_by: None,
            schema: schema.into(),
            name: physical_name.into(),
            star_columns: Vec::new(),
            columns: mapping,
            formulas: BTreeMap::new(),
            virtual_dtypes: BTreeMap::new(),
        })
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
        model.policies = policies::Policies::from_node(table);
        model.dtypes.extend(
            declaration::members(table, "columns")
                .iter()
                .map(|n| (n.label.clone(), declaration::column_dtype(n).to_owned())),
        );
        model.order_by = declaration::attr(table, "order_by").map(str::to_owned);
        model.star_columns.extend(
            declaration::members(table, "columns")
                .iter()
                .filter(|col| declaration::attr(col, "dtype") != Some("X"))
                .map(|col| col.label.clone()),
        );
        for node in declaration::members(table, "virtual_columns") {
            if let Some(dtype) = declaration::attr(node, "dtype") {
                model
                    .virtual_dtypes
                    .insert(node.label.clone(), dtype.to_owned());
            }
            if node.attrs.get("static") == Some(&true.into()) {
                model.star_columns.push(node.label.clone());
            }
            if node.node_tag.as_deref() == Some("aliasColumn") {
                let path = declaration::attr(node, "relation_path")
                    .ok_or_else(|| Error::Expression(node.label.clone()))?;
                model
                    .formulas
                    .insert(node.label.clone(), Formula::Alias(path.into()));
            } else if node.node_tag.as_deref() == Some("formulaColumn")
                && node.attrs.contains_key("select")
            {
                let label = format!("{}.{}", model.fullname, node.label);
                let formula = select::SubqueryDefinition::from_attrs(node, &label)
                    .map_or_else(Formula::Invalid, Formula::Select);
                model.formulas.insert(node.label.clone(), formula);
            } else if node.node_tag.as_deref() == Some("formulaColumn") {
                let formula = if node.attrs.get("sql_formula") == Some(&true.into()) {
                    let mut attrs = Map::new();
                    for key in ["name", "dtype"] {
                        if let Some(value) = declaration::attr(node, key) {
                            attrs.insert(key.into(), value.into());
                        }
                    }
                    attrs.insert("sql_formula".into(), true.into());
                    attrs.insert(
                        "static".into(),
                        (node.attrs.get("static") == Some(&true.into())).into(),
                    );
                    Formula::Method {
                        attrs,
                        callback: None,
                    }
                } else {
                    Formula::Sql(declaration::attr(node, "sql_formula").map(str::to_owned))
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

impl Table {
    pub fn new(schema: &str, physical_name: &str, columns: &[(&str, &str)]) -> Result<Self, Error> {
        Ok(Self {
            environment: Default::default(),
            dialect: Dialect::Sqlite,
            pkey: None,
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

    /// The read compiler of the table's backend, as Python adapter.read_compiler.
    pub fn compiler(&self) -> &'static dyn QueryCompiler {
        match self.dialect {
            Dialect::Postgres => &compiler::POSTGRES,
            Dialect::Sqlite => &compiler::BASE,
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

    /// Attach a table method to a column declared with `sql_formula: true`.
    /// Each SELECT invokes it on first use with a fresh copy of the column attributes.
    pub fn register_formula_method(
        &mut self,
        method: &str,
        callback: impl Fn(&mut Map<String, Value>) -> Result<String, String> + Send + Sync + 'static,
    ) -> Result<(), Error> {
        let formula = method
            .strip_prefix("sql_formula_")
            .and_then(|column| self.model.formulas.get_mut(column));
        match formula {
            Some(Formula::Method { callback: slot, .. }) => {
                *slot = Some(Box::new(callback));
                Ok(())
            }
            _ => Err(Error::FormulaMethod {
                method: method.into(),
                reason: "no matching method-based formula on this table".into(),
            }),
        }
    }

    /// Resolve physical columns, declarative formulas and both directions of declared single-column relations.
    pub fn from_source(source: &Bag, name: &str) -> Result<Self, Error> {
        let (pkg, table) = declaration::lookup_table(source, name)
            .ok_or_else(|| Error::UnknownTable(name.into()))?;
        let implementation = source
            .get_node("db")
            .and_then(|db| declaration::attr(db, "implementation"));
        let (dialect, default_schema) = match implementation.unwrap_or("sqlite").split(':').next() {
            Some("postgres" | "postgres3") => (Dialect::Postgres, "public"),
            _ => (Dialect::Sqlite, "main"),
        };
        declaration::validate_relation_names(source).map_err(Error::InvalidModel)?;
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
        Ok(Self {
            environment: Default::default(),
            dialect,
            pkey: declaration::attr(table, "pkey").map(str::to_owned),
            model,
            related,
            relations: relations::Relations::build(packages)?,
        })
    }
}

pub mod cached_fetch;
mod compiler;
mod composition;
pub use compiler::{BaseQueryCompiler, PostgresQueryCompiler, QueryCompiler};
pub use composition::SqlQuery;
pub mod declaration;
mod fetch;
pub mod hooks;
mod postgres_fetch;
mod query;
mod relations;
mod sql_parameters;
pub use query::QueryArg;
pub mod deferred;
mod postgres_session;
mod select;
pub mod session;
mod sqlite;
mod sqlite_session;
pub use postgres_session::{PostgresDriver, PostgresSession};
pub use session::{Session, SessionError};
pub use sqlite_session::{SqliteDriver, SqliteSession};

pub use fetch::{FetchConnection, FetchError};
pub use sqlite::FetchRow;

pub use genro_toolbox::{kw, Kwargs};

pub mod prelude {
    pub use crate::{declaration::ModelBuilder, kw, QueryEnvironment, Table};
}
