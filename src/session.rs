//! Transaction completion and deferred calls follow application.py for both drivers.
use crate::{
    deferred::{CallbackError, CommitStage, DeferredCalls},
    hooks::{Environment, WriteError},
    FetchError,
};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("work not committed: call commit() or abort() first")]
    PendingWork,
    #[error("Cannot reenter transaction completion from a commit callback")]
    ReentrantCompletion,
    #[error(transparent)]
    Callback(CallbackError),
    #[error("{0}")]
    DeferredCommit(String),
    #[error("{0}")]
    DeferredQueue(String),
    #[error(transparent)]
    Bag(#[from] genro_bag::BagError),
    #[error("Connection is rollback-only; call rollback before reuse")]
    RollbackOnly,
    #[error("SQLite connection discarded after transaction completion failed")]
    Discarded,
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Postgres(#[from] postgres::Error),
}

/// Transaction primitives supplied by a native adapter.
pub trait SessionDriver: 'static {
    fn begin(&mut self, pending: bool) -> Result<(), SessionError>;
    fn finish(&mut self, commit: bool) -> Result<(), SessionError>;
    fn discard(&mut self);
}

type Calculation<D> =
    fn(&mut Session<D>, &crate::hooks::Record, &str) -> Result<serde_json::Value, WriteError>;
type FetchHook<D> = fn(&mut Session<D>, &mut [crate::hooks::Record]) -> Result<(), WriteError>;
pub struct Session<D> {
    calculations: std::collections::BTreeMap<(String, String), Calculation<D>>,
    fetch_hooks: std::collections::BTreeMap<String, FetchHook<D>>,
    driver: D,
    pending: bool,
    failed: bool,
    committing: bool,
    completion_failed: bool,
    pub(crate) deferred: DeferredCalls<Self>,
    environment: Environment,
}

impl<D: SessionDriver> Session<D> {
    pub(crate) fn new(driver: D, pending: bool) -> Self {
        Self {
            driver,
            pending,
            calculations: Default::default(),
            fetch_hooks: Default::default(),
            failed: false,
            committing: false,
            completion_failed: false,
            deferred: DeferredCalls::default(),
            environment: Environment::new(),
        }
    }

    pub(crate) fn execution(&mut self) -> Result<&mut D, SessionError> {
        self.driver.begin(self.pending)?;
        self.pending = true;
        Ok(&mut self.driver)
    }
    pub(crate) fn check_usable(&self) -> Result<(), SessionError> {
        if self.failed || self.completion_failed {
            return Err(SessionError::RollbackOnly);
        }
        Ok(())
    }

    pub(crate) fn write<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> Result<T, WriteError>,
    ) -> Result<T, WriteError> {
        self.check_usable()?;
        // A hook that unwinds must also leave the transaction rollback-only.
        // Exclusive borrowing prevents commit/rollback from a running write.
        self.failed = true;
        let result = operation(self);
        match &result {
            Ok(_) => self.failed = false,
            Err(
                WriteError::Sqlite(_)
                | WriteError::Postgres(_)
                | WriteError::Binding(_)
                | WriteError::Session(SessionError::Sqlite(_) | SessionError::Postgres(_)),
            ) => {
                // Driver execution errors roll back the entire unit of work.
                // Keep the original statement error if cleaning up also fails.
                self.execution_failed();
            }
            Err(_) => {}
        }
        result
    }

    pub(crate) fn read<T>(
        &mut self,
        execute: impl FnOnce(&mut D) -> Result<T, FetchError>,
    ) -> Result<T, FetchError> {
        self.check_usable()?;
        let result = self.execution().map_err(FetchError::from).and_then(execute);
        if result.is_err() {
            self.execution_failed();
        }
        result
    }

    fn execution_failed(&mut self) {
        self.completion_failed = self.committing;
        let _ = self.finish(false);
    }

    /// Build a table dispatcher whose deferred callbacks use this session's driver.
    pub fn write_hooks<'a>(
        &self,
        source: &'a genro_bag::Bag,
    ) -> crate::hooks::WriteHooks<'a, Self> {
        crate::hooks::WriteHooks::for_session(source)
    }

    /// Methods are registered by the host, never read as executable code from the model.
    pub fn register_computed(&mut self, table: &str, method: &str, callback: Calculation<D>) {
        self.calculations
            .insert((table.into(), method.into()), callback);
    }
    pub fn on_fetch(&mut self, table: &str, callback: FetchHook<D>) {
        self.fetch_hooks.insert(table.into(), callback);
    }
    /// Finish a batch returned by an external SQL driver, using the trusted
    /// compiler plan and the same registered methods as a native query.
    pub fn apply_columns(
        &mut self,
        table: &str,
        plan: Option<&crate::ComputedPlan>,
        rows: &mut [crate::hooks::Record],
    ) -> Result<(), WriteError> {
        if let Some(plan) = plan {
            let methods = plan
                .steps
                .iter()
                .map(|step| {
                    self.calculations
                        .get(&(table.to_owned(), step.method.clone()))
                        .copied()
                        .ok_or_else(|| {
                            WriteError::Model(format!(
                                "Missing computedColumn method {table}.{}",
                                step.method
                            ))
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            for row in rows.iter_mut() {
                for (step, method) in plan.steps.iter().zip(&methods) {
                    let value = method(self, row, &step.field)?;
                    row.insert(step.field.clone(), value.clone());
                    for name in &step.outputs {
                        row.insert(name.clone(), value.clone());
                    }
                }
                for name in &plan.hidden {
                    row.remove(name);
                }
                for step in &plan.steps {
                    if !step.outputs.contains(&step.field) {
                        row.remove(&step.field);
                    }
                }
            }
        }
        if !rows.is_empty() {
            if let Some(hook) = self.fetch_hooks.get(table).copied() {
                hook(self, rows)?;
            }
        }
        Ok(())
    }
    pub fn current_env(&self) -> &Environment {
        &self.environment
    }
    pub fn current_env_mut(&mut self) -> &mut Environment {
        &mut self.environment
    }

    pub fn clear_current_env(&mut self) {
        self.environment.clear();
        self.deferred = DeferredCalls::default();
    }

    pub(crate) fn ensure_idle(&self, busy: impl FnOnce(&D) -> bool) -> Result<(), SessionError> {
        self.check_completion()?;
        if self.deferred.has_pending_work() || (self.pending && busy(&self.driver)) {
            return Err(SessionError::PendingWork);
        }
        Ok(())
    }

    fn check_completion(&self) -> Result<(), SessionError> {
        if self.committing {
            return Err(SessionError::ReentrantCompletion);
        }
        Ok(())
    }

    pub fn commit(&mut self) -> Result<(), SessionError> {
        self.check_completion()?;
        self.check_usable()?;
        self.committing = true;
        let result = self.commit_pending();
        self.committing = false;
        self.completion_failed = false;
        result
    }

    fn commit_pending(&mut self) -> Result<(), SessionError> {
        while self.pending {
            let before = self
                .invoke_deferred(CommitStage::Before)
                .and_then(|()| self.check_usable());
            if let Err(error) = before {
                self.failed = true;
                return Err(error);
            }
            let exceptions = std::mem::take(&mut self.deferred.exceptions);
            if !exceptions.is_empty() {
                self.failed = true;
                return Err(SessionError::DeferredCommit(
                    exceptions
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n"),
                ));
            }
            self.finish(true)?;
            if let Err(error) = self.invoke_deferred(CommitStage::After) {
                if self.pending {
                    self.failed = true;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn invoke_deferred(&mut self, stage: CommitStage) -> Result<(), SessionError> {
        let overlay: [(&str, serde_json::Value); 2] = [
            ("onCommittingStep", true.into()),
            ("connectionName", "_main_connection".into()),
        ];
        let saved = overlay.map(|(key, value)| {
            let previous = self.environment.insert(key.into(), value.clone());
            (key, value, previous)
        });
        let result = catch_unwind(AssertUnwindSafe(|| self.drain(stage)));
        for (key, value, previous) in saved {
            if let Some(previous) = previous {
                self.environment.insert(key.into(), previous);
            } else if self.environment.get(key) == Some(&value) {
                self.environment.shift_remove(key);
            }
        }
        match result {
            Ok(outcome) => outcome,
            Err(panic) => {
                if stage == CommitStage::Before || self.pending {
                    self.failed = true;
                }
                self.committing = false;
                self.completion_failed = false;
                resume_unwind(panic)
            }
        }
    }

    pub fn rollback(&mut self) -> Result<(), SessionError> {
        self.check_completion()?;
        self.finish(false)
    }

    fn finish(&mut self, commit: bool) -> Result<(), SessionError> {
        if !commit {
            self.deferred = DeferredCalls::default();
        }
        if std::mem::take(&mut self.pending) {
            if let Err(error) = self.driver.finish(commit) {
                self.failed = true;
                self.deferred = DeferredCalls::default();
                self.driver.discard();
                return Err(error);
            }
        }
        self.failed = false;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/support/generated_keys.rs"]
mod generated_keys;
