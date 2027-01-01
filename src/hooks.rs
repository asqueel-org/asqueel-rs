//! Named field and table callbacks for the write phases of a physical model.
use crate::declaration::{attr, members};
use genro_bag::{Bag, BagNode};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub type Record = Map<String, Value>;
pub type Environment = Map<String, Value>;

pub struct TriggerContext<'a, S = crate::SqliteSession> {
    /// Qualified name of the table implementing this method.
    pub table: &'a str,
    /// Qualified name of the table receiving the record.
    pub source_table: &'a str,
    /// Column that declared the callback, absent for the table hook.
    pub field: Option<&'a str>,
    /// Lifecycle phase or standalone table hook being dispatched.
    pub event: &'a str,
    /// Live environment of this write session, including temporary overrides.
    pub environment: &'a mut Environment,
    /// Previous record supplied by the caller for an update, shared by its callbacks.
    pub old_record: Option<&'a mut Record>,
    /// Session queues when this trigger runs as part of a database write.
    pub deferred: Option<&'a mut crate::deferred::DeferredCalls<S>>,
}

type Callback<'a, S> =
    Box<dyn FnMut(&mut Record, &mut TriggerContext<'_, S>) -> Result<(), String> + 'a>;

type KeyGenerator<'a, S> =
    Box<dyn FnMut(&mut S, &mut Record) -> Result<Option<Value>, WriteError> + 'a>;

pub struct WriteHooks<'a, S = crate::SqliteSession> {
    source: &'a Bag,
    methods: HashMap<String, HashMap<String, Callback<'a, S>>>,
    environment: Environment,
    key_generators: HashMap<String, KeyGenerator<'a, S>>,
}

fn table_nodes<'a>(source: &'a Bag, name: &str) -> Result<(&'a BagNode, &'a BagNode), String> {
    crate::declaration::lookup_table(source, name)
        .ok_or_else(|| format!("Unknown hook table {name}"))
}

impl<'a> WriteHooks<'a> {
    pub fn new(source: &'a Bag) -> Self {
        Self::for_session(source)
    }
}
impl<'a, S> WriteHooks<'a, S> {
    pub fn for_session(source: &'a Bag) -> Self {
        Self {
            source,
            methods: HashMap::new(),
            key_generators: HashMap::new(),
            environment: Environment::new(),
        }
    }

    pub fn current_env(&self) -> &Environment {
        &self.environment
    }

    pub fn current_env_mut(&mut self) -> &mut Environment {
        &mut self.environment
    }

    /// Apply temporary environment values for the duration of a call, as Python's tempEnv.
    pub fn with_temp_env<T>(&mut self, values: Environment, run: impl FnOnce(&mut Self) -> T) -> T {
        let mut scope = TempEnv {
            hooks: self,
            saved: Environment::new(),
            added: Environment::new(),
        };
        for (key, value) in values {
            if let Some(previous) = scope.hooks.environment.get_mut(&key) {
                scope.saved.insert(key, std::mem::replace(previous, value));
            } else {
                scope.hooks.environment.insert(key.clone(), value.clone());
                scope.added.insert(key, value);
            }
        }
        run(scope.hooks)
    }

    /// Override this table's newPkeyValue(record). Returning None leaves the record as supplied.
    pub fn register_new_pkey_value(
        &mut self,
        table: &str,
        generate: impl FnMut(&mut S, &mut Record) -> Result<Option<Value>, WriteError> + 'a,
    ) -> Result<(), String> {
        table_nodes(self.source, table)?;
        self.key_generators.insert(table.into(), Box::new(generate));
        Ok(())
    }

    pub fn register(
        &mut self,
        table: &str,
        method: &str,
        mut callback: impl FnMut(&mut Record, &TriggerContext<'_, S>) -> Result<(), String> + 'a,
    ) -> Result<(), String> {
        self.register_mut(table, method, move |record, ctx| callback(record, ctx))
    }

    /// Register a callback that can also change the caller's old_record.
    pub fn register_mut(
        &mut self,
        table: &str,
        method: &str,
        callback: impl FnMut(&mut Record, &mut TriggerContext<'_, S>) -> Result<(), String> + 'a,
    ) -> Result<(), String> {
        table_nodes(self.source, table)?;
        if !method.starts_with("trigger_") && method != "protect_delete" {
            return Err(format!("Invalid hook {table}.{method}"));
        }
        self.methods
            .entry(table.into())
            .or_default()
            .insert(method.into(), Box::new(callback));
        Ok(())
    }

    /// Invoke declared column callbacks in source order, then the optional table hook.
    /// Each callback receives the same mutable record. An error stops dispatch immediately.
    pub fn before_insert(&mut self, table: &str, record: &mut Record) -> Result<(), String> {
        self.dispatch("onInserting", table, record, None, None)
    }

    fn dispatch(
        &mut self,
        event: &str,
        table: &str,
        record: &mut Record,
        mut old: Option<&mut Record>,
        mut deferred: Option<&mut crate::deferred::DeferredCalls<S>>,
    ) -> Result<(), String> {
        let (_, node) = table_nodes(self.source, table)?;
        for column in members(node, "columns") {
            let Some(trigger) = attr(column, event).filter(|s| !s.is_empty()) else {
                continue;
            };
            let target = attr(column, "trigger_table")
                .filter(|s| !s.is_empty())
                .unwrap_or(table);
            let method = format!("trigger_{trigger}");
            let hook = self
                .methods
                .get_mut(target)
                .and_then(|methods| methods.get_mut(&method));
            if let Some(hook) = hook {
                hook(
                    record,
                    &mut TriggerContext {
                        event,
                        old_record: old.as_deref_mut(),
                        deferred: deferred.as_deref_mut(),
                        table: target,
                        source_table: table,
                        field: Some(&column.label),
                        environment: &mut self.environment,
                    },
                )?;
            } else if matches!(trigger, "setRowCounter" | "setRelidx")
                && record.get(&column.label).is_some_and(|v| !v.is_null())
            {
                continue;
            } else if trigger == "setTSNow" {
                let timestamp = if crate::declaration::column_dtype(column) == "DHZ" {
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
                } else {
                    chrono::Local::now()
                        .naive_local()
                        .format("%Y-%m-%dT%H:%M:%S%.6f")
                        .to_string()
                };
                record.insert(column.label.clone(), timestamp.into());
            } else if trigger == "setCurrentUser" {
                table_nodes(self.source, target)?;
                let user = self.environment.get("user").cloned().unwrap_or(Value::Null);
                record.insert(column.label.clone(), user);
            } else {
                return Err(format!("{target}.{method}: hook not registered"));
            }
        }
        self.table_hook(
            table,
            &format!("trigger_{event}"),
            event,
            record,
            old,
            deferred,
        )
    }

    fn table_hook(
        &mut self,
        table: &str,
        method: &str,
        event: &str,
        record: &mut Record,
        old: Option<&mut Record>,
        deferred: Option<&mut crate::deferred::DeferredCalls<S>>,
    ) -> Result<(), String> {
        if let Some(hook) = self
            .methods
            .get_mut(table)
            .and_then(|methods| methods.get_mut(method))
        {
            hook(
                record,
                &mut TriggerContext {
                    event,
                    environment: &mut self.environment,
                    old_record: old,
                    deferred,
                    table,
                    source_table: table,
                    field: None,
                },
            )?;
        }
        Ok(())
    }
}

// Restore only the scoped keys, including during panic unwinding. Python keeps
// unrelated changes and newly introduced keys whose values changed in the scope.
struct TempEnv<'scope, 'model, S> {
    hooks: &'scope mut WriteHooks<'model, S>,
    saved: Environment,
    added: Environment,
}

impl<S> Drop for TempEnv<'_, '_, S> {
    fn drop(&mut self) {
        for (key, value) in &self.added {
            if self.hooks.environment.get(key) == Some(value) {
                self.hooks.environment.remove(key);
            }
        }
        self.hooks.environment.append(&mut self.saved);
    }
}

mod keys;
pub(crate) mod physical;
mod policy;
mod postgres;
pub(crate) use postgres::read_scalar;
mod sqlite;
pub use physical::WriteDriver;
pub(crate) fn cursor_command<D: WriteDriver>(sql: String) -> crate::CompiledQuery {
    physical::prepare_write::<D>(sql, Record::new())
}
pub use physical::WriteError;
pub use WriteError as InsertError;
pub use WriteHooks as InsertHooks;

/// Native adapters that can return a complete record selection.
pub trait SelectionDriver: WriteDriver {
    fn selection_records(
        &mut self,
        query: &crate::CompiledQuery,
    ) -> Result<Vec<Record>, WriteError>;
}
