//! Exercise the real Rust SQLite driver on the same fixtures as Python and Node.
use asqueel::raw::RawCompiler;
use rusqlite::{types::ValueRef, Connection};
use serde_json::{json, Value};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input: Value = serde_json::from_reader(std::io::stdin().lock())?;
    let mut compiler = RawCompiler::new(input["source"].as_str().ok_or("missing source")?)?;
    let db = Connection::open_in_memory()?;
    db.execute_batch(include_str!("../parity/fixture.sql"))?;
    let mut results = vec![];
    for case in input["cases"].as_array().ok_or("missing cases")? {
        let q = compiler.query(case.clone())?;
        let rows = q.query_sqlite(&db, |row| {
            (0..row.as_ref().column_count())
                .map(|i| {
                    Ok(match row.get_ref(i)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(n) => json!(n),
                        ValueRef::Real(n) => json!(n),
                        ValueRef::Text(s) => json!(std::str::from_utf8(s).unwrap()),
                        ValueRef::Blob(_) => panic!("fixture has no blobs"),
                    })
                })
                .collect::<rusqlite::Result<Vec<Value>>>()
        })?;
        let stmt = db.prepare(&q.sql)?;
        results
            .push(json!({"sql":q.sql,"params":q.params,"names":stmt.column_names().collect::<Vec<_>>(),"rows":rows}));
    }
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
