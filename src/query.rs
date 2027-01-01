//! Named entry point for the existing SELECT compiler.
use crate::{CompiledQuery, Error, Kwargs, Table};
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

pub(crate) const INVALID_POLICY_FLAG: &str = "exclude_draft and ignore_partition must be boolean";

pub(crate) const INVALID_DELETION_POLICY: &str =
    "exclude_logical_deleted must be True, False or mark";

#[derive(Clone)]
pub enum QueryArg {
    Bindings(Kwargs<Value>),
    Json(Value),
}

impl From<&str> for QueryArg {
    fn from(value: &str) -> Self {
        Self::Json(value.into())
    }
}
impl From<String> for QueryArg {
    fn from(value: String) -> Self {
        Self::Json(value.into())
    }
}
impl From<Kwargs<Value>> for QueryArg {
    fn from(value: Kwargs<Value>) -> Self {
        Self::Bindings(value)
    }
}
impl From<Value> for QueryArg {
    fn from(value: Value) -> Self {
        Self::Json(value)
    }
}

macro_rules! integer_query_arg {
    ($($ty:ty),+) => { $(
        impl From<$ty> for QueryArg {
            fn from(value: $ty) -> Self { Self::Json(Value::from(value)) }
        }
    )+ };
}
integer_query_arg!(bool, i32, i64, u32, u64, usize);

/// A list of strings, such as the value of `grouping_sets`.
impl From<&[&str]> for QueryArg {
    fn from(value: &[&str]) -> Self {
        Self::Json(value.iter().map(|text| Value::from(*text)).collect())
    }
}
impl<const N: usize> From<[&str; N]> for QueryArg {
    fn from(value: [&str; N]) -> Self {
        Self::from(value.as_slice())
    }
}

fn exclusive_grouping() -> Error {
    Error::Query("Use only one of group_by, rollup, cube and grouping_sets".into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeRole {
    /// Table::plan_query and plan_count expose compiler options.
    Compiler,
    /// SqlQuery and the raw bridge accept application keyword bindings.
    Application,
    Result,
    Operand,
}

#[derive(Default)]
pub(crate) struct SelectOptions {
    pub numbered: bool,
    pub distinct: bool,
    pub count: bool,
    pub bag_fields: bool,
    pub add_pkey: bool,
    pub for_update: Option<String>,
    pub offset: Option<u64>,
    pub limit: Option<u64>,
    pub policies: crate::policies::PolicyOptions,
    pub group_by: Option<String>,
    /// The sets of rollup, cube or grouping_sets. `group_by` lists their dimensions.
    pub grouping: Option<crate::select::grouping::GroupingPlan>,
    pub having: Option<String>,
    /// True in a scope of a composition: Python sets `projection_paths`.
    pub composition: bool,
    /// An authored order omitted from an unpaged operand or a base count.
    pub inactive_order: Option<String>,
}

impl Table {
    fn structured_where(
        &self,
        filters: serde_json::Map<String, Value>,
        params: &mut IndexMap<String, Value>,
        duplicates: &mut BTreeSet<String>,
    ) -> Result<String, Error> {
        if filters.is_empty() {
            return Err(Error::Query(
                "An empty filter mapping would select every row".into(),
            ));
        }
        let mut clauses = Vec::new();
        for (i, (name, mut value)) in filters.into_iter().enumerate() {
            let invalid = || Error::Query(format!("Expected a physical filter column: {name}"));
            let mut model = &self.model;
            let mut path = name.split('.').peekable();
            let key = loop {
                let segment = path.next().ok_or_else(invalid)?;
                if path.peek().is_none() {
                    break if name.starts_with('@') {
                        segment
                    } else {
                        segment.strip_prefix('$').unwrap_or(segment)
                    };
                }
                let edge = self.relations.lookup(
                    &model.fullname,
                    segment
                        .strip_prefix('@')
                        .filter(|s| crate::symbol(s))
                        .ok_or_else(invalid)?,
                )?;
                if edge.many {
                    return Err(invalid());
                }
                model = self.relation_target(&edge.target.table)?;
            };
            if !crate::symbol(key) || !model.columns.contains_key(key) {
                return Err(invalid());
            }
            let field = if name.starts_with(['$', '@']) {
                name.clone()
            } else {
                format!("${name}")
            };
            if value.is_null() {
                clauses.push(format!("{field} IS NULL"));
                continue;
            }
            if let Some(mode) = model.encryption.get(key) {
                return Err(Error::UnsupportedFeature(format!("Cannot compare encrypted column {name} in mode {mode} without a configured encryptor")));
            }
            if value.as_str().is_some_and(|s| s.starts_with(['$', '@'])) {
                value = Value::Array(vec![value])
            }
            let op = if value.is_array() { "IN" } else { "=" };
            let binding = format!("__filter_{i}");
            clauses.push(format!("{field} {op} :{binding}"));
            if params.insert(binding.clone(), value).is_some() {
                duplicates.insert(binding);
            }
        }
        Ok(clauses.join(" AND "))
    }

    /// Compile the projection, model-aware WHERE, ordering and limit.
    /// sqlparams accepts named scalar bindings, including a nested kw! invocation.
    pub fn query(&self, options: Kwargs<QueryArg>) -> Result<CompiledQuery, Error> {
        self.sql_query(options).compiled()
    }

    /// Return the named SELECT plan before the adapter prepares literal values.
    pub fn plan_query(&self, options: Kwargs<QueryArg>) -> Result<crate::SelectPlan, Error> {
        self.compile_query(options, false)
    }

    pub fn plan_count(&self, options: Kwargs<QueryArg>) -> Result<crate::SelectPlan, Error> {
        self.compile_scope(options, &[], false, None, ScopeRole::Compiler, true)
    }

    pub(crate) fn compile_query(
        &self,
        options: Kwargs<QueryArg>,
        numbered: bool,
    ) -> Result<crate::SelectPlan, Error> {
        self.compile_scope(options, &[], numbered, None, ScopeRole::Compiler, false)
    }

    /// Compile one scope: a model query, or a query on the rows of `derived`.
    pub(crate) fn compile_scope(
        &self,
        options: Kwargs<QueryArg>,
        dynamic: &[(String, Value)],
        numbered: bool,
        derived: Option<&crate::composition::Derived>,
        role: ScopeRole,
        count: bool,
    ) -> Result<crate::SelectPlan, Error> {
        if derived.is_some()
            && options.iter().any(|(key, _)| {
                matches!(
                    *key,
                    "addPkeyColumn"
                        | "exclude_draft"
                        | "excludeDraft"
                        | "exclude_logical_deleted"
                        | "excludeLogicalDeleted"
                        | "ignore_partition"
                        | "ignorePartition"
                )
            })
        {
            return Err(Error::UnsupportedFeature(
                "Set row policies and pkey options on the base-table query".into(),
            ));
        }
        let mut columns = None;
        let mut group_by = None;
        let mut having = None;
        let mut policies = crate::policies::PolicyOptions::default();
        let mut predicate = None;
        let mut order = None;
        let mut args = SelectOptions {
            numbered,
            count,
            composition: matches!(role, ScopeRole::Operand | ScopeRole::Result),
            ..Default::default()
        };
        let mut params = IndexMap::new();
        let mut seen = HashMap::new();
        let mut duplicates = BTreeSet::new();
        let mut keywords = Vec::new();
        // The native API has static keyword names. The JSON bridge owns
        // dynamic names for this scope, including through later rebinds.
        let bindings = dynamic
            .iter()
            .map(|(key, value)| (key.as_str(), QueryArg::Json(value.clone())));
        for (original, value) in options.into_iter().chain(bindings) {
            let key = match original {
                "excludeDraft" => "exclude_draft",
                "excludeLogicalDeleted" => "exclude_logical_deleted",
                "ignorePartition" => "ignore_partition",
                other => other,
            };
            if let Some(previous) = seen.insert(key, original) {
                if previous != original {
                    let alias = if original == key { previous } else { original };
                    return Err(Error::Query(format!(
                        "Conflicting query options: {alias} and {key}"
                    )));
                }
                return Err(Error::Query(format!("duplicate option {key}")));
            }
            match (key, value) {
                ("exclude_draft", QueryArg::Json(Value::Bool(v))) => policies.include_draft = !v,
                ("ignore_partition", QueryArg::Json(Value::Bool(v))) => {
                    policies.ignore_partition = v
                }
                ("exclude_logical_deleted", QueryArg::Json(Value::Bool(v))) => {
                    policies.include_deleted = !v
                }
                ("exclude_logical_deleted", QueryArg::Json(Value::String(v))) if v == "mark" => {
                    policies.mark_deleted = true
                }
                ("exclude_draft" | "ignore_partition", _) => {
                    return Err(Error::InvalidModel(INVALID_POLICY_FLAG.into()))
                }
                ("exclude_logical_deleted", _) => {
                    return Err(Error::InvalidModel(INVALID_DELETION_POLICY.into()))
                }
                // Python table.query treats rowidx as an ordinary value. It
                // cannot activate the internal numbering of cached queries.
                ("rowidx", _) if role == ScopeRole::Compiler || !self.raw_sql => {
                    return Err(Error::UnsupportedFeature(
                        "query option 'rowidx' is not available in this release".into(),
                    ))
                }
                ("columns", QueryArg::Json(Value::String(text))) => columns = Some(text),
                ("columns", QueryArg::Json(Value::Array(items))) => {
                    let values = items
                        .iter()
                        .map(|item| item.as_str().filter(|s| !s.trim().is_empty()))
                        .collect::<Option<Vec<_>>>()
                        .filter(|items| !items.is_empty())
                        .ok_or_else(|| {
                            Error::Query(
                                "columns requires a nonempty sequence of projection strings".into(),
                            )
                        })?;
                    columns = Some(values.join(","));
                }
                ("where", QueryArg::Json(Value::String(text))) => predicate = Some(text),
                ("where", QueryArg::Json(Value::Null))
                | ("sqlparams", QueryArg::Json(Value::Null)) => (),
                ("where", QueryArg::Json(Value::Object(filters))) => {
                    if derived.is_some() {
                        return Err(Error::Query(
                            "Structured filters require a base table, not a projected query".into(),
                        ));
                    }
                    predicate =
                        Some(self.structured_where(filters, &mut params, &mut duplicates)?);
                }
                ("order_by", QueryArg::Json(Value::String(text))) => order = Some(text),
                ("group_by", QueryArg::Json(Value::String(text))) => group_by = Some(text),
                ("group_by", QueryArg::Json(Value::Null)) => (),
                ("rollup" | "cube" | "grouping_sets", QueryArg::Json(Value::Null)) => (),
                ("rollup" | "cube" | "grouping_sets", QueryArg::Json(value)) => {
                    let plan = crate::select::grouping::GroupingPlan::parse(key, &value)?;
                    if args.grouping.replace(plan).is_some() {
                        return Err(exclusive_grouping());
                    }
                }
                ("having", QueryArg::Json(Value::String(text))) => having = Some(text),
                ("having", QueryArg::Json(Value::Null)) => (),
                ("limit" | "offset" | "distinct" | "order_by", QueryArg::Json(Value::Null)) => (),
                ("limit" | "offset", QueryArg::Json(Value::Bool(false))) => (),
                ("limit" | "offset", QueryArg::Json(value)) => {
                    let n = value.as_u64().ok_or_else(|| {
                        Error::Query(format!("{key} must be a nonnegative integer"))
                    })?;
                    if key == "limit" {
                        args.limit = Some(n)
                    } else {
                        args.offset = Some(n)
                    }
                }
                ("distinct", QueryArg::Json(Value::Bool(v))) => args.distinct = v,
                ("bagFields", QueryArg::Json(Value::Bool(v))) => args.bag_fields = v,
                ("addPkeyColumn", QueryArg::Json(Value::Bool(v))) => args.add_pkey = v,
                ("for_update", QueryArg::Json(Value::Bool(v))) => {
                    args.for_update = v.then(String::new)
                }
                ("for_update", QueryArg::Json(Value::String(v)))
                    if matches!(v.as_str(), "NOWAIT" | "SKIP LOCKED") =>
                {
                    args.for_update = Some(v)
                }
                ("for_update", _) => {
                    return Err(Error::Query(
                        "for_update must be True, NOWAIT or SKIP LOCKED".into(),
                    ))
                }
                ("distinct", _) => {
                    return Err(Error::Query("distinct must be True, False or None".into()))
                }
                ("bagFields" | "addPkeyColumn", _) => {
                    return Err(Error::Query(format!("{key} must be a boolean")))
                }
                ("sqlparams", QueryArg::Bindings(bindings)) => {
                    for (name, value) in bindings {
                        if params.insert(name.to_owned(), value).is_some() {
                            duplicates.insert(name.to_owned());
                        }
                    }
                }
                ("sqlparams", QueryArg::Json(Value::Object(map))) => {
                    for (name, value) in map {
                        if params.insert(name.clone(), value).is_some() {
                            duplicates.insert(name);
                        }
                    }
                }
                (name, _) if name.starts_with("jc_") => {
                    return Err(Error::UnsupportedFeature(format!(
                        "join condition keyword {name} is not available in this release"
                    )));
                }
                (
                    "aggregateRows" | "_aggregateRows" | "relationDict" | "joinConditions"
                    | "sqlContextName" | "ignoreTableOrderBy" | "subtable" | "_storename"
                    | "storename" | "locale" | "mode" | "checkPermissions" | "aliasPrefix" | "lazy"
                    | "eager" | "virtual_columns" | "ignoreMissing" | "ignoreDuplicate",
                    _,
                ) => {
                    return Err(Error::UnsupportedFeature(format!(
                        "query option '{key}' is not available in this release"
                    )));
                }
                (name, QueryArg::Json(value))
                    if crate::symbol(name)
                        && !matches!(
                            name,
                            "where"
                                | "sqlparams"
                                | "order_by"
                                | "group_by"
                                | "rollup"
                                | "cube"
                                | "grouping_sets"
                                | "having"
                                | "columns"
                        ) =>
                {
                    if params.insert(name.into(), value).is_some() {
                        duplicates.insert(name.to_owned());
                    }
                    keywords.push(name);
                }
                _ => {
                    return Err(Error::Query(format!(
                        "unknown option or invalid value for {key}"
                    )))
                }
            }
        }
        if !duplicates.is_empty() {
            let names = duplicates
                .iter()
                .map(|name| format!("'{name}'"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Error::Query(format!(
                "Duplicate parameter declarations: [{names}]"
            )));
        }
        let columns = columns.unwrap_or_else(|| "*".into());
        args.policies = policies;
        if let Some(plan) = &args.grouping {
            if group_by.is_some_and(|text| !text.is_empty()) {
                return Err(exclusive_grouping());
            }
            group_by = Some(plan.columns());
        }
        args.group_by = group_by;
        args.having = having;
        // A base count and an unpaged operand need no SQL sort. Resolve the
        // explicit order independently, without activating the table default.
        let unpaged_operand = role == ScopeRole::Operand
            && args.limit.unwrap_or(0) == 0
            && args.offset.unwrap_or(0) == 0;
        if unpaged_operand || (count && self.raw_sql) {
            if self.raw_sql {
                args.inactive_order = order.take().filter(|s| !s.is_empty());
            }
            order = Some(String::new());
        }
        let mut plan = self.compile_select(
            &columns,
            predicate.as_deref(),
            params,
            order.as_deref(),
            args,
            derived,
        )?;
        if !keywords.is_empty() {
            // The named plan tracks model substitutions. Public placeholders
            // that survive those substitutions are also inputs to the read.
            let mut used: BTreeSet<_> = plan.input_parameters.iter().cloned().collect();
            for region in crate::sql_parameters::parameter_matches(&plan.sql, self.dialect, None) {
                let name = &plan.sql[region.start + 1..region.end];
                if !plan.local_parameters.iter().any(|local| local == name)
                    && !name
                        .strip_prefix("env_")
                        .is_some_and(|k| plan.environment_keys.contains(k))
                {
                    used.insert(name.to_owned());
                }
            }
            keywords.sort_unstable();
            for key in keywords {
                if used.contains(key) {
                    continue;
                }
                if !self.raw_sql {
                    return Err(Error::Query(format!(
                        "unknown option or unused binding {key}"
                    )));
                }
                plan.warnings.push(crate::UnusedQueryParameterWarning {
                    name: key.to_owned(),
                    input_parameters: used.iter().cloned().collect(),
                });
            }
        }
        // A composition declares the CTEs of all its scopes together.
        if matches!(role, ScopeRole::Compiler | ScopeRole::Application) {
            plan.declare_recursions(self.dialect);
        }
        Ok(plan)
    }
}
