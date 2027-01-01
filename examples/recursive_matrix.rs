//! Write the recursive relation matrix as JSON for a runner with five native engines.
//! Run `cargo run --example recursive_matrix > recursive_matrix.json`.
//! See docs/recursive-relations.md for the relations.
use serde_json::{json, Value};

#[path = "../tests/support/recursive_matrix.rs"]
mod recursive_matrix;
use recursive_matrix::{cases, fixture, schema, table, teardown, Test, DIALECTS};

fn dialect_cases(dialect: &str) -> Test<Vec<Value>> {
    let mut report = Vec::new();
    for case in cases() {
        for raw in [false, true] {
            let t = table(dialect, case.table)?;
            let t = if raw { t.into_raw_sql() } else { t };
            let name = format!("{}{}", case.name, if raw { "/raw" } else { "" });
            report.push(match (case.build)(&t) {
                Ok(q) => json!({"case":name,"sql":q.sql,"params":q.params,"rows":case.expected}),
                Err(error) => json!({"case":name,"error":error.to_string()}),
            });
        }
    }
    Ok(report)
}

fn main() -> Test {
    let mut dialects = json!({});
    for dialect in DIALECTS {
        let mut setup = fixture(dialect);
        let mut clean = teardown(dialect);
        if schema(dialect) != "main" {
            setup.insert(0, format!("CREATE SCHEMA {}", schema(dialect)));
            clean.push(format!("DROP SCHEMA {}", schema(dialect)));
        }
        dialects[dialect] = json!({
            "setup": setup,
            "cases": dialect_cases(dialect)?,
            "teardown": clean,
        });
    }
    println!("{}", serde_json::to_string_pretty(&dialects)?);
    Ok(())
}
