//! Physical, single-key WriteMixin cycle, shared by the native adapters.
use super::policy::{check_changes, protected, Partition};
use super::{table_nodes, Record, WriteHooks};
use crate::{
    declaration::{attr, members},
    ident, CompiledQuery, Dialect, Error, Session,
};
use genro_bag::BagNode;
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error(transparent)]
    Session(#[from] crate::SessionError),
    #[error("{0}")]
    Model(String),
    #[error(transparent)]
    Postgres(#[from] postgres::Error),
    #[error("query parameter: {0}")]
    Binding(String),
    #[error("{table}: DELETE removed {count} rows instead of 1")]
    DeleteRowCount { table: String, count: usize },
    #[error(transparent)]
    Column(#[from] Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

pub(super) fn physical_table(
    package: &BagNode,
    table: &BagNode,
    default_schema: &str,
) -> Result<String, Error> {
    let (schema, name) = crate::declaration::table_name(package, table, default_schema);
    Ok(format!("{}.{}", ident(schema)?, ident(&name)?))
}

pub(super) fn physical_column(table: &BagNode, field: &str) -> Result<String, Error> {
    let column = members(table, "columns")
        .iter()
        .find(|c| c.label == field)
        .ok_or_else(|| Error::UnknownColumn(field.into()))?;
    ident(attr(column, "sqlname").unwrap_or(field))
}

fn write_options(options: crate::Kwargs<bool>) -> Result<bool, WriteError> {
    match options.as_slice() {
        [] => Ok(false),
        [("ignore_partition", ignore)] => Ok(*ignore),
        _ => Err(WriteError::Model(
            "expected a single boolean ignore_partition option".into(),
        )),
    }
}

fn binding(name: &str, data: &mut Record) -> String {
    if crate::symbol(name) {
        return format!(":{name}");
    }
    let mut bound = format!("__write_{}", data.len());
    while data.contains_key(&bound) {
        bound.push('_');
    }
    data.insert(bound.clone(), data[name].clone());
    format!(":{bound}")
}

fn write_data(table: &BagNode, name: &str, record: &Record) -> Result<Record, WriteError> {
    for col in members(table, "columns") {
        if record.contains_key(&col.label) && super::policy::generated(col) {
            return Err(WriteError::Model(format!(
                "{name}.{}: cannot assign a database-generated column",
                col.label
            )));
        }
    }
    let mut data = record.clone();
    data.retain(|key, _| {
        !key.starts_with('@')
            && key != "pkey"
            && !members(table, "virtual_columns")
                .iter()
                .any(|v| &v.label == key)
    });
    for col in members(table, "columns") {
        if col.attrs.contains_key("sql_value") {
            data.entry(col.label.clone()).or_insert(Value::Null);
        }
    }
    Ok(data)
}

pub trait WriteDriver: crate::session::SessionDriver {
    const DIALECT: Dialect;
    const DEFAULT_SCHEMA: &'static str;
    fn execute_write(&mut self, query: &CompiledQuery) -> Result<u64, WriteError>;
    /// Fetch the first row of a key lookup or a single-row DML RETURNING.
    fn first_record(&mut self, query: &CompiledQuery) -> Result<Option<Record>, WriteError>;
    fn locked_record(
        &mut self,
        target: &str,
        table: &BagNode,
        pkey: &str,
        key: &Value,
    ) -> Result<Option<Record>, WriteError>;
}

fn execute<D: WriteDriver>(
    session: &mut Session<D>,
    sql: String,
    params: Record,
) -> Result<u64, WriteError> {
    let query = prepare_write::<D>(sql, params);
    session.execution()?.execute_write(&query)
}

fn prepare_write<D: WriteDriver>(sql: String, params: Record) -> CompiledQuery {
    let plan = crate::SelectPlan {
        clauses: None,
        dependencies: Default::default(),
        scoped: None,
        warnings: Vec::new(),
        for_update: None,
        lock_table: None,
        lock_column: None,
        evaluate_bag_columns: Vec::new(),
        sql,
        params: params.into_iter().collect(),
        input_parameters: Vec::new(),
        local_parameters: Vec::new(),
        environment_keys: Default::default(),
        context: Default::default(),
        columns: Vec::new(),
        projected_terms: 0,
    };
    plan.prepare_arguments(D::DIALECT, None)
        .expect("write statements have no collection placeholders")
}

fn write_returning<D: WriteDriver>(
    session: &mut Session<D>,
    table: &BagNode,
    mut sql: String,
    data: Record,
    returning: Vec<&BagNode>,
    record: &mut Record,
) -> Result<(), WriteError> {
    if returning.is_empty() {
        execute(session, sql, data)?;
    } else {
        let projection = returning
            .iter()
            .map(|c| {
                Ok(format!(
                    "{} AS {}",
                    physical_column(table, &c.label)?,
                    ident(&c.label)?
                ))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        sql.push_str(" RETURNING ");
        sql.push_str(&projection.join(","));
        let query = prepare_write::<D>(sql, data);
        if let Some(row) = session.execution()?.first_record(&query)? {
            record.extend(row);
        }
    }
    Ok(())
}

fn key_where(
    table: &BagNode,
    pkey: &str,
    key: Value,
    params: &mut Record,
    partition: Option<&Partition>,
) -> Result<String, WriteError> {
    if params.insert("__pkey__0".into(), key).is_some() {
        return Err(WriteError::Model(
            "Reserved primary key binding __pkey__0".into(),
        ));
    }
    let predicate = format!("{}=:__pkey__0", physical_column(table, pkey)?);
    match partition {
        Some(p) => p.where_clause(table, &predicate, params),
        None => Ok(predicate),
    }
}

impl<D: WriteDriver> WriteHooks<'_, Session<D>> {
    fn write<T>(
        &mut self,
        session: &mut Session<D>,
        run: impl FnOnce(&mut Self, &mut Session<D>) -> Result<T, WriteError>,
    ) -> Result<T, WriteError> {
        let env = session.current_env();
        let overlay = ["onCommittingStep", "connectionName"]
            .into_iter()
            .filter_map(|key| env.get(key).map(|value| (key.to_owned(), value.clone())))
            .collect();
        session.write(|session| self.with_temp_env(overlay, |hooks| run(hooks, session)))
    }

    /// Insert one physical record in an existing table.
    /// Runs the field and table before-insert hooks and binds the resulting logical values.
    /// The session owns the transaction until commit or rollback.
    pub fn insert(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        record: Record,
    ) -> Result<Record, WriteError> {
        self.insert_with_options(session, table_name, record, Vec::new())
    }

    pub fn insert_with_options(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        mut record: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<Record, WriteError> {
        let ignore_partition = write_options(options)?;
        self.write(session, |hooks, session| {
            let (pkg, table) = table_nodes(hooks.source, table_name).map_err(WriteError::Model)?;
            let pkey = attr(table, "pkey").ok_or_else(|| {
                WriteError::Model(format!("{table_name}: missing model primary key"))
            })?;
            check_changes(table, table_name, &record, None)?;
            if let Some(p) = Partition::active(table, hooks.current_env(), ignore_partition)? {
                p.guard(table_name, &mut record, true)?;
            }
            for col in members(table, "columns") {
                if let Some(genro_bag::Value::Scalar(default)) = col.attrs.get("default") {
                    if let Some(default) =
                        crate::declaration::scalar_json(default).filter(|d| !d.is_null())
                    {
                        record.entry(&col.label).or_insert(default);
                    }
                }
            }
            super::keys::check_pkey(hooks, session, table_name, table, pkey, &mut record)?;
            hooks
                .dispatch(
                    "onInserting",
                    table_name,
                    &mut record,
                    None,
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            let mut data = write_data(table, table_name, &record)?;
            if let Some(p) = Partition::active(table, hooks.current_env(), ignore_partition)? {
                p.guard(table_name, &mut data, true)?;
            }
            let mut names = Vec::new();
            let mut values = Vec::new();
            let columns = members(table, "columns");
            for key in data.keys().cloned().collect::<Vec<_>>() {
                let Some(column) = columns.iter().find(|col| col.label == key) else {
                    continue;
                };
                let expression = attr(column, "sql_value");
                if data[&key].is_null() && expression.is_none() {
                    continue;
                }
                names.push(physical_column(table, &key)?);
                values.push(match expression.filter(|s| !s.is_empty()) {
                    Some(expr) => format!("{expr}\n"),
                    None => binding(&key, &mut data),
                });
            }
            let target = physical_table(pkg, table, D::DEFAULT_SCHEMA)?;
            let sql = if names.is_empty() {
                format!("INSERT INTO {target} DEFAULT VALUES")
            } else {
                format!(
                    "INSERT INTO {target}({}) VALUES ({})",
                    names.join(","),
                    values.join(",")
                )
            };
            let returning = columns
                .iter()
                .filter(|c| super::keys::insert_returning(c, &data))
                .collect();
            write_returning(session, table, sql, data, returning, &mut record)?;
            hooks
                .dispatch(
                    "onInserted",
                    table_name,
                    &mut record,
                    None,
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            Ok(record)
        })
    }

    /// Update the supplied physical fields. The WHERE key comes from the original
    /// old_record, the explicit key, or the transformed record, in that order.
    /// Plain tables forward old_record as supplied.
    pub fn update(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        record: Record,
        old_record: Option<&mut Record>,
        pkey: Option<&Value>,
    ) -> Result<Record, WriteError> {
        self.update_with_options(session, table_name, record, old_record, pkey, Vec::new())
    }

    pub fn update_with_options(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        mut record: Record,
        mut old_record: Option<&mut Record>,
        pkey: Option<&Value>,
        options: crate::Kwargs<bool>,
    ) -> Result<Record, WriteError> {
        let ignore_partition = write_options(options)?;
        self.write(session, |hooks, session| {
            let (pkg, table) = table_nodes(hooks.source, table_name).map_err(WriteError::Model)?;
            let key_name = attr(table, "pkey").ok_or_else(|| {
                WriteError::Model(format!("{table_name}: missing model primary key"))
            })?;
            let partition = Partition::active(table, hooks.current_env(), ignore_partition)?;
            let mut stored = None;
            if partition.is_some() || members(table, "columns").iter().any(protected) {
                let key = old_record
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .and_then(|r| r.get(key_name))
                    .or(pkey)
                    .or_else(|| record.get(key_name))
                    .ok_or_else(|| {
                        WriteError::Model(format!("{table_name}: update requires {key_name}"))
                    })?;
                let row = session
                    .execution()?
                    .locked_record(
                        &physical_table(pkg, table, D::DEFAULT_SCHEMA)?,
                        table,
                        key_name,
                        key,
                    )?
                    .ok_or_else(|| {
                        WriteError::Model(format!("{table_name}: no record to update"))
                    })?;
                if let Some(old) = old_record.as_deref_mut() {
                    old.extend(row);
                } else {
                    stored = Some(row);
                }
            }
            let mut old_record = old_record.or(stored.as_mut());
            if let (Some(p), Some(old)) = (partition.as_ref(), old_record.as_deref_mut()) {
                p.guard(table_name, old, false)?;
            }
            let original = old_record.as_deref().filter(|r| !r.is_empty()).cloned();
            check_changes(table, table_name, &record, original.as_ref())?;
            hooks
                .dispatch(
                    "onUpdating",
                    table_name,
                    &mut record,
                    old_record.as_deref_mut(),
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            check_changes(table, table_name, &record, original.as_ref())?;
            let mut data = write_data(table, table_name, &record)?;
            let partition = Partition::active(table, hooks.current_env(), ignore_partition)?;
            if let Some(p) = &partition {
                p.guard(table_name, &mut data, false)?;
            }
            let mut assignments = Vec::new();
            for name in data.keys().cloned().collect::<Vec<_>>() {
                let Some(col) = members(table, "columns")
                    .iter()
                    .find(|col| col.label == name)
                else {
                    continue;
                };
                let value = match attr(col, "sql_value").filter(|s| !s.is_empty()) {
                    Some(expr) => format!("{expr}\n"),
                    None => binding(&name, &mut data),
                };
                assignments.push(format!("{}={value}", physical_column(table, &name)?));
            }
            if assignments.is_empty() {
                return Err(WriteError::Model(format!(
                    "{table_name}: UPDATE requires at least one column"
                )));
            }
            let key = match &original {
                Some(old) => old.get(key_name),
                None => pkey.or_else(|| record.get(key_name)),
            }
            .ok_or_else(|| {
                WriteError::Model(format!("{table_name}: update requires {key_name}"))
            })?;
            let predicate = key_where(table, key_name, key.clone(), &mut data, partition.as_ref())?;
            write_returning(
                session,
                table,
                format!(
                    "UPDATE {} SET {} WHERE {predicate}",
                    physical_table(pkg, table, D::DEFAULT_SCHEMA)?,
                    assignments.join(",")
                ),
                data,
                members(table, "columns")
                    .iter()
                    .filter(|c| super::policy::generated(c) || attr(c, "sql_value").is_some())
                    .collect(),
                &mut record,
            )?;
            hooks
                .dispatch(
                    "onUpdated",
                    table_name,
                    &mut record,
                    old_record,
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            Ok(record)
        })
    }

    /// Delete a supplied record by its original primary key. All delete callbacks
    /// and the SQL statement run in the same session transaction.
    pub fn delete(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        record: Record,
    ) -> Result<(), WriteError> {
        self.delete_with_options(session, table_name, record, Vec::new())
    }

    pub fn delete_with_options(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        mut record: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<(), WriteError> {
        let ignore_partition = write_options(options)?;
        self.write(session, |hooks, session| {
            let (pkg, table) = table_nodes(hooks.source, table_name).map_err(WriteError::Model)?;
            let pkey = attr(table, "pkey").ok_or_else(|| {
                WriteError::Model(format!("{table_name}: missing model primary key"))
            })?;
            let mut key = record.get(pkey).cloned().ok_or_else(|| {
                WriteError::Model(format!("{table_name}: delete requires {pkey}"))
            })?;
            if let Some(p) = Partition::active(table, hooks.current_env(), ignore_partition)? {
                let mut row = session
                    .execution()?
                    .locked_record(
                        &physical_table(pkg, table, D::DEFAULT_SCHEMA)?,
                        table,
                        pkey,
                        &key,
                    )?
                    .ok_or_else(|| {
                        WriteError::Model(format!("{table_name}: no record to delete"))
                    })?;
                p.guard(table_name, &mut row, false)?;
                key = row[pkey].clone();
            }
            hooks
                .table_hook(
                    table_name,
                    "protect_delete",
                    "protect_delete",
                    &mut record,
                    None,
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            hooks
                .dispatch(
                    "onDeleting",
                    table_name,
                    &mut record,
                    None,
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            let mut data = Record::new();
            let partition = Partition::active(table, hooks.current_env(), ignore_partition)?;
            let predicate = key_where(table, pkey, key, &mut data, partition.as_ref())?;
            let count = execute(
                session,
                format!(
                    "DELETE FROM {} WHERE {predicate}",
                    physical_table(pkg, table, D::DEFAULT_SCHEMA)?
                ),
                data,
            )?;
            if count != 1 {
                return Err(WriteError::DeleteRowCount {
                    table: table_name.into(),
                    count: usize::try_from(count).map_err(|_| {
                        WriteError::Model(format!("{table_name}: DELETE row count exceeds usize"))
                    })?,
                });
            }
            hooks
                .dispatch(
                    "onDeleted",
                    table_name,
                    &mut record,
                    None,
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            hooks
                .table_hook(
                    table_name,
                    "trigger_releaseCounters",
                    "releaseCounters",
                    &mut record,
                    None,
                    Some(&mut session.deferred),
                )
                .map_err(WriteError::Model)?;
            Ok(())
        })
    }
}
