use super::{
    physical::{physical_column, WriteDriver},
    Record, WriteError,
};
use crate::{declaration::members, postgres_fetch, CompiledQuery, Dialect, PostgresDriver};
use genro_bag::BagNode;
use postgres::{
    types::{ToSql, Type},
    Row,
};
use serde_json::Value;

impl WriteDriver for PostgresDriver {
    const DIALECT: Dialect = Dialect::Postgres;
    const DEFAULT_SCHEMA: &'static str = "public";

    fn execute_write(&mut self, query: &CompiledQuery) -> Result<u64, WriteError> {
        let (sql, values) =
            postgres_fetch::bindings(query).map_err(|e| WriteError::Binding(e.to_string()))?;
        let stmt = postgres_fetch::prepare(self.client(), &sql, &values)?;
        let params: Vec<_> = values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
        Ok(self.client().execute(&stmt, &params)?)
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
        let columns = members(table, "columns");
        let fields = columns
            .iter()
            .map(|c| physical_column(table, &c.label))
            .collect::<Result<Vec<_>, _>>()?;
        let sql = format!(
            "SELECT {} FROM {target} WHERE {}=$1 FOR UPDATE",
            fields.join(","),
            physical_column(table, pkey)?
        );
        let key = postgres_fetch::Scalar(key);
        let stmt = postgres_fetch::prepare(self.client(), &sql, std::slice::from_ref(&key))?;
        let Some(row) = self.client().query_opt(&stmt, &[&key])? else {
            return Ok(None);
        };
        Ok(Some(
            columns
                .iter()
                .enumerate()
                .map(|(i, c)| Ok((c.label.clone(), read_scalar(&row, i)?)))
                .collect::<Result<_, WriteError>>()?,
        ))
    }
}

pub(crate) fn read_scalar(row: &Row, i: usize) -> Result<Value, WriteError> {
    let value = match *row.columns()[i].type_() {
        Type::INT2 => Value::from(row.try_get::<_, Option<i16>>(i)?),
        Type::INT4 => Value::from(row.try_get::<_, Option<i32>>(i)?),
        Type::INT8 => Value::from(row.try_get::<_, Option<i64>>(i)?),
        Type::BOOL => Value::from(row.try_get::<_, Option<bool>>(i)?),
        Type::FLOAT4 => Value::from(row.try_get::<_, Option<f32>>(i)?),
        Type::FLOAT8 => Value::from(row.try_get::<_, Option<f64>>(i)?),
        Type::NAME | Type::TEXT | Type::VARCHAR | Type::BPCHAR => {
            Value::from(row.try_get::<_, Option<String>>(i)?)
        }
        Type::UUID => Value::from(
            row.try_get::<_, Option<uuid::Uuid>>(i)?
                .map(|u| u.to_string()),
        ),
        Type::JSON | Type::JSONB => row.try_get::<_, Option<Value>>(i)?.unwrap_or(Value::Null),
        ref kind => {
            return Err(WriteError::Binding(format!(
                "unsupported PostgreSQL record type {kind}"
            )))
        }
    };
    Ok(value)
}

impl super::SelectionDriver for PostgresDriver {
    fn selection_records(&mut self, query: &CompiledQuery) -> Result<Vec<Record>, WriteError> {
        let (sql, values) =
            postgres_fetch::bindings(query).map_err(|e| WriteError::Binding(e.to_string()))?;
        let statement = postgres_fetch::prepare(self.client(), &sql, &values)?;
        let params: Vec<_> = values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
        let rows = self.client().query(&statement, &params)?;
        rows.iter()
            .map(|r| {
                r.columns()
                    .iter()
                    .enumerate()
                    .map(|(i, col)| Ok((col.name().to_owned(), read_scalar(r, i)?)))
                    .collect()
            })
            .collect()
    }
}
