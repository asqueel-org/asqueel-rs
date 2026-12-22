//! Scalar bindings shared by SQLite reads and writes.
use crate::{fetch::result_columns, CompiledQuery, Error, FetchConnection, FetchError};
use indexmap::IndexMap;
use rusqlite::{
    types::{Value as SqlValue, ValueRef},
    Connection, Row, Statement,
};
use serde_json::Value;

pub(crate) fn scalar(name: &str, value: &Value) -> Result<SqlValue, Error> {
    Ok(match value {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(i64::from(*b)),
        Value::Number(n) if n.is_i64() => SqlValue::Integer(n.as_i64().unwrap()),
        Value::Number(n) if n.is_f64() => SqlValue::Real(n.as_f64().unwrap()),
        Value::String(s) => SqlValue::Text(s.clone()),
        _ => return Err(Error::Parameter(name.into())),
    })
}

/// An owned SQLite row. Names and numeric positions follow the SELECT projection.
pub type FetchRow = IndexMap<String, SqlValue>;

// Keep the SQLite connection and transaction references accepted by fetch().
macro_rules! sqlite_fetch_connection {
    ($($handle:ty),*) => {$(
        impl FetchConnection for $handle {
            type Row = FetchRow;
            fn fetch_query(self, query: &CompiledQuery) -> Result<Vec<FetchRow>, FetchError> {
                query.fetch_sqlite(self)
            }
        }
    )*};
}
sqlite_fetch_connection!(
    &Connection,
    &mut Connection,
    &rusqlite::Transaction<'_>,
    &mut rusqlite::Transaction<'_>,
    &rusqlite::Savepoint<'_>,
    &mut rusqlite::Savepoint<'_>
);

impl CompiledQuery {
    /// Bind the compiled parameters by name and map each SQLite row in result order.
    pub fn query_sqlite<T>(
        &self,
        connection: &Connection,
        map_row: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<Vec<T>> {
        let mut statement = self
            .for_execution()
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?
            .prepare_bound(connection)?;
        statement.raw_query().mapped(map_row).collect()
    }

    /// Execute again and collect all rows, in cursor order, for physical SQLite columns.
    fn fetch_sqlite(&self, connection: &Connection) -> Result<Vec<FetchRow>, FetchError> {
        let mut statement = self.prepare_bound(connection)?;
        fetch_statement(&mut statement)
    }

    pub(crate) fn prepare_bound<'db>(
        &self,
        connection: &'db Connection,
    ) -> rusqlite::Result<Statement<'db>> {
        // Python SQLite _begin: a locked query takes the write reservation
        // and leaves the transaction open for the caller.
        if self.for_update.is_some() {
            if connection.is_autocommit() {
                connection.execute_batch("BEGIN IMMEDIATE")?;
            } else {
                let (Some(table), Some(column)) = (&self.lock_table, &self.lock_column) else {
                    return Err(rusqlite::Error::ToSqlConversionFailure(
                        "A locked SQLite query requires a physical table and column".into(),
                    ));
                };
                // Acquire the write reservation without changing rows or ending the transaction.
                connection.execute(&format!("UPDATE {table} SET {column}={column} WHERE 0"), [])?;
            }
        }
        let mut statement = connection.prepare(&self.sql)?;
        for index in 1..=statement.parameter_count() {
            let placeholder = statement.parameter_name(index).unwrap_or("?");
            let name = placeholder.strip_prefix(':').unwrap_or(placeholder);
            let value = self
                .params
                .get(name)
                .ok_or_else(|| rusqlite::Error::InvalidParameterName(placeholder.to_owned()))?;
            let value = scalar(name, value)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            statement.raw_bind_parameter(index, value)?;
        }
        Ok(statement)
    }
}

pub(crate) fn fetch_statement(statement: &mut Statement<'_>) -> Result<Vec<FetchRow>, FetchError> {
    let columns = result_columns(statement.column_names())?;
    let mut cursor = statement.raw_query();
    let mut rows = Vec::new();
    while let Some(row) = cursor.next()? {
        let mut fields = FetchRow::with_capacity(columns.len());
        for (i, name) in columns.iter().enumerate() {
            let value = match row.get_ref(i)? {
                // Decode through FromSql so invalid TEXT is a conversion error.
                ValueRef::Text(_) => SqlValue::Text(row.get(i)?),
                other => other.into(),
            };
            fields.insert(name.clone(), value);
        }
        rows.push(fields);
    }
    Ok(rows)
}
