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
pub struct QueryEnvironment(Arc<RwLock<Env>>, bool, Option<Arc<Env>>);

#[derive(Debug, Clone, Ord, PartialOrd, Eq, PartialEq)]
pub(crate) enum ContextKey {
    Live(String),
    Literal(String),
}
pub(crate) type ContextValues = std::collections::BTreeMap<ContextKey, Option<Value>>;

impl QueryEnvironment {
    /// AsqueelDb.environment_snapshot supplies defaults. Default::default()
    /// instead models a standalone compiler with an explicit environment.
    pub fn application() -> Self {
        Self(Default::default(), true, None)
    }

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

    pub(crate) fn freeze_literals(&mut self, values: Env) {
        self.2 = Some(Arc::new(values));
    }
    pub(crate) fn literals<'a>(&'a self, snapshot: &'a Env) -> &'a Env {
        self.2.as_deref().unwrap_or(snapshot)
    }
    pub(crate) fn snapshot(&self) -> Env {
        let mut env = self.0.read().unwrap_or_else(|e| e.into_inner()).clone();
        if self.1 {
            if !env.get("workdate").is_some_and(truthy) {
                env.insert(
                    "workdate".into(),
                    chrono::Local::now().date_naive().to_string().into(),
                );
            }
            if !env.get("locale").is_some_and(truthy) {
                let locale = std::env::var("GNR_LOCALE")
                    .ok()
                    .or_else(|| {
                        ["LC_ALL", "LC_CTYPE", "LANG"]
                            .into_iter()
                            .filter_map(|k| std::env::var(k).ok())
                            .find(|s| !s.is_empty())
                            .map(|s| s.split('.').next().unwrap_or("").to_owned())
                            .filter(|s| !matches!(s.as_str(), "C" | "POSIX"))
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "en_GB".into());
                env.insert("locale".into(), locale.into());
            }
        }
        env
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
#[derive(Clone)]
pub(crate) struct LiveBindings {
    pub keys: std::collections::BTreeSet<String>,
    pub environment: QueryEnvironment,
    pub replay: Option<Replay>,
}
#[derive(Clone)]
pub(crate) struct Replay {
    query: Arc<crate::SqlQuery<'static>>,
    count: bool,
    original: std::collections::BTreeMap<String, Option<Value>>,
    pub overrides: std::collections::BTreeMap<String, Value>,
}
impl std::fmt::Debug for LiveBindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveBindings")
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}
impl LiveBindings {
    pub fn retain(
        &mut self,
        query: crate::SqlQuery<'static>,
        count: bool,
        original: std::collections::BTreeMap<String, Option<Value>>,
    ) {
        self.replay = Some(Replay {
            query: Arc::new(query),
            count,
            original,
            overrides: Default::default(),
        });
    }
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
            evaluate_bag_columns: Vec::new(),
            live: None,
            dependencies: Default::default(),
            warnings: Vec::new(),
            expansion: None,
            parameter_targets: Default::default(),
            for_update: None,
            lock_table: None,
            lock_column: None,
            input_parameters: Vec::new(),
            value_parameters: Vec::new(),
            collection_parameters: Vec::new(),
            missing_parameters: Vec::new(),
        }
    }
    pub(crate) fn for_execution(&self) -> Result<std::borrow::Cow<'_, Self>, Error> {
        let Some(live) = &self.live else {
            return Ok(std::borrow::Cow::Borrowed(self));
        };
        let env = live.environment.snapshot();
        // An environment change can introduce or remove a predicate or
        // change the number of expanded placeholders. Rebinding only the old
        // parameter names would keep a stale partition or stale allowed list.
        if let Some(replay) = &live.replay {
            if replay
                .original
                .iter()
                .any(|(key, value)| env.get(key) != value.as_ref())
            {
                let mut next = replay.query.at_snapshot(replay.count, env)?;
                if !replay.overrides.is_empty() {
                    next = next.rebind(&replay.overrides)?;
                }
                next.live = None;
                return Ok(std::borrow::Cow::Owned(next));
            }
        }
        let mut params = self.params.clone();
        for key in &live.keys {
            let mut value = env.get(key).cloned().unwrap_or(Value::Null);
            if key == "workdate" && !truthy(&value) {
                value = chrono::Local::now().date_naive().to_string().into();
            }
            params.insert(format!("env_{key}"), value);
        }
        Ok(std::borrow::Cow::Owned(Self {
            params,
            live: None,
            dependencies: Default::default(),
            warnings: Vec::new(),
            expansion: None,
            parameter_targets: Default::default(),
            ..self.clone()
        }))
    }
}
