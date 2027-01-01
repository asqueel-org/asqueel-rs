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

// Keep decimal and temporal values lossless until the driver binds them.
fn adapt_text(input: &str, dtype: &str) -> Option<Value> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime};
    use std::sync::OnceLock;
    let text = input.trim();
    let number = || {
        let bytes = text.as_bytes();
        for (i, &byte) in bytes.iter().enumerate() {
            if byte == b'_'
                && (i == 0
                    || !bytes[i - 1].is_ascii_digit()
                    || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
            {
                return None;
            }
        }
        Some(text.replace('_', ""))
    };
    let parsed = match dtype {
        "I" | "L" | "LI" | "LONG" | "LONGINT" | "INT" | "INTEGER" | "serial" | "serial4" => {
            number()?.parse::<i64>().ok().map(Value::from)
        }
        "R" | "F" | "REAL" | "FLOAT" => number()?
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
        "N" | "NUMERIC" | "DECIMAL" => {
            static DECIMAL: OnceLock<regex::Regex> = OnceLock::new();
            let clean = number()?;
            DECIMAL
                .get_or_init(|| {
                    regex::Regex::new(
                        r"^[+-]?(?:[0-9]+(?:[.][0-9]*)?|[.][0-9]+)(?:[eE][+-]?[0-9]+)?$",
                    )
                    .unwrap()
                })
                .is_match(&clean)
                .then_some(Value::String(clean))
        }
        "B" | "BOOL" | "BOOLEAN" => match text.to_ascii_uppercase().as_str() {
            "TRUE" | "YES" | "1" | "Y" => Some(Value::Bool(true)),
            "FALSE" | "NO" | "0" | "N" => Some(Value::Bool(false)),
            _ => None,
        },
        "D" | "DATE" => NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .or_else(|_| NaiveDate::parse_from_str(text, "%Y%m%d"))
            .ok()
            .map(|d| d.to_string().into()),
        "DH" | "DHZ" | "DATETIME" | "DT" => {
            let iso = text.replace(' ', "T");
            (DateTime::parse_from_rfc3339(&iso).is_ok()
                || NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
                || NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M").is_ok())
            .then(|| text.into())
        }
        "H" | "HZ" | "TIME" => (NaiveTime::parse_from_str(text, "%H:%M").is_ok()
            || NaiveTime::parse_from_str(text, "%H:%M:%S%.f").is_ok()
            || DateTime::parse_from_rfc3339(&format!("2000-01-01T{text}")).is_ok())
        .then(|| text.into()),
        _ => return Some(input.into()),
    };
    if text.is_empty() {
        Some(Value::Null)
    } else {
        parsed
    }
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

pub(crate) fn prepare_write<D: WriteDriver>(sql: String, params: Record) -> CompiledQuery {
    let plan = crate::SelectPlan {
        clauses: None,
        recursions: Default::default(),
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

    /// Look up the supplied key in the caller's transaction, then run the
    /// ordinary insert or update cycle with the locked original record.
    pub fn insert_or_update(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        record: Record,
    ) -> Result<Record, WriteError> {
        let old = self.write(session, |hooks, session| {
            let (_, table) = table_nodes(hooks.source, table_name).map_err(WriteError::Model)?;
            let key_name = attr(table, "pkey").ok_or_else(|| {
                WriteError::Model(format!("{table_name}: missing model primary key"))
            })?;
            let Some(key) = record
                .get(key_name)
                .filter(|v| !v.is_null() && v.as_str() != Some(""))
            else {
                return Ok(None);
            };
            let model = crate::Table::from_source(hooks.source, table_name)?;
            model.update_env(hooks.current_env().clone());
            let columns = members(table, "columns")
                .iter()
                .map(|column| format!("${}", column.label))
                .collect::<Vec<_>>()
                .join(",");
            let query = model.query(crate::kw! {
                columns: columns,
                where: format!("${key_name}=:pk"),
                sqlparams: serde_json::json!({"pk": key}),
                for_update: true
            })?;
            session
                .execution()?
                .first_record(query.for_execution()?.as_ref())
        })?;
        match old {
            Some(mut original) => {
                self.update(session, table_name, record, Some(&mut original), None)
            }
            None => self.insert(session, table_name, record),
        }
    }

    fn allocate_counter(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        table: &BagNode,
        row: &mut Record,
    ) -> Result<(), WriteError> {
        let Some(option) = members(table, "options")
            .iter()
            .find(|o| o.label == "counter" && o.attrs.get("enabled") != Some(&false.into()))
        else {
            return Ok(());
        };
        let field = attr(option, "field").unwrap_or("_row_count");
        if !members(table, "columns")
            .iter()
            .any(|c| c.label == field && attr(c, "onInserting") == Some("setRowCounter"))
            || self
                .methods
                .get(name)
                .is_some_and(|m| m.contains_key("trigger_setRowCounter"))
        {
            return Ok(());
        }
        self.lock_in_write(session, name, Some("SHARE ROW EXCLUSIVE"), false)?;
        if row.get(field).is_some_and(|v| !v.is_null()) {
            return Ok(());
        }
        let mut predicates = Vec::new();
        let mut params = Record::new();
        for (i, key) in crate::declaration::declared_members(option, "scope")
            .iter()
            .map(String::as_str)
            .enumerate()
        {
            let col = physical_column(table, key)?;
            if let Some(value) = row.get(key).filter(|v| !v.is_null()) {
                params.insert(format!("scope_{i}"), value.clone());
                predicates.push(format!("{col}=:scope_{i}"));
            } else {
                predicates.push(format!("{col} IS NULL"));
            }
        }
        let (package, _) = table_nodes(self.source, name).map_err(WriteError::Model)?;
        let target = physical_table(package, table, D::DEFAULT_SCHEMA)?;
        let mut sql = format!(
            "SELECT MAX({}) AS counter_max FROM {target}",
            physical_column(table, field)?
        );
        if !predicates.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&predicates.join(" AND "));
        }
        let result = session
            .execution()?
            .first_record(&prepare_write::<D>(sql, params))?;
        let next = match result.as_ref().and_then(|r| r.get("counter_max")) {
            Some(Value::Null) | None => 1,
            Some(value) => value
                .as_i64()
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| WriteError::Model("Invalid or overflowing counter".into()))?,
        };
        row.insert(field.to_owned(), Value::from(next));
        Ok(())
    }

    // Keep the extension record and the detail in the same write so a failed
    // hook or rollback cannot consume an index. Extension hooks run normally.
    fn allocate_relidx(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        table: &BagNode,
        row: &mut Record,
        path: &mut std::collections::BTreeSet<String>,
    ) -> Result<(), WriteError> {
        let Some(option) = members(table, "options")
            .iter()
            .find(|o| o.label == "relidx" && o.attrs.get("enabled") != Some(&false.into()))
        else {
            return Ok(());
        };
        let field = attr(option, "field").unwrap_or("_relidx");
        if row.get(field).is_some_and(|v| !v.is_null())
            || self
                .methods
                .get(name)
                .is_some_and(|m| m.contains_key("trigger_setRelidx"))
            || !members(table, "columns")
                .iter()
                .any(|c| c.label == field && attr(c, "onInserting") == Some("setRelidx"))
        {
            return Ok(());
        }
        if !path.insert(name.to_owned()) {
            return Err(WriteError::Model("Cyclic relative-index extension".into()));
        }
        let fk = attr(option, "relation")
            .unwrap_or("")
            .trim_start_matches('@');
        let master = row
            .get(fk)
            .filter(|v| !v.is_null())
            .ok_or_else(|| WriteError::Model("A relative index requires a master key".into()))?;
        let target = members(table, "columns")
            .iter()
            .find(|c| c.label == fk)
            .and_then(|c| {
                crate::declaration::children(c)
                    .iter()
                    .find(|r| r.node_tag.as_deref() == Some("relation"))
            })
            .and_then(|r| attr(r, "related_column"))
            .and_then(|v| v.rsplit_once('.'))
            .map(|(t, _)| t)
            .ok_or_else(|| WriteError::Model("Expected a direct master relation".into()))?;
        let extension = if target.contains('.') {
            format!("{target}_xtd")
        } else {
            format!(
                "{}.{target}_xtd",
                name.split('.').next().unwrap_or_default()
            )
        };
        let (package, xtd) = table_nodes(self.source, &extension).map_err(WriteError::Model)?;
        let pk = attr(xtd, "pkey").unwrap_or("");
        let counter = format!("{}_relidx", name.replace('.', "_"));
        self.lock_in_write(session, &extension, Some("SHARE ROW EXCLUSIVE"), false)?;
        let physical = physical_table(package, xtd, D::DEFAULT_SCHEMA)?;
        if pk != "main_id" {
            let col = physical_column(xtd, "main_id")?;
            let sql = format!("SELECT COUNT(*) AS matches FROM {physical} WHERE {col}=:master");
            let query =
                prepare_write::<D>(sql, Record::from_iter([("master".into(), master.clone())]));
            if session
                .execution()?
                .first_record(&query)?
                .and_then(|r| r["matches"].as_i64())
                .is_some_and(|n| n > 1)
            {
                return Err(WriteError::Model(
                    "A relative index requires one extension record per master".into(),
                ));
            }
        }
        let next = if let Some(mut old) = session
            .execution()?
            .locked_record(&physical, xtd, "main_id", master)?
        {
            let next = match old.get(&counter) {
                Some(Value::Null) | None => 1,
                Some(v) => v.as_i64().and_then(|n| n.checked_add(1)).ok_or_else(|| {
                    WriteError::Model("Invalid or overflowing relative index".into())
                })?,
            };
            let mut changed = old.clone();
            changed.insert(counter, next.into());
            self.update_in_write(session, &extension, changed, Some(&mut old), None, true)?;
            next
        } else {
            if !matches!(pk, "id" | "main_id") {
                return Err(WriteError::Model(
                    "Relative-index extension requires id or main_id as its primary key".into(),
                ));
            }
            let values = Record::from_iter([
                ("main_id".into(), master.clone()),
                (pk.to_owned(), master.clone()),
                (counter, 1.into()),
            ]);
            self.insert_in_write(session, &extension, values, true, path)?;
            1
        };
        row.insert(field.to_owned(), next.into());
        Ok(())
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
        record: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<Record, WriteError> {
        let ignore_partition = write_options(options)?;
        self.write(session, |hooks, session| {
            hooks.insert_in_write(
                session,
                table_name,
                record,
                ignore_partition,
                &mut Default::default(),
            )
        })
    }

    fn insert_in_write(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        mut record: Record,
        ignore_partition: bool,
        path: &mut std::collections::BTreeSet<String>,
    ) -> Result<Record, WriteError> {
        let (_, table) = table_nodes(self.source, table_name).map_err(WriteError::Model)?;
        let pkey = attr(table, "pkey")
            .ok_or_else(|| WriteError::Model(format!("{table_name}: missing model primary key")))?;
        check_changes(table, table_name, &record, None)?;
        if let Some(p) = Partition::active(table, self.current_env(), ignore_partition)? {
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
        self.allocate_counter(session, table_name, table, &mut record)?;
        self.allocate_relidx(session, table_name, table, &mut record, path)?;
        super::keys::check_pkey(self, session, table_name, table, pkey, &mut record)?;
        self.dispatch(
            "onInserting",
            table_name,
            &mut record,
            None,
            Some(&mut session.deferred),
        )
        .map_err(WriteError::Model)?;
        self.physical_insert(session, table_name, ignore_partition, &mut record)?;
        self.dispatch(
            "onInserted",
            table_name,
            &mut record,
            None,
            Some(&mut session.deferred),
        )
        .map_err(WriteError::Model)?;
        Ok(record)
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
        record: Record,
        old_record: Option<&mut Record>,
        pkey: Option<&Value>,
        options: crate::Kwargs<bool>,
    ) -> Result<Record, WriteError> {
        let ignore_partition = write_options(options)?;
        self.write(session, |hooks, session| {
            hooks.update_in_write(
                session,
                table_name,
                record,
                old_record,
                pkey,
                ignore_partition,
            )
        })
    }

    fn update_in_write(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        mut record: Record,
        mut old_record: Option<&mut Record>,
        pkey: Option<&Value>,
        ignore_partition: bool,
    ) -> Result<Record, WriteError> {
        let (pkg, table) = table_nodes(self.source, table_name).map_err(WriteError::Model)?;
        let key_name = attr(table, "pkey")
            .ok_or_else(|| WriteError::Model(format!("{table_name}: missing model primary key")))?;
        let partition = Partition::active(table, self.current_env(), ignore_partition)?;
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
                .ok_or_else(|| WriteError::Model(format!("{table_name}: no record to update")))?;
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
        self.dispatch(
            "onUpdating",
            table_name,
            &mut record,
            old_record.as_deref_mut(),
            Some(&mut session.deferred),
        )
        .map_err(WriteError::Model)?;
        check_changes(table, table_name, &record, original.as_ref())?;
        self.physical_update(
            session,
            table_name,
            ignore_partition,
            &mut record,
            original.as_ref(),
            pkey,
        )?;
        self.dispatch(
            "onUpdated",
            table_name,
            &mut record,
            old_record,
            Some(&mut session.deferred),
        )
        .map_err(WriteError::Model)?;
        Ok(record)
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
            let count = hooks.physical_delete(session, table_name, ignore_partition, key)?;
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

    fn physical_insert(
        &self,
        session: &mut Session<D>,
        table_name: &str,
        ignore_partition: bool,
        record: &mut Record,
    ) -> Result<(), WriteError> {
        let (pkg, table) = table_nodes(self.source, table_name).map_err(WriteError::Model)?;
        let mut data = write_data(table, table_name, record)?;
        if let Some(p) = Partition::active(table, self.current_env(), ignore_partition)? {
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
                Some(expr) => crate::record_plan::sql_value(expr, D::DIALECT, &mut data, None),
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
        write_returning(session, table, sql, data, returning, record)?;
        Ok(())
    }

    fn physical_update(
        &self,
        session: &mut Session<D>,
        table_name: &str,
        ignore_partition: bool,
        record: &mut Record,
        original: Option<&Record>,
        pkey: Option<&Value>,
    ) -> Result<(), WriteError> {
        let (pkg, table) = table_nodes(self.source, table_name).map_err(WriteError::Model)?;
        let key_name = attr(table, "pkey")
            .ok_or_else(|| WriteError::Model(format!("{table_name}: missing model primary key")))?;
        let mut data = write_data(table, table_name, record)?;
        let partition = Partition::active(table, self.current_env(), ignore_partition)?;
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
                Some(expr) => crate::record_plan::sql_value(expr, D::DIALECT, &mut data, None),
                None => binding(&name, &mut data),
            };
            assignments.push(format!("{}={value}", physical_column(table, &name)?));
        }
        if assignments.is_empty() {
            return Err(WriteError::Model(format!(
                "{table_name}: UPDATE requires at least one column"
            )));
        }
        let key = match original {
            Some(old) => old.get(key_name),
            None => pkey.or_else(|| record.get(key_name)),
        }
        .ok_or_else(|| WriteError::Model(format!("{table_name}: update requires {key_name}")))?;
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
            record,
        )?;
        Ok(())
    }

    fn physical_delete(
        &self,
        session: &mut Session<D>,
        table_name: &str,
        ignore_partition: bool,
        key: Value,
    ) -> Result<u64, WriteError> {
        let (pkg, table) = table_nodes(self.source, table_name).map_err(WriteError::Model)?;
        let pkey = attr(table, "pkey")
            .ok_or_else(|| WriteError::Model(format!("{table_name}: missing model primary key")))?;
        let mut data = Record::new();
        let partition = Partition::active(table, self.current_env(), ignore_partition)?;
        let predicate = key_where(table, pkey, key, &mut data, partition.as_ref())?;
        let count = execute(
            session,
            format!(
                "DELETE FROM {} WHERE {predicate}",
                physical_table(pkg, table, D::DEFAULT_SCHEMA)?
            ),
            data,
        )?;
        Ok(count)
    }

    /// Insert a record without application callbacks.
    pub fn sql_insert(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        record: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<Record, WriteError> {
        let ignore = write_options(options)?;
        self.write(session, |hooks, session| {
            hooks.insert_one(session, table_name, record, ignore)
        })
    }

    fn insert_one(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        mut record: Record,
        ignore: bool,
    ) -> Result<Record, WriteError> {
        self.check_pkey(session, table_name, &mut record)?;
        self.physical_insert(session, table_name, ignore, &mut record)?;
        Ok(record)
    }

    /// Keep a whole iterator in the caller's transaction, including errors in later records.
    pub fn sql_insert_batch(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        records: impl IntoIterator<Item = Record>,
        options: crate::Kwargs<bool>,
    ) -> Result<Vec<Record>, WriteError> {
        let ignore = write_options(options)?;
        self.write(session, |hooks, session| {
            records
                .into_iter()
                .map(|record| hooks.insert_one(session, name, record, ignore))
                .collect()
        })
    }

    /// Import a JSON array or one TYTX record per line within the caller's transaction.
    pub fn sql_insert_file(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        input: impl std::io::Read,
        format: &str,
        options: crate::Kwargs<bool>,
    ) -> Result<usize, WriteError> {
        use crate::composition::transfer::{decode_row, io_error};
        use std::io::BufRead;
        if format == "csv" {
            return self.sql_insert_csv(session, name, input, options);
        }
        let ignore = write_options(options)?;
        self.write(session, |hooks, session| {
            let mut count = 0;
            let mut add = |row| -> Result<(), WriteError> {
                let row = hooks.adapt_record(name, row)?;
                hooks.insert_one(session, name, row, ignore)?;
                count += 1;
                Ok(())
            };
            match format {
                "json" => {
                    for row in serde_json::from_reader::<_, Vec<Record>>(input).map_err(io_error)? {
                        add(row)?;
                    }
                }
                "tytx" => {
                    for line in std::io::BufReader::new(input).lines() {
                        let line = line.map_err(io_error)?;
                        if !line.trim().is_empty() {
                            add(decode_row(&line)?)?;
                        }
                    }
                }
                _ => return Err(io_error("Expected csv, json or tytx")),
            }
            Ok(count)
        })
    }

    pub fn adapt_record(&self, name: &str, mut row: Record) -> Result<Record, WriteError> {
        let (_, table) = table_nodes(self.source, name).map_err(WriteError::Model)?;
        let columns = members(table, "columns");
        for (key, value) in &mut row {
            let column = columns
                .iter()
                .find(|c| &c.label == key)
                .ok_or_else(|| Error::UnknownColumn(key.clone()))?;
            if let Some(text) = value.as_str() {
                let dtype = attr(column, "dtype").unwrap_or("T");
                *value = adapt_text(text, dtype).ok_or_else(|| {
                    WriteError::Model(format!("{name}.{key}: invalid {dtype} input"))
                })?;
            }
        }
        Ok(row)
    }

    /// Reserve a table for the lifetime of the current transaction.
    pub fn lock(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        mode: Option<&str>,
        nowait: bool,
    ) -> Result<(), WriteError> {
        session.write(|s| self.lock_in_write(s, name, mode, nowait))
    }

    // Write hooks are already inside Session::write and must not re-enter it.
    fn lock_in_write(
        &self,
        session: &mut Session<D>,
        name: &str,
        mode: Option<&str>,
        nowait: bool,
    ) -> Result<(), WriteError> {
        let mode = mode.unwrap_or("ACCESS EXCLUSIVE");
        if !matches!(
            mode,
            "ACCESS SHARE"
                | "ROW SHARE"
                | "ROW EXCLUSIVE"
                | "SHARE UPDATE EXCLUSIVE"
                | "SHARE"
                | "SHARE ROW EXCLUSIVE"
                | "EXCLUSIVE"
                | "ACCESS EXCLUSIVE"
        ) {
            return Err(WriteError::Model("Invalid lock mode".into()));
        }
        let (package, table) = table_nodes(self.source, name).map_err(WriteError::Model)?;
        let target = physical_table(package, table, D::DEFAULT_SCHEMA)?;
        let sql = match D::DIALECT {
            Dialect::Postgres => format!(
                "LOCK TABLE {target} IN {mode} MODE{}",
                if nowait { " NOWAIT" } else { "" }
            ),
            Dialect::Sqlite => {
                let keys = crate::declaration::physical_keys(table);
                let key = keys
                    .first()
                    .or_else(|| members(table, "columns").first().map(|c| &c.label))
                    .ok_or_else(|| WriteError::Model("Missing lock column".into()))?;
                let col = physical_column(table, key)?;
                format!("UPDATE {target} SET {col}={col} WHERE 0")
            }
            _ => return Err(WriteError::Model("Table locks unavailable".into())),
        };
        session
            .execution()?
            .execute_write(&prepare_write::<D>(sql, Record::new()))
            .map(|_| ())
    }

    pub fn pkey_value(
        &self,
        session: &mut Session<D>,
        name: &str,
        row: &Record,
    ) -> Result<Option<Value>, WriteError> {
        let (_, table) = table_nodes(self.source, name).map_err(WriteError::Model)?;
        let pkey =
            attr(table, "pkey").ok_or_else(|| WriteError::Model("Missing primary key".into()))?;
        let column = members(table, "columns")
            .iter()
            .find(|c| c.label == pkey)
            .ok_or_else(|| Error::UnknownColumn(pkey.into()))?;
        super::keys::pkey_value(self, session, name, table, column, row)
    }

    pub fn new_pkey_value(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        row: &mut Record,
    ) -> Result<Option<Value>, WriteError> {
        match self.key_generators.get_mut(name) {
            Some(generate) => generate(session, row),
            None => self.pkey_value(session, name, row),
        }
    }

    pub fn check_pkey(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        row: &mut Record,
    ) -> Result<bool, WriteError> {
        let (_, table) = table_nodes(self.source, name).map_err(WriteError::Model)?;
        let pkey = attr(table, "pkey")
            .ok_or_else(|| WriteError::Model(format!("{name}: missing model primary key")))?;
        let missing = row
            .get(pkey)
            .is_none_or(|v| v.is_null() || v.as_str() == Some(""));
        super::keys::check_pkey(self, session, name, table, pkey, row)?;
        Ok(missing)
    }

    /// Stream header-based CSV without buffering the file. Empty fields denote NULL.
    pub fn sql_insert_csv(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        input: impl std::io::Read,
        options: crate::Kwargs<bool>,
    ) -> Result<usize, WriteError> {
        let ignore = write_options(options)?;
        self.write(session, |hooks, session| {
            let (_, table) = table_nodes(hooks.source, name).map_err(WriteError::Model)?;
            let columns = members(table, "columns");
            let mut reader = csv::Reader::from_reader(input);
            let parse_error = |err: csv::Error| WriteError::Model(format!("{name}: {err}"));
            let headers = reader.headers().map_err(parse_error)?.clone();
            let types = headers
                .iter()
                .map(|key| {
                    let col = columns
                        .iter()
                        .find(|c| c.label == key)
                        .ok_or_else(|| Error::UnknownColumn(key.into()))?;
                    Ok::<_, Error>(attr(col, "dtype").unwrap_or("T").to_owned())
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut count = 0;
            for result in reader.records() {
                let row = result.map_err(parse_error)?;
                let mut record = Record::new();
                for ((key, dtype), value) in headers.iter().zip(&types).zip(row.iter()) {
                    let invalid = || {
                        WriteError::Model(format!(
                            "{name}.{key}: invalid {dtype} in CSV record {}",
                            count + 1
                        ))
                    };
                    let v = if value.is_empty() {
                        Value::Null
                    } else {
                        adapt_text(value, dtype).ok_or_else(invalid)?
                    };
                    record.insert(key.to_owned(), v);
                }
                hooks.insert_one(session, name, record, ignore)?;
                count += 1;
            }
            Ok(count)
        })
    }

    /// Update by original or explicit key without application callbacks.
    pub fn sql_update(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        mut record: Record,
        old_record: Option<&Record>,
        pkey: Option<&Value>,
        options: crate::Kwargs<bool>,
    ) -> Result<(), WriteError> {
        let ignore = write_options(options)?;
        self.write(session, |hooks, session| {
            hooks.physical_update(
                session,
                table_name,
                ignore,
                &mut record,
                old_record.filter(|r| !r.is_empty()),
                pkey,
            )
        })
    }

    /// Delete by key without callbacks or a strict row-count check.
    pub fn sql_delete(
        &mut self,
        session: &mut Session<D>,
        table_name: &str,
        record: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<(), WriteError> {
        let ignore = write_options(options)?;
        self.write(session, |hooks, session| {
            let (_, table) = table_nodes(hooks.source, table_name).map_err(WriteError::Model)?;
            let key = attr(table, "pkey")
                .and_then(|k| record.get(k))
                .ok_or_else(|| WriteError::Model(format!("{table_name}: delete requires a key")))?;
            hooks.physical_delete(session, table_name, ignore, key.clone())?;
            Ok(())
        })
    }
}

impl<D: WriteDriver> WriteHooks<'_, Session<D>> {
    pub(crate) fn write_selection(
        &mut self,
        session: &mut Session<D>,
        name: &str,
        mut plan: crate::SelectPlan,
        mut predicate: String,
        values: Option<Record>,
        options: crate::Kwargs<bool>,
    ) -> Result<u64, WriteError> {
        let ignore = write_options(options)?;
        self.write(session, |hooks, session| {
            let (pkg, table) = table_nodes(hooks.source, name).map_err(WriteError::Model)?;
            let target = physical_table(pkg, table, D::DEFAULT_SCHEMA)?;
            let policy = Partition::active(table, hooks.current_env(), ignore)?;
            let mut params: Record = std::mem::take(&mut plan.params).into_iter().collect();
            if let Some(p) = &policy {
                predicate = p.where_clause(table, &predicate, &mut params)?;
            }
            plan.sql = if let Some(row) = values {
                let mut data = write_data(table, name, &row)?;
                if let Some(p) = &policy {
                    p.guard(name, &mut data, false)?;
                }
                let mut set = Vec::new();
                for (field, v) in &data {
                    let col = members(table, "columns")
                        .iter()
                        .find(|c| &c.label == field)
                        .ok_or_else(|| Error::UnknownColumn(field.clone()))?;
                    let expression = if let Some(expr) =
                        attr(col, "sql_value").filter(|s| !s.is_empty())
                    {
                        crate::record_plan::sql_value(expr, D::DIALECT, &mut params, Some(&data))
                    } else {
                        let mut key = format!("__set_{}", set.len());
                        while params.contains_key(&key) {
                            key.push('_');
                        }
                        params.insert(key.clone(), v.clone());
                        format!(":{key}")
                    };
                    set.push(format!("{}={expression}", physical_column(table, field)?));
                }
                if set.is_empty() {
                    return Err(WriteError::Model(
                        "UPDATE requires at least one column".into(),
                    ));
                }
                format!("UPDATE {target} SET {} WHERE {predicate}", set.join(","))
            } else {
                format!("DELETE FROM {target} WHERE {predicate}")
            };
            plan.params = params.into_iter().collect();
            let compiled = plan.prepare_arguments(D::DIALECT, None)?;
            session
                .execution()?
                .execute_write(compiled.for_execution()?.as_ref())
        })
    }
}
