//! Compiler snapshots and execution-time environment bindings (environment.py).
use crate::{
    policies::{truthy, Env},
    Error, Table,
};
use genro_bag::Bag;
use serde_json::Value;
use std::sync::{Arc, RwLock};

/// Share this handle between table queries belonging to the same read session.
#[derive(Clone, Debug, Default)]
pub struct QueryEnvironment(Arc<RwLock<Env>>);

impl QueryEnvironment {
    pub fn update<K: Into<String>>(&self, values: impl IntoIterator<Item = (K, Value)>) {
        self.0
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .extend(values.into_iter().map(|(k, v)| (k.into(), v)));
    }
    /// True when both handles share the same environment.
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn snapshot(&self) -> Env {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn table(&self, source: &Bag, name: &str) -> Result<Table, Error> {
        let mut table = Table::from_source(source, name)?;
        table.environment = self.clone();
        Ok(table)
    }
}
impl Table {
    /// Merge session values. Later fetches re-read the keys retained by the compiler.
    pub fn update_env<K: Into<String>>(&self, values: impl IntoIterator<Item = (K, Value)>) {
        self.environment.update(values);
    }
}

/// The environment keys retained by Python compile_plan and rebound at execution.
#[derive(Debug, Clone)]
pub(crate) struct LiveBindings {
    pub keys: std::collections::BTreeSet<String>,
    pub environment: QueryEnvironment,
}
impl PartialEq for LiveBindings {
    fn eq(&self, other: &Self) -> bool {
        self.keys == other.keys && Arc::ptr_eq(&self.environment.0, &other.environment.0)
    }
}
impl crate::CompiledQuery {
    /// Construct a raw named statement, whose parameters are all supplied explicitly.
    pub fn new(sql: String, params: std::collections::BTreeMap<String, Value>) -> Self {
        Self {
            sql,
            params,
            live: None,
        }
    }
    pub(crate) fn for_execution(&self) -> std::borrow::Cow<'_, Self> {
        let Some(live) = &self.live else {
            return std::borrow::Cow::Borrowed(self);
        };
        let env = live.environment.snapshot();
        let mut params = self.params.clone();
        for key in &live.keys {
            let mut value = env.get(key).cloned().unwrap_or(Value::Null);
            if key == "workdate" && !truthy(&value) {
                value = chrono::Local::now().date_naive().to_string().into();
            }
            params.insert(format!("env_{key}"), value);
        }
        std::borrow::Cow::Owned(Self::new(self.sql.clone(), params))
    }
}
