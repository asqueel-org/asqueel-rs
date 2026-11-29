use asqueel::{CompiledQuery, FetchRow};
use rusqlite::{types::Value as SqlValue, Connection};
use serde_json::{json, Map, Value};

// JSON is the example's output format. fetch() retains the SQLite types.
fn json_row(row: FetchRow) -> Map<String, Value> {
    row.into_iter()
        .map(|(name, value)| {
            let value = match value {
                SqlValue::Null => Value::Null,
                SqlValue::Integer(n) => n.into(),
                SqlValue::Real(n) => n.into(),
                SqlValue::Text(s) => s.into(),
                SqlValue::Blob(bytes) => bytes.into(),
            };
            (name, value)
        })
        .collect()
}

pub fn print(query: &CompiledQuery, connection: &Connection) -> Result<(), asqueel::FetchError> {
    let rows: Vec<_> = query.fetch(connection)?.into_iter().map(json_row).collect();
    println!(
        "{}",
        json!({"sql": query.sql, "params": query.params, "rows": rows})
    );
    Ok(())
}
