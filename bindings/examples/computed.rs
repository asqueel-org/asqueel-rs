//! Replay an external driver's result batch through the application runtime.
use asqueel::{ComputedPlan, SqliteSession};
use serde_json::{json, Value};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input: Value = serde_json::from_reader(std::io::stdin().lock())?;
    let plan: ComputedPlan = serde_json::from_value(input["plan"].take())?;
    let mut rows: Vec<_> = serde_json::from_value(input["rows"].take())?;
    // No query is run on this connection. The session owns the callback registry.
    let mut session = SqliteSession::from_connection(rusqlite::Connection::open_in_memory()?);
    session.register_computed("hr.employee", "computedColumn_twice", |_, row, field| {
        assert_eq!(field, "twice");
        Ok(json!(row["id"].as_i64().unwrap() * 2))
    });
    session.register_computed("hr.employee", "plus", |_, row, field| {
        assert_eq!(field, "score");
        Ok(json!(row["twice"].as_i64().unwrap() + 1))
    });
    session.apply_columns("hr.employee", Some(&plan), &mut rows)?;
    serde_json::to_writer(std::io::stdout().lock(), &rows)?;
    Ok(())
}
