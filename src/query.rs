//! Named entry point for the existing SELECT compiler.
use crate::{CompiledQuery, Error, Kwargs, Table};
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashSet;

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

#[derive(Default)]
pub(crate) struct SelectOptions {
    pub numbered: bool,
    pub policies: crate::policies::PolicyOptions,
    pub group_by: Option<String>,
    /// True in a scope of a composition: Python sets `projection_paths`.
    pub composition: bool,
}

impl Table {
    /// Compile the projection, model-aware WHERE, ordering and limit.
    /// sqlparams accepts named scalar bindings, including a nested kw! invocation.
    pub fn query(&self, options: Kwargs<QueryArg>) -> Result<CompiledQuery, Error> {
        Ok(self
            .plan_query(options)?
            .prepare_arguments(self.dialect, Some(&self.environment)))
    }

    /// Return the named SELECT plan before the adapter prepares literal values.
    pub fn plan_query(&self, options: Kwargs<QueryArg>) -> Result<crate::SelectPlan, Error> {
        self.compile_query(options, false)
    }

    pub(crate) fn compile_query(
        &self,
        options: Kwargs<QueryArg>,
        numbered: bool,
    ) -> Result<crate::SelectPlan, Error> {
        self.compile_scope(options, numbered, None, false)
    }

    /// Compile one scope: a model query, or a query on the rows of `derived`.
    pub(crate) fn compile_scope(
        &self,
        options: Kwargs<QueryArg>,
        numbered: bool,
        derived: Option<&crate::composition::Derived>,
        composition: bool,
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
        let mut policies = crate::policies::PolicyOptions::default();
        let mut predicate = None;
        let mut order = None;
        let mut limit = None;
        let mut params = IndexMap::new();
        let mut seen = HashSet::new();
        for (key, value) in options {
            let key = match key {
                "excludeDraft" => "exclude_draft",
                "excludeLogicalDeleted" => "exclude_logical_deleted",
                "ignorePartition" => "ignore_partition",
                other => other,
            };
            if !seen.insert(key) {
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
                    return Err(Error::InvalidModel(
                        "exclude_draft and ignore_partition must be boolean".into(),
                    ))
                }
                ("exclude_logical_deleted", _) => {
                    return Err(Error::InvalidModel(
                        "exclude_logical_deleted must be True, False or mark".into(),
                    ))
                }
                ("columns", QueryArg::Json(Value::String(text))) => columns = Some(text),
                ("where", QueryArg::Json(Value::String(text))) => predicate = Some(text),
                ("where", QueryArg::Json(Value::Null)) => (),
                ("order_by", QueryArg::Json(Value::String(text))) => order = Some(text),
                ("group_by", QueryArg::Json(Value::String(text))) => group_by = Some(text),
                ("group_by", QueryArg::Json(Value::Null)) => (),
                ("limit", QueryArg::Json(Value::Null)) => (),
                ("limit", QueryArg::Json(value)) => {
                    let n = value.as_i64().filter(|n| *n >= 0).ok_or_else(|| {
                        Error::Query("limit must be a nonnegative integer".into())
                    })?;
                    if n > 0 {
                        limit = Some(n);
                    }
                }
                ("sqlparams", QueryArg::Bindings(bindings)) => {
                    for (name, value) in bindings {
                        if params.insert(name.to_owned(), value).is_some() {
                            return Err(Error::Query(format!("duplicate parameter {name}")));
                        }
                    }
                }
                ("sqlparams", QueryArg::Json(Value::Object(map))) => params.extend(map),
                _ => {
                    return Err(Error::Query(format!(
                        "unknown option or invalid value for {key}"
                    )))
                }
            }
        }
        let columns = columns.ok_or_else(|| Error::Query("columns are required".into()))?;
        let mut query = self.compile_select(
            &columns,
            predicate.as_deref(),
            params,
            order.as_deref(),
            SelectOptions {
                numbered,
                policies,
                group_by,
                composition,
            },
            derived,
        )?;
        if let Some(n) = limit {
            query.sql.push_str(&format!("\nLIMIT {n}"));
        }
        Ok(query)
    }
}
