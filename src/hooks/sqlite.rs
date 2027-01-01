use super::physical::physical_column;
use super::{physical::WriteDriver, Record, WriteError, WriteHooks};
use crate::declaration::{column_dtype, members};
use crate::{CompiledQuery, Dialect, SqliteDriver, SqliteSession};
use genro_bag::BagNode;
use rusqlite::{types::ValueRef, OptionalExtension};
use serde_json::Value;
impl WriteHooks<'_> {
    pub fn insert_sqlite(
        &mut self,
        session: &mut SqliteSession,
        table_name: &str,
        record: Record,
    ) -> Result<Record, WriteError> {
        self.insert(session, table_name, record)
    }
    pub fn insert_sqlite_with_options(
        &mut self,
        session: &mut SqliteSession,
        table_name: &str,
        record: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<Record, WriteError> {
        self.insert_with_options(session, table_name, record, options)
    }
    pub fn update_sqlite(
        &mut self,
        session: &mut SqliteSession,
        table_name: &str,
        record: Record,
        old_record: Option<&mut Record>,
        pkey: Option<&Value>,
    ) -> Result<Record, WriteError> {
        self.update(session, table_name, record, old_record, pkey)
    }
    pub fn update_sqlite_with_options(
        &mut self,
        session: &mut SqliteSession,
        table_name: &str,
        record: Record,
        old_record: Option<&mut Record>,
        pkey: Option<&Value>,
        options: crate::Kwargs<bool>,
    ) -> Result<Record, WriteError> {
        self.update_with_options(session, table_name, record, old_record, pkey, options)
    }
    pub fn delete_sqlite(
        &mut self,
        session: &mut SqliteSession,
        table_name: &str,
        record: Record,
    ) -> Result<(), WriteError> {
        self.delete(session, table_name, record)
    }
    pub fn delete_sqlite_with_options(
        &mut self,
        session: &mut SqliteSession,
        table_name: &str,
        record: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<(), WriteError> {
        self.delete_with_options(session, table_name, record, options)
    }
}
impl WriteDriver for SqliteDriver {
    const DIALECT: Dialect = Dialect::Sqlite;
    const DEFAULT_SCHEMA: &'static str = "main";
    fn execute_write(&mut self, query: &CompiledQuery) -> Result<u64, WriteError> {
        Ok(crate::sqlite_session::prepare(self.connection(), query)?.raw_execute()? as u64)
    }
    fn first_record(&mut self, query: &CompiledQuery) -> Result<Option<Record>, WriteError> {
        Ok(super::SelectionDriver::selection_records(self, query)?
            .into_iter()
            .next())
    }
    fn locked_record(
        &mut self,
        target: &str,
        table: &BagNode,
        pkey: &str,
        key: &Value,
    ) -> Result<Option<Record>, WriteError> {
        let key_col = physical_column(table, pkey)?;
        let columns = members(table, "columns");
        let fields = columns
            .iter()
            .map(|c| physical_column(table, &c.label))
            .collect::<Result<Vec<_>, _>>()?
            .join(",");
        let key = crate::sqlite::scalar(pkey, key)?;
        let db = self.connection();
        if db.is_autocommit() {
            db.execute_batch("BEGIN IMMEDIATE")?;
        } else {
            db.execute(
                &format!("UPDATE {target} SET {key_col}={key_col} WHERE 0"),
                [],
            )?;
        }
        Ok(db
            .query_row(
                &format!("SELECT {fields} FROM {target} WHERE {key_col}=?"),
                [key],
                |row| {
                    let mut record = Record::new();
                    for (i, col) in columns.iter().enumerate() {
                        let value = read_scalar(row, i, column_dtype(col) == "B")?;
                        record.insert(col.label.clone(), value);
                    }
                    Ok(record)
                },
            )
            .optional()?)
    }
}

fn read_scalar(row: &rusqlite::Row, i: usize, boolean: bool) -> rusqlite::Result<Value> {
    Ok(match row.get_ref(i)? {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(n) if boolean => (n != 0).into(),
        ValueRef::Integer(n) => n.into(),
        ValueRef::Real(n) => n.into(),
        ValueRef::Text(_) => Value::String(row.get(i)?),
        ValueRef::Blob(_) => {
            return Err(rusqlite::Error::InvalidColumnType(
                i,
                row.as_ref().column_name(i)?.to_owned(),
                rusqlite::types::Type::Blob,
            ))
        }
    })
}

impl super::SelectionDriver for SqliteDriver {
    fn selection_records(&mut self, query: &CompiledQuery) -> Result<Vec<Record>, WriteError> {
        let mut stmt = crate::sqlite_session::prepare(self.connection(), query)?;
        let columns = stmt
            .columns()
            .map(|c| {
                let boolean = c.decl_type().is_some_and(|t| {
                    t.eq_ignore_ascii_case("bool") || t.eq_ignore_ascii_case("boolean")
                });
                (c.name().to_owned(), boolean)
            })
            .collect::<Vec<_>>();
        let mut rows = stmt.raw_query();
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let mut record = Record::new();
            for (i, (name, boolean)) in columns.iter().enumerate() {
                record.insert(name.clone(), read_scalar(row, i, *boolean)?);
            }
            records.push(record);
        }
        Ok(records)
    }
}
