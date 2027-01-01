//! Language-neutral Base reading contract. Model input is TYTX, never a connection.
use crate::{CompiledQuery, Dialect, Error, Kwargs, QueryArg, QueryEnvironment, Table};
use genro_bag::{
    genro_tytx::{Encoded, Transport},
    Bag,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Physical schema, table, optional scalar primary key and DATE columns.
pub type PostgresColumns = (String, String, Option<String>, Vec<String>);

/// Column metadata used to protect correlated PostgreSQL aggregates.
pub struct PostgresMetadata {
    pub columns: PostgresColumns,
    /// T cannot distinguish a physical text column from an unmanaged citext column.
    pub text: Vec<String>,
}

pub(crate) mod reuse;
use reuse::{Plans, Shape, Template};

pub struct RawCompiler {
    plans: Plans,
    source: std::sync::Arc<Bag>,
    application: Option<crate::ApplicationInputs>,
    tables: BTreeMap<String, Table>,
    dialect: &'static str,
}

const OPTIONS: &[&str] = &[
    "columns",
    "where",
    "sqlparams",
    "order_by",
    "limit",
    "offset",
    "group_by",
    "rollup",
    "cube",
    "grouping_sets",
    "having",
    "distinct",
    "bagFields",
    "addPkeyColumn",
    "for_update",
    "ignore_partition",
    "exclude_logical_deleted",
    "exclude_draft",
    "ignorePartition",
    "excludeLogicalDeleted",
    "excludeDraft",
];

// A postorder traversal. Consume ordinary operands once. Only named CTEs
// can be referenced repeatedly, retaining the shared Arc in SqlQuery.
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Cached {
        table: String,
        physical: String,
        sort: Option<String>,
        columns: Vec<crate::composition::CacheField>,
    },
    Table {
        table: String,
        options: serde_json::Map<String, Value>,
    },
    Search {
        table: String,
        method: SearchMethod,
        options: serde_json::Map<String, Value>,
    },
    Derived {
        parent: usize,
        options: serde_json::Map<String, Value>,
    },
    Set {
        op: String,
        left: usize,
        right: usize,
    },
    Cte {
        parent: usize,
        name: String,
        materialized: Option<bool>,
    },
}

#[derive(Clone, Copy, serde::Deserialize)]
enum SearchMethod {
    #[serde(rename = "tsQuery")]
    Text,
    #[serde(rename = "vectorQuery")]
    Vector,
    #[serde(rename = "hybridQuery")]
    Hybrid,
}

impl SearchMethod {
    fn build(
        self,
        table: &Table,
        mut args: serde_json::Map<String, Value>,
    ) -> Result<crate::SqlQuery<'_>, Error> {
        for name in args.keys() {
            if matches!(name.as_str(), "where" | "for_update")
                || (name == "order_by" && !matches!(self, Self::Text))
            {
                return Err(Error::Query(format!("Unsupported search option {name}")));
            }
        }
        let mut field = || match args.remove("field") {
            Some(Value::String(field)) => Ok(field),
            _ => Err(Error::Query("Expected search field".into())),
        };
        let (mut query, bindings) = match self {
            Self::Text => {
                let text = args.remove("querystring").unwrap_or(Value::Null);
                let (opts, bindings) =
                    split_options(args, &["condition", "field", "language", "rank", "snippet"]);
                (table.ts_query(text, opts)?, bindings)
            }
            Self::Vector => {
                let field = field()?;
                let vector = args
                    .remove("vector")
                    .ok_or_else(|| Error::Query("Expected vector".into()))?;
                let (opts, bindings) = split_options(args, &["condition"]);
                (table.vector_query(&field, vector, opts)?, bindings)
            }
            Self::Hybrid => {
                let field = field()?;
                let text = args
                    .remove("querystring")
                    .ok_or_else(|| Error::Query("Expected querystring".into()))?;
                let vector = args.remove("vector").filter(|v| !v.is_null());
                let (opts, bindings) =
                    split_options(args, &["condition", "language", "mode", "candidates"]);
                (table.hybrid_query(text, &field, vector, opts)?, bindings)
            }
        };
        query.bind_search_inputs(&bindings);
        Ok(query)
    }
}

fn split_options(
    args: serde_json::Map<String, Value>,
    extra: &[&'static str],
) -> (Kwargs<QueryArg>, Vec<(String, Value)>) {
    let mut options = Vec::new();
    let mut bindings = Vec::new();
    for (name, value) in args {
        if let Some(key) = OPTIONS.iter().chain(extra).copied().find(|k| *k == name) {
            options.push((key, QueryArg::Json(value)));
        } else {
            // Validate reserved names, duplicates and actual use in compile_scope,
            // where the projection, predicates and named subqueries are known.
            bindings.push((name, value));
        }
    }
    (options, bindings)
}

fn with_options<'a>(
    args: serde_json::Map<String, Value>,
    build: impl FnOnce(Kwargs<QueryArg>) -> crate::SqlQuery<'a>,
) -> crate::SqlQuery<'a> {
    let (options, bindings) = split_options(args, &[]);
    let mut query = build(options);
    query.bindings = bindings;
    query
}

struct Operand<'a> {
    query: Option<crate::SqlQuery<'a>>,
    shared: bool,
    referenced: bool,
}

fn operand<'a>(built: &mut [Operand<'a>], index: usize) -> Result<crate::SqlQuery<'a>, Error> {
    built
        .get_mut(index)
        .and_then(|item| {
            item.referenced = true;
            if item.shared {
                item.query.clone()
            } else {
                item.query.take()
            }
        })
        .ok_or_else(|| Error::Composition("Invalid composition operand".into()))
}

impl RawCompiler {
    pub fn new(tytx: &str) -> Result<Self, Error> {
        let source = Bag::from_tytx(
            &crate::declaration::registry(),
            &Encoded::from(tytx),
            Transport::Json,
            true,
        )
        .map_err(|e| Error::InvalidModel(e.to_string()))?;
        crate::declaration::validate_source(&source).map_err(Error::InvalidModel)?;
        let dialect = match crate::source_dialect(&source)?.0 {
            Dialect::Postgres => "postgres",
            Dialect::Sqlite => "sqlite",
            Dialect::Mysql => "mysql",
            Dialect::DuckDb => "duckdb",
            Dialect::Mssql => "mssql",
        };
        Ok(Self {
            plans: Plans::default(),
            source: source.into(),
            application: None,
            tables: BTreeMap::new(),
            dialect,
        })
    }

    /// Build a fresh environment per request. Never retain one tenant's keys for the next read.
    fn resolve(&mut self, request: Value) -> Result<(crate::SqlQuery<'_>, bool), Error> {
        let Value::Object(mut args) = request else {
            return Err(Error::Query("Expected a query object".into()));
        };
        let operation = args.remove("operation").unwrap_or(json!("select"));
        if let Some(d) = args.remove("dialect") {
            if d != self.dialect {
                return Err(Error::Query("Model and adapter dialect differ".into()));
            }
        }
        let env = QueryEnvironment::default();
        if let Some(values) = args.remove("environment") {
            let Value::Object(values) = values else {
                return Err(Error::Query("Expected an environment object".into()));
            };
            env.update(values);
        }
        let steps: Vec<Step> = if let Some(value) = args.remove("steps") {
            if !args.is_empty() {
                return Err(Error::Composition("Unexpected outer query options".into()));
            }
            serde_json::from_value(value).map_err(|e| Error::Composition(e.to_string()))?
        } else {
            let Some(Value::String(table)) = args.remove("table") else {
                return Err(Error::Query("Expected a table".into()));
            };
            vec![Step::Table {
                table,
                options: args,
            }]
        };
        if steps.is_empty() || steps.len() > 256 {
            return Err(Error::Composition("Expected 1 to 256 query steps".into()));
        }
        for step in &steps {
            if let Step::Cached { table, .. }
            | Step::Table { table, .. }
            | Step::Search { table, .. } = step
            {
                let t =
                    match self.tables.entry(table.clone()) {
                        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(e) => {
                            let mut t =
                                Table::from_checked_source(&self.source, e.key())?.into_raw_sql();
                            if let Some(edits) = self.source.get_node("db").and_then(|db| {
                                crate::declaration::attr(db, "_asql_live_conditions")
                            }) {
                                t.relations.apply_conditions(edits)?;
                            }
                            let t = match &self.application {
                                Some(inputs) => t.with_application_inputs(inputs.clone())?,
                                None => t,
                            };
                            e.insert(t)
                        }
                    };
                t.environment = env.clone();
            }
        }
        let mut built = Vec::with_capacity(steps.len());
        for step in steps {
            let shared = matches!(step, Step::Cte { .. });
            let query = match step {
                Step::Cached {
                    table,
                    physical,
                    sort,
                    columns,
                } => self.tables[&table].cache_source(&physical, sort.as_deref(), columns)?,
                Step::Table {
                    table,
                    options: opts,
                } => with_options(opts, |args| self.tables[&table].sql_query(args)),
                Step::Search {
                    table,
                    method,
                    options,
                } => method.build(&self.tables[&table], options)?,
                Step::Derived {
                    parent,
                    options: opts,
                } => {
                    let parent = operand(&mut built, parent)?;
                    with_options(opts, |args| parent.query(args))
                }
                Step::Cte {
                    parent,
                    name,
                    materialized,
                } => operand(&mut built, parent)?.cte(&name, materialized)?,
                Step::Set { op, left, right } => {
                    let a = operand(&mut built, left)?;
                    let b = operand(&mut built, right)?;
                    match op.as_str() {
                        "UNION" => a.union(b)?,
                        "UNION ALL" => a.union_all(b)?,
                        "INTERSECT" => a.intersect(b)?,
                        "EXCEPT" => a.except(b)?,
                        "RRF" if self.dialect == "postgres" => a.combine(b, "RRF")?,
                        _ => return Err(Error::Composition("Unknown set operation".into())),
                    }
                }
            };
            built.push(Operand {
                query: Some(query),
                shared,
                referenced: false,
            });
        }
        let query = built.pop().unwrap().query.unwrap();
        // Every edge points backwards. Requiring a later use of every
        // non-root step also rules out disconnected chains of shared CTEs.
        if built.iter().any(|item| !item.referenced) {
            return Err(Error::Composition("Unused composition operand".into()));
        }
        let count = match operation.as_str() {
            Some("select") => false,
            Some("count") => true,
            _ => return Err(Error::UnsupportedFeature("Expected select or count".into())),
        };
        Ok((query, count))
    }

    /// Prepare a query for the native Rust driver.
    pub fn query(&mut self, request: Value) -> Result<CompiledQuery, Error> {
        let shape = Shape::new(&request, true);
        if let Some(Template::Native(p)) = shape.as_ref().and_then(|k| self.plans.get(k)) {
            return p.prepare_arguments(crate::source_dialect(&self.source)?.0, None);
        }
        let (q, count) = self.resolve(request)?;
        let p = q.read_plan(count)?;
        let saved = shape
            .filter(|key| key.admits(&p))
            .map(|k| (k, Template::Native(Box::new(p.clone()))));
        let result = q.prepare_read(p, count)?.0;
        if let Some((key, template)) = saved {
            self.plans.put(key, template)
        }
        Ok(result)
    }

    /// Reused plans on this immutable model handle. Rows are never cached.
    pub fn plan_hits(&self) -> u64 {
        self.plans.hits
    }

    /// Return a named plan for adapter preparation in the embedding language.
    pub fn compile(&mut self, request: Value) -> Result<Value, Error> {
        let mut shape = Shape::new(&request, false);
        if let Some(Template::Wire(out)) = shape.as_ref().and_then(|k| self.plans.get(k)) {
            return Ok(out);
        }
        let output = self.compile_inner(request, &mut shape)?;
        if let Some(key) = shape.filter(|_| output.get("sql").is_some()) {
            self.plans.put(key, Template::Wire(output.clone()));
        }
        Ok(output)
    }

    fn compile_inner(&mut self, request: Value, shape: &mut Option<Shape>) -> Result<Value, Error> {
        if let Some(args) = request.get("embedding_task") {
            if self.dialect != "postgres" || request.as_object().unwrap().len() != 1 {
                return Err(Error::Query(
                    "Expected an isolated PostgreSQL embedding task".into(),
                ));
            }
            let table = Table::from_source(
                &self.source,
                args["table"]
                    .as_str()
                    .ok_or_else(|| Error::Query("Missing table".into()))?,
            )?;
            let result = table.embedding_task(args)?;
            return Ok(json!({"embedding_task":result}));
        }
        // A trusted host supplies lifecycle data separately from user query options.
        if let Some(record) = request.get("record_plan") {
            if !matches!(self.dialect, "sqlite" | "postgres")
                || request.as_object().unwrap().len() != 1
            {
                return Err(Error::Query(
                    "Expected an isolated SQLite or PostgreSQL record plan".into(),
                ));
            }
            let mut payload = record.clone();
            let selection = payload.as_object_mut().and_then(|o| o.remove("selection"));
            let dialect = crate::source_dialect(&self.source)?.0;
            let mut out = if let Some(request) = selection {
                let (query, count) = self.resolve(request)?;
                if count {
                    return Err(Error::Query("Expected selected keys".into()));
                }
                crate::record_plan::compile_selected(
                    payload,
                    Some(query.selection_keys()?),
                    dialect,
                )?
            } else {
                crate::record_plan::compile(payload, dialect)?
            };
            if self.dialect == "postgres"
                && record["operation"] == "delete"
                && record.get("selection").is_none()
            {
                out["sql"] = json!(format!(
                    "{} RETURNING 1",
                    out["sql"].as_str().expect("record SQL")
                ));
            }
            out["dialect"] = json!(self.dialect);
            return Ok(out);
        }
        if let Some(inputs) = request.get("application_inputs") {
            let mut req = request.clone();
            req.as_object_mut().unwrap().remove("application_inputs");
            let mut isolated = Self {
                plans: Plans::default(),
                source: self.source.clone(),
                tables: BTreeMap::new(),
                dialect: self.dialect,
                application: Some(
                    serde_json::from_value(inputs.clone())
                        .map_err(|e| Error::InvalidModel(e.to_string()))?,
                ),
            };
            return match isolated.compile_inner(req, shape) {
                Err(Error::MissingModelInput {
                    table,
                    method,
                    reason,
                }) => {
                    let mut msg = json!({"error":reason.to_string(),"missing_input":{"table":table,"method":method}});
                    if matches!(*reason, Error::UnsupportedFeature(_)) {
                        msg["kind"] = json!("unsupported_feature");
                    }
                    Ok(msg)
                }
                result => result,
            };
        }
        let mut request = request;
        let description = request
            .as_object_mut()
            .and_then(|o| o.remove("describe_language"));
        let (query, count) = self.resolve(request)?;
        if let Some(language) = description {
            if count {
                return Err(Error::Query("Expected a query to describe".into()));
            }
            let d = query.describe(
                language
                    .as_str()
                    .ok_or_else(|| Error::Query("Expected a language".into()))?,
            )?;
            return Ok(
                json!({"description":{"text":d.text,"complete":d.complete,"diagnostics":d.diagnostics}}),
            );
        }
        let p = query.read_plan(count)?;
        if shape.as_ref().is_some_and(|k| !k.admits(&p)) {
            *shape = None;
        }
        let origins = query.cache_origins(&p.columns);
        let scopes = p
            .scoped
            .as_ref()
            .map(|s| json!({"targets":s.targets,"missing":s.missing,"fixed":s.fixed}));
        let mut response = json!({"compiler":"asqueel-rust-raw/1","dialect":self.dialect,
            "sql":p.sql,"params":p.params,"columns":p.columns,"origins":origins,
            "input_parameters":p.input_parameters,"local_parameters":p.local_parameters(),
            "environment_keys":p.environment_keys,"evaluate_bag_columns":p.evaluate_bag_columns,
            "for_update":p.for_update,"lock_table":p.lock_table,"lock_column":p.lock_column,
            "scopes":scopes,"dependencies":p.dependencies});
        if let Some(clauses) = p.clauses {
            response["clauses"] = *clauses;
        }
        if !p.warnings.is_empty() {
            response["warnings"] = json!(p.warnings);
        }
        Ok(response)
    }
}

impl RawCompiler {
    /// Physical PostgreSQL keys declared by the prepared model. Skip remote
    /// stores, ambiguous physical mappings and non-scalar keys.
    pub fn scalar_primary_keys(&self) -> Result<Vec<(String, String, String)>, Error> {
        Ok(self
            .postgres_columns()?
            .into_iter()
            .filter_map(|(schema, table, key, _)| Some((schema, table, key?)))
            .collect())
    }

    /// Physical schema, table, scalar primary key and plain DATE columns.
    pub fn postgres_columns(&self) -> Result<Vec<PostgresColumns>, Error> {
        Ok(self
            .postgres_metadata()?
            .into_iter()
            .map(|m| m.columns)
            .collect())
    }

    /// Collect all optimizer metadata in one traversal of the prepared model.
    pub fn postgres_metadata(&self) -> Result<Vec<PostgresMetadata>, Error> {
        use crate::declaration;
        if self.dialect != "postgres" {
            return Ok(Vec::new());
        }
        let (dialect, schema) = crate::source_dialect(&self.source)?;
        let prepared = declaration::prepare(&self.source, dialect)?;
        declaration::validate_prepared(prepared.as_ref()).map_err(Error::InvalidModel)?;
        let mut keys = BTreeMap::new();
        for pkg in declaration::packages(prepared.as_ref()) {
            for table in declaration::members(pkg, "tables") {
                let model = crate::TableModel::from_nodes(pkg, table, schema)?;
                if model.remote_store || model.schema.is_empty() {
                    continue;
                }
                let key = match model.physical_keys.as_slice() {
                    [k] => model.columns.get(k).cloned(),
                    _ => None,
                };
                let dates = model
                    .dtypes
                    .iter()
                    .filter(|(_, dtype)| dtype.as_str() == "D")
                    .filter_map(|(column, _)| model.columns.get(column).cloned())
                    .collect();
                let text = model
                    .dtypes
                    .iter()
                    .filter(|(_, dtype)| dtype.as_str() == "T")
                    .filter_map(|(column, _)| model.columns.get(column).cloned())
                    .collect();
                keys.entry((model.schema, model.name))
                    .and_modify(|v| *v = None)
                    .or_insert(Some((key, dates, text)));
            }
        }
        Ok(keys
            .into_iter()
            .filter_map(|((s, t), metadata)| {
                metadata.map(|(key, dates, text)| PostgresMetadata {
                    columns: (s, t, key, dates),
                    text,
                })
            })
            .collect())
    }
}
